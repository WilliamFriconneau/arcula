// SPDX-License-Identifier: AGPL-3.0-only
//! The code map of a project: folders, files, functions and the calls between them.
//!
//! A read-only copy of a repository is made by the server (`scribe code fetch`, see
//! [`crate::repo`]) or on a machine that already has it (`scribe code pack`, then
//! `scribe code add`), and stored for one account. The pages never call out. A folder of the explorer is linked to a copy by its
//! owner. The code never enters the notes nor their search. The analysis runs in the
//! browser with vendored files (see `vendor/codemap/VERSIONS.md`).

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use axum::extract::{Form, Path as UrlPath, State as AxumState};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::{Deserialize, Serialize};

use crate::i18n::{self, Language};
use crate::site::{csrf_ok, csrf_token, current_account, escape, memory_page, page_date, unavailable};
use crate::ui::{enc, TreeData};
use crate::App;

/// Most files and source bytes of one copy, and the largest file kept.
const MAX_FILES: usize = 5_000;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_FILE: usize = 1024 * 1024;

const LANGUAGES: [&str; 12] = ["py", "js", "jsx", "mjs", "ts", "mts", "cts", "tsx", "go", "java", "cs", "swift"];
const RUST: &str = "rs";
/// Folders of dependencies and build products, never copied.
const IGNORED: [&str; 16] = [
    "node_modules", "vendor", "__pycache__", "venv", "env", "dist", "build", "coverage", "target", "out", "bin",
    "obj", "site-packages", "bower_components", "Pods", "DerivedData",
];

/// What was left out of a copy, so that the page can say it.
#[derive(Default, Serialize, Deserialize, Clone, Debug)]
pub struct Skipped {
    /// Files that look like they hold a secret.
    #[serde(default)]
    pub secret: usize,
    /// Files too large, or past the limits of one copy.
    #[serde(default)]
    pub large: usize,
    /// Files that are not UTF-8 text.
    #[serde(default)]
    pub unreadable: usize,
}

/// A read-only copy of the sources of a repository at one revision.
#[derive(Default, Serialize, Deserialize, Clone, Debug)]
pub struct Snapshot {
    pub name: String,
    pub revision: String,
    /// Date of the revision, in seconds.
    pub date: i64,
    pub files: BTreeMap<String, String>,
    #[serde(default)]
    pub skipped: Skipped,
    /// The `archview.toml` of the repository (folder labels and exclusions), if any.
    #[serde(default)]
    pub config: String,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Source,
    Other,
}

/// What a path of a repository is to the map. Hidden files, dependencies and build
/// products are `Other`, whatever their extension.
fn kind(path: &str) -> Kind {
    let parts: Vec<&str> = path.split('/').collect();
    let unsafe_path = path.starts_with('/') || path.contains('\\') || path.chars().any(char::is_control);
    if unsafe_path || parts.iter().any(|p| p.is_empty() || p.starts_with('.') || IGNORED.contains(p)) {
        return Kind::Other;
    }
    let name = parts[parts.len() - 1];
    if name.ends_with(".min.js") || name.ends_with(".min.mjs") {
        return Kind::Other;
    }
    match name.rsplit_once('.') {
        Some((_, extension)) if extension == RUST || LANGUAGES.contains(&extension) => Kind::Source,
        _ => Kind::Other,
    }
}

/// A private key, or a token of a well-known shape, written in a source file.
fn looks_secret(text: &str) -> bool {
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line.contains("-----BEGIN") && line.contains("PRIVATE KEY-----") {
            let next = lines.clone().next().unwrap_or("").trim();
            if next.len() >= 40 && next.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)) {
                return true;
            }
        }
    }
    ["ghp_", "gho_", "ghs_", "github_pat_", "sk-ant-", "sk-proj-", "xoxb-", "xoxp-", "AKIA", "AIza"]
        .iter()
        .any(|prefix| {
            text.match_indices(prefix).any(|(at, _)| {
                let boundary = !text[..at].chars().next_back().is_some_and(|c| c.is_ascii_alphanumeric());
                let tail: Vec<u8> = text[at + prefix.len()..]
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
                    .collect();
                // A real token mixes letters and digits; a placeholder rarely does.
                boundary && tail.len() >= 16 && tail.iter().any(u8::is_ascii_digit) && tail.iter().any(u8::is_ascii_alphabetic)
            })
        })
}

/// Apply exclusions and limits. Done when a copy is prepared and again when it is stored.
fn filtered(mut copy: Snapshot) -> Snapshot {
    let mut bytes = 0;
    let mut kept = BTreeMap::new();
    for (path, text) in std::mem::take(&mut copy.files) {
        match kind(&path) {
            Kind::Other => {}
            Kind::Source if looks_secret(&text) => copy.skipped.secret += 1,
            Kind::Source if text.len() > MAX_FILE || kept.len() == MAX_FILES || bytes + text.len() > MAX_BYTES => {
                copy.skipped.large += 1
            }
            Kind::Source => {
                bytes += text.len();
                kept.insert(path, text);
            }
        }
    }
    copy.files = kept;
    if copy.config.len() > 64 * 1024 || looks_secret(&copy.config) {
        copy.config.clear();
    }
    copy
}

fn git(repository: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let done = Command::new("git")
        .arg("-C")
        .arg(repository)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !done.status.success() {
        return Err(format!("git: {}", String::from_utf8_lossy(&done.stderr).trim()));
    }
    Ok(done.stdout)
}

/// Read the committed sources of a local repository. Untracked files are never read.
pub fn pack(repository: &Path, revision: &str, name: &str) -> Result<Snapshot, String> {
    if revision.starts_with('-') {
        return Err("invalid revision".into());
    }
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).trim().to_string();
    let commit = text(git(repository, &["rev-parse", "--verify", &format!("{revision}^{{commit}}")])?);
    let date = text(git(repository, &["show", "-s", "--format=%ct", &commit])?).parse().map_err(|_| "git: no date")?;
    let listing = git(repository, &["ls-tree", "-r", "-z", "--long", "--full-tree", &commit])?;
    let mut copy = Snapshot {
        name: name.to_string(),
        revision: commit.chars().take(7).collect(),
        date,
        ..Default::default()
    };
    let mut wanted: Vec<(String, String)> = Vec::new();
    for entry in listing.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let entry = String::from_utf8_lossy(entry);
        let Some((head, path)) = entry.split_once('\t') else { continue };
        let fields: Vec<&str> = head.split_whitespace().collect();
        // Regular files only: no links, no submodules.
        let [mode, "blob", id, size] = fields.as_slice() else { continue };
        if !mode.starts_with("100") {
            continue;
        }
        let kind = kind(path);
        if path != "archview.toml" && kind == Kind::Other {
            continue;
        }
        if size.parse::<usize>().map_or(true, |size| size > MAX_FILE) {
            copy.skipped.large += 1;
        } else {
            wanted.push((id.to_string(), path.to_string()));
        }
    }

    let mut child = Command::new("git")
        .arg("-C")
        .arg(repository)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git: {e}"))?;
    let mut input = child.stdin.take().ok_or("git: no input")?;
    let ids: String = wanted.iter().map(|(id, _)| format!("{id}\n")).collect();
    let writer = std::thread::spawn(move || input.write_all(ids.as_bytes()));
    let mut output = BufReader::new(child.stdout.take().ok_or("git: no output")?);
    for (_, path) in &wanted {
        let mut head = String::new();
        output.read_line(&mut head).map_err(|e| format!("git: {e}"))?;
        let size: usize = head.split_whitespace().nth(2).and_then(|s| s.parse().ok()).ok_or("git: unexpected answer")?;
        let mut blob = vec![0; size + 1];
        output.read_exact(&mut blob).map_err(|e| format!("git: {e}"))?;
        blob.pop();
        match String::from_utf8(blob) {
            Ok(body) if path == "archview.toml" => copy.config = body,
            Ok(body) => {
                copy.files.insert(path.clone(), body.replace("\r\n", "\n"));
            }
            Err(_) => copy.skipped.unreadable += 1,
        }
    }
    writer.join().map_err(|_| "git: writer stopped")?.map_err(|e| format!("git: {e}"))?;
    child.wait().map_err(|e| format!("git: {e}"))?;
    Ok(filtered(copy))
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn folder_of(data: &Path, account: &str) -> Option<PathBuf> {
    valid_name(account).then(|| data.join("code").join(account))
}

/// Store a copy for one account, replacing the copy of the same name.
pub fn add(data: &Path, account: &str, name: &str, copy: Snapshot) -> Result<Snapshot, String> {
    if !valid_name(name) {
        return Err("name: letters, digits, dot, dash or underscore (64 at most)".into());
    }
    let folder = folder_of(data, account).ok_or("invalid account")?;
    let mut copy = filtered(copy);
    copy.name = name.to_string();
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        builder.mode(0o700);
        options.mode(0o600);
    }
    builder.create(&folder).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec(&copy).map_err(|e| e.to_string())?;
    let part = folder.join(format!(".{}.part", uuid::Uuid::new_v4().simple()));
    options.open(&part).and_then(|mut file| file.write_all(&body)).map_err(|e| e.to_string())?;
    std::fs::rename(&part, folder.join(format!("{name}.json"))).map_err(|e| e.to_string())?;
    Ok(copy)
}

/// The names of the copies of an account.
pub fn copies(data: &Path, account: &str) -> Vec<String> {
    let Some(folder) = folder_of(data, account) else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut found: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.strip_suffix(".json").map(str::to_string))
        .filter(|name| valid_name(name))
        .collect();
    found.sort();
    found
}

fn read(data: &Path, account: &str, name: &str) -> Option<Snapshot> {
    if !valid_name(name) {
        return None;
    }
    let body = std::fs::read(folder_of(data, account)?.join(format!("{name}.json"))).ok()?;
    serde_json::from_slice(&body).ok()
}

/// The folder where this instance keeps the copies.
pub(crate) fn data_of(app: &App) -> Option<PathBuf> {
    app.db_path.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf)
}

fn setting_key(account: &str, space: &str) -> String {
    format!("code:{account}:{space}")
}

/// The copy a folder is linked to, when it still exists.
fn linked(app: &App, account: &str, space: &str) -> Option<String> {
    let name = app.store.lock().ok()?.setting(&setting_key(account, space)).ok()??;
    let data = data_of(app)?;
    copies(&data, account).contains(&name).then_some(name)
}

/// Whether the explorer offers the map for this account: there is code to show.
pub(crate) fn offered(app: &App, account: &str) -> bool {
    data_of(app).is_some_and(|data| !copies(&data, account).is_empty())
}

/// The session's account, only when the folder is one of its own.
pub(crate) fn reader(app: &App, headers: &HeaderMap, space: &str) -> Result<(String, TreeData), Response> {
    let Some(account) = current_account(app, headers) else {
        return Err(Redirect::to("/").into_response());
    };
    let Some(store) = app.memory(&account) else { return Err(unavailable()) };
    let Ok(state) = store.state() else { return Err(unavailable()) };
    let tree = TreeData::build(&state, &account);
    if !tree.all().iter().any(|s| s == space) {
        let language = Language::negotiate(headers);
        let title = language.text(i18n::SPACE_NOT_FOUND);
        let body = format!(
            "<h1>{title}</h1><p><a class=\"btn\" href=\"/app/explorer\">{}</a></p>",
            language.text(i18n::EXPLORER)
        );
        return Err((StatusCode::NOT_FOUND, memory_page(language, title, &body)).into_response());
    }
    Ok((account, tree))
}

/// Marks the answers that need a wider script policy: the page itself, then its files.
#[derive(Clone, Copy)]
pub(crate) struct Scripts {
    pub asset: bool,
}

/// The texts the script of the page writes.
fn labels(language: Language) -> String {
    let pairs = [
        ("search", i18n::CM_SEARCH),
        ("loading", i18n::CM_LOADING),
        ("reading", i18n::CM_READING),
        ("failed", i18n::CM_FAILED),
        ("choose", i18n::CM_CHOOSE),
        ("chooseHint", i18n::CM_CHOOSE_HINT),
        ("fn", i18n::CM_FUNCTION),
        ("fns", i18n::CM_FUNCTIONS),
        ("file", i18n::CM_FILE),
        ("files", i18n::CM_FILES),
        ("lines", i18n::CM_LINES),
        ("callers", i18n::CM_CALLERS),
        ("callees", i18n::CM_CALLEES),
        ("usedBy", i18n::CM_USED_BY),
        ("uses", i18n::CM_USES),
        ("contains", i18n::CM_CONTAINS),
        ("call", i18n::CM_CALL),
        ("use", i18n::CM_USE),
        ("topLevel", i18n::CM_TOP_LEVEL),
        ("inferred", i18n::CM_INFERRED),
        ("inferredNote", i18n::CM_INFERRED_NOTE),
        ("wholeFile", i18n::CM_WHOLE_FILE),
        ("nobody", i18n::CM_NOBODY),
        ("nothing", i18n::CM_NOTHING),
        ("onMap", i18n::CM_ON_MAP),
        ("seeMap", i18n::CM_SEE_MAP),
        ("partialOne", i18n::CM_PARTIAL_ONE),
        ("partialMany", i18n::CM_PARTIAL_MANY),
        ("results", i18n::CM_RESULTS),
        ("noResult", i18n::CM_NO_RESULT),
        ("more", i18n::CM_MORE),
        ("back", i18n::CM_BACK),
        ("code", i18n::CM_CODE),
        ("read", i18n::CM_READ_IN_CODE),
        ("fit", i18n::CM_FIT),
        ("zoomIn", i18n::CM_ZOOM_IN),
        ("zoomOut", i18n::CM_ZOOM_OUT),
        ("map", i18n::CODE_MAP),
        ("syntax", i18n::CM_SYNTAX),
        ("syntaxOne", i18n::CM_SYNTAX_ONE),
        ("root", i18n::CM_ROOT_FILES),
        ("stale", i18n::CM_SESSION),
    ];
    let map: BTreeMap<&str, &str> = pairs.into_iter().map(|(key, label)| (key, language.text(label))).collect();
    serde_json::to_string(&map).unwrap_or_default()
}

fn notice(title: &str, detail: &str) -> String {
    format!("<div class=\"cm-notice\"><strong>{title}</strong><span>{detail}</span></div>")
}

fn count(language: Language, n: usize, one: i18n::Label, many: i18n::Label) -> String {
    language.format(if n == 1 { one } else { many }, &[("count", &n.to_string())])
}

/// The page of the map of one folder.
pub(crate) async fn page(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    UrlPath(space): UrlPath<String>,
) -> Response {
    let (account, tree) = match reader(&app, &headers, &space) {
        Ok(found) => found,
        Err(answer) => return answer,
    };
    let language = Language::negotiate(&headers);
    let data = data_of(&app);
    let available = data.as_deref().map(|d| copies(d, &account)).unwrap_or_default();
    let csrf = escape(&csrf_token(&headers));
    let name = linked(&app, &account, &space);
    let copy = name.as_deref().zip(data.as_deref()).and_then(|(n, d)| read(d, &account, n));
    let folder = format!("/app/explorer/{}", enc(&space));

    let mut chain = tree.ancestors(&space);
    chain.push(space.clone());
    let path: String = chain
        .iter()
        .map(|step| format!("<li><a href=\"/app/explorer/{}\">{}</a></li>", enc(step), escape(tree.label(step))))
        .collect();
    let mut out = format!(
        "<link rel=\"stylesheet\" href=\"{}codemap.css\"><div class=\"cm\"><div class=\"cm-head\"><ol class=\"cm-path\">{path}</ol>{}",
        base(),
        switch(language, &folder, Tab::Map, true, crate::progress::offered(&app)),
    );
    if let Some(copy) = &copy {
        let unlink = language.text(i18n::CM_UNLINK);
        out.push_str(&format!(
            "<p class=\"cm-rev\">{}</p><form method=\"post\" action=\"{folder}/carte/relier\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><input type=\"hidden\" name=\"name\" value=\"\"><button class=\"secondary small\" type=\"submit\">{unlink}</button></form>",
            escape(&language.format(
                i18n::CM_COPY,
                &[("name", &copy.name), ("revision", &copy.revision), ("date", &page_date(copy.date, language))]
            )),
        ));
    }
    out.push_str("</div>");

    match &copy {
        None => {
            out.push_str(&format!(
                "<div class=\"cm-empty\"><h2>{}</h2><p>{}</p>",
                language.text(i18n::CM_NO_LINK),
                language.text(i18n::CM_NO_LINK_HINT)
            ));
            if available.is_empty() {
                out.push_str(&format!("<p class=\"muted\">{}</p>", language.text(i18n::CM_NO_COPY)));
            } else {
                let options: String = available
                    .iter()
                    .map(|n| format!("<option value=\"{n}\">{n}</option>", n = escape(n)))
                    .collect();
                out.push_str(&format!(
                    "<form method=\"post\" action=\"{folder}/carte/relier\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><label for=\"cm-name\">{}</label><select id=\"cm-name\" name=\"name\">{options}</select><button type=\"submit\">{}</button></form>",
                    language.text(i18n::CM_COPY_LABEL),
                    language.text(i18n::CM_LINK)
                ));
            }
            out.push_str(&format!("<p class=\"cm-small\">{}</p></div>", language.text(i18n::CM_APART)));
        }
        Some(copy) => {
            let mut notices = String::new();
            let skipped = &copy.skipped;
            if skipped.secret + skipped.large + skipped.unreadable > 0 {
                let total = skipped.secret + skipped.large + skipped.unreadable;
                notices.push_str(&notice(
                    language.text(i18n::CM_LEFT_OUT),
                    &count(language, total, i18n::CM_LEFT_OUT_ONE, i18n::CM_LEFT_OUT_MANY),
                ));
            }
            if copy.files.is_empty() {
                out.push_str(&format!(
                    "{notices}<div class=\"cm-empty\"><h2>{}</h2><p>{}</p><a class=\"btn quiet\" href=\"{folder}\">{}</a></div>",
                    language.text(i18n::CM_NOTHING_READABLE),
                    language.text(i18n::CM_NO_SOURCE),
                    language.text(i18n::CM_SEE_FILES)
                ));
            } else {
                out.push_str(&format!(
                    "{notices}<div id=\"cm-app\" data-source=\"{folder}/carte/donnees\" data-labels=\"{}\"><p class=\"cm-status\" role=\"status\">{}</p></div><script type=\"module\" src=\"{}codemap.js\"></script>",
                    escape(&labels(language)),
                    language.text(i18n::CM_LOADING),
                    base(),
                ));
            }
        }
    }
    out.push_str("</div>");
    let mut response = memory_page(language, tree.label(&space), &out);
    response.extensions_mut().insert(Scripts { asset: false });
    response
}

/// The views of a folder.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Tab {
    Progress,
    Files,
    Map,
}

/// The choice between the views of a folder: its progress, its files, its code map.
pub(crate) fn switch(language: Language, folder: &str, tab: Tab, map: bool, progress: bool) -> String {
    let entry = |shown: bool, at: Tab, path: &str, label: &str| {
        let current = if tab == at { " aria-current=\"page\"" } else { "" };
        if shown { format!("<a href=\"{folder}{path}\"{current}>{label}</a>") } else { String::new() }
    };
    let followed = if matches!(language, Language::French) { "Suivi" } else { "Progress" };
    // With a progress page, the bare address of a folder opens the progress first: the files
    // view then keeps its own address, or nobody could reach it.
    let files = if progress { "/fichiers" } else { "" };
    format!(
        "<nav class=\"cm-switch\">{}{}{}</nav>",
        entry(progress, Tab::Progress, "/suivi", followed),
        entry(true, Tab::Files, files, language.text(i18n::FILES)),
        entry(map, Tab::Map, "/carte", language.text(i18n::CODE_MAP)),
    )
}

/// The sources of the linked copy, for the folder's owner only.
pub(crate) async fn data(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    UrlPath(space): UrlPath<String>,
) -> Response {
    let (account, _) = match reader(&app, &headers, &space) {
        Ok(found) => found,
        Err(answer) => return answer,
    };
    let copy = linked(&app, &account, &space).zip(data_of(&app)).and_then(|(n, d)| read(&d, &account, &n));
    match copy {
        Some(copy) => axum::Json(copy).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
pub(crate) struct Link {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    name: String,
}

/// Link a folder to one of the account's copies, or unlink it (empty name).
pub(crate) async fn link(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    UrlPath(space): UrlPath<String>,
    Form(asked): Form<Link>,
) -> Response {
    let (account, _) = match reader(&app, &headers, &space) {
        Ok(found) => found,
        Err(answer) => return answer,
    };
    if !csrf_ok(&headers, &asked.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let known = data_of(&app).map(|d| copies(&d, &account)).unwrap_or_default();
    if !asked.name.is_empty() && !known.contains(&asked.name) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let saved = app.store.lock().ok().map(|store| store.set_setting(&setting_key(&account, &space), &asked.name).is_ok());
    if saved != Some(true) {
        return unavailable();
    }
    Redirect::to(&format!("/app/explorer/{}/carte", enc(&space))).into_response()
}

/// The version is in the address: an update changes it, so no old copy is ever kept.
fn base() -> String {
    format!("/codemap/{}/", env!("CARGO_PKG_VERSION"))
}

macro_rules! vendored {
    ($name:expr, $($file:literal => $mime:expr),+ $(,)?) => {
        match $name {
            $($file => Some((include_bytes!(concat!("../vendor/codemap/", $file)).as_slice(), $mime)),)+
            _ => None,
        }
    };
}

fn asset(name: &str) -> Option<(&'static [u8], &'static str)> {
    const JS: &str = "text/javascript; charset=utf-8";
    const CSS: &str = "text/css; charset=utf-8";
    const WASM: &str = "application/wasm";
    const TEXT: &str = "text/plain; charset=utf-8";
    vendored!(name,
        "codemap.js" => JS,
        "codemap.css" => CSS,
        "worker.js" => JS,
        "analysis.js" => JS,
        "hierarchy.js" => JS,
        "sources.js" => JS,
        "web-tree-sitter.js" => JS,
        "web-tree-sitter.wasm" => WASM,
        "tree-sitter-python.wasm" => WASM,
        "tree-sitter-javascript.wasm" => WASM,
        "tree-sitter-typescript.wasm" => WASM,
        "tree-sitter-tsx.wasm" => WASM,
        "tree-sitter-go.wasm" => WASM,
        "tree-sitter-java.wasm" => WASM,
        "tree-sitter-c-sharp.wasm" => WASM,
        "tree-sitter-rust.wasm" => WASM,
        "tree-sitter-swift.wasm" => WASM,
        "toml/date.js" => JS,
        "toml/error.js" => JS,
        "toml/extract.js" => JS,
        "toml/index.js" => JS,
        "toml/parse.js" => JS,
        "toml/primitive.js" => JS,
        "toml/stringify.js" => JS,
        "toml/struct.js" => JS,
        "toml/util.js" => JS,
        "VERSIONS.md" => TEXT,
        "architecture-explorer-LICENSE.txt" => TEXT,
        "web-tree-sitter-LICENSE.txt" => TEXT,
        "tree-sitter-wasm-LICENSE.txt" => TEXT,
        "smol-toml-LICENSE.txt" => TEXT,
    )
}

/// `/codemap/{version}/{file}`: the vendored files and the script of the page.
pub(crate) async fn file(UrlPath((_, name)): UrlPath<(String, String)>) -> Response {
    let Some((content, mime)) = asset(&name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut response = (
        [(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "public, max-age=31536000, immutable")],
        content,
    )
        .into_response();
    response.extensions_mut().insert(Scripts { asset: true });
    response
}

#[cfg(test)]
mod addresses {
    use super::*;

    #[test]
    fn the_files_view_keeps_its_own_address_beside_the_progress() {
        let with = switch(Language::French, "/f", Tab::Files, false, true);
        assert!(with.contains("/f/fichiers"), "{with}");
        let without = switch(Language::French, "/f", Tab::Files, false, false);
        assert!(!without.contains("/fichiers"), "{without}");
        assert!(without.contains("<a href=\"/f\" aria-current=\"page\">"), "{without}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependencies_builds_hidden_files_and_secrets_are_left_out() {
        for path in ["node_modules/a.js", "target/debug/x.rs", ".env", ".github/a.js", "a/Pods/b.swift", "x.min.js", "key.pem", "../a.rs", "/a.rs"] {
            assert_eq!(kind(path), Kind::Other, "{path}");
        }
        assert_eq!(kind("src/lib.rs"), Kind::Source);
        assert_eq!(kind("App/Main.swift"), Kind::Source);
        let key = format!("-----BEGIN {}-----\n{}\n", concat!("PRIVATE ", "KEY"), "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSj");
        assert!(looks_secret(&key));
        assert!(looks_secret(&format!("let t = \"ghp_{}\";", "a1B2c3D4e5F6g7H8i9J0")));
        assert!(!looks_secret("if line.contains(\"PRIVATE KEY-----\") { hide(\"ghp_\") }"));
        assert!(!looks_secret(&format!("let example = \"sk-ant-{}\";", "x".repeat(20))));
    }
}
