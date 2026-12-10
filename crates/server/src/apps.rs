// SPDX-License-Identifier: AGPL-3.0-only
//! Pages applicatives : un fichier `*.app.html` rangé dans un espace, affiché dans un
//! cadre isolé. La page n'a ni cookie ni réseau : elle demande ses données à la page
//! Arcula qui l'entoure, qui ne les sert que pour l'espace du fichier, avec les droits du
//! compte connecté et les mêmes règles d'écriture que les assistants.

use arcula_core::{FileStatus, KeyAuth, RowStatus};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::site::{csrf_ok, csrf_token, current_account, escape};
use crate::App;

pub const SUFFIX: &str = ".app.html";
const MAX_BYTES: u64 = 1024 * 1024;

/// Marque une réponse qui garde sa propre politique de sécurité (contenu isolé).
#[derive(Clone, Copy)]
pub struct Isolated;

/// Pas de réseau, pas de formulaire envoyé, origine opaque : la page ne peut rien sortir.
pub const ISOLATED_CSP: &str = "sandbox allow-scripts allow-forms; default-src 'none'; \
     script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; \
     webrtc 'block'; form-action 'none'; base-uri 'none'; frame-ancestors 'self'";

/// Petit client injecté dans chaque page : `await arcula.call(op, arguments)`.
const CLIENT: &str = "<script>(()=>{let n=0;const w=new Map();addEventListener('message',e=>{if(e.source!==parent)return;const p=w.get(e.data&&e.data.id);if(!p)return;w.delete(e.data.id);e.data.ok?p.ok(e.data.data):p.ko(new Error(e.data.error))});window.arcula={call(op,args){return new Promise((ok,ko)=>{const id=++n;w.set(id,{ok,ko});parent.postMessage({id,op,args:args||{}},'*')})}}})()</script>";

const BRIDGE: &str = "<script>(()=>{const f=document.getElementById('page-app');addEventListener('message',async e=>{if(e.source!==f.contentWindow)return;const m=e.data||{};let out;try{const r=await fetch(f.dataset.api,{method:'POST',credentials:'same-origin',headers:{'content-type':'application/json'},body:JSON.stringify({csrf:f.dataset.csrf,op:m.op,args:m.args})});const b=await r.json();out=r.ok?{id:m.id,ok:true,data:b}:{id:m.id,ok:false,error:b.error}}catch(_){out={id:m.id,ok:false,error:'Connexion interrompue. Réessayez.'}}f.contentWindow.postMessage(out,'*')})})()</script>";

pub struct Page {
    pub id: String,
    pub space: String,
    pub title: String,
}

fn read_title(html: &str, name: &str) -> String {
    html.split_once("<title>")
        .and_then(|(_, rest)| rest.split_once("</title>"))
        .map(|(title, _)| title.trim().to_string())
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| crate::words::label(&name.trim_end_matches(SUFFIX).replace('-', " ")))
}

fn find(app: &App, account: &str, id: &str) -> Option<(Page, String)> {
    let state = app.memory(account)?.state().ok()?;
    let file = state.files.values().find(|f| {
        f.account == account && f.id == id && f.status == FileStatus::Active && f.name.ends_with(SUFFIX) && f.size <= MAX_BYTES && !state.is_retired(account, &f.space)
    })?;
    let html = String::from_utf8(crate::files::read_blob(app, account, &file.sha256).ok()?).ok()?;
    let page = Page { id: file.id.clone(), space: file.space.clone(), title: read_title(&html, &file.name) };
    Some((page, html))
}

/// Les pages du compte, pour l'accueil des tableaux de bord.
pub fn listing(app: &App, account: &str) -> Vec<Page> {
    let ids: Vec<String> = {
        let Some(store) = app.memory(account) else { return Vec::new() };
        let Ok(state) = store.state() else { return Vec::new() };
        state.files.values().filter(|f| f.account == account && f.status == FileStatus::Active && f.name.ends_with(SUFFIX)).map(|f| f.id.clone()).collect()
    };
    let mut pages: Vec<Page> = ids.iter().filter_map(|id| find(app, account, id).map(|(page, _)| page)).collect();
    pages.sort_by(|a, b| a.title.cmp(&b.title));
    pages
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, crate::site::page("Page introuvable", "<h1>Page introuvable</h1><p>Cette page n'existe pas ou a été retirée.</p><p><a href=\"/app/dashboards\">Retour aux tableaux de bord</a></p>")).into_response()
}

pub async fn page(State(app): State<App>, headers: HeaderMap, Path((space, id)): Path<(String, String)>) -> Response {
    let Some(account) = current_account(&app, &headers) else { return Redirect::to("/").into_response() };
    let Some((found, _)) = find(&app, &account, &id).filter(|(p, _)| p.space == space) else { return not_found() };
    let csrf = csrf_token(&headers);
    let (space, id, title) = (escape(&found.space), escape(&found.id), escape(&found.title));
    let body = format!(
        "<p class=\"crumbs page-bar\"><a href=\"/app/dashboards\">‹ Tableaux de bord</a> <span>{title}</span></p><iframe id=\"page-app\" class=\"page-app\" title=\"{title}\" sandbox=\"allow-scripts allow-forms\" src=\"/app/page/{space}/{id}/contenu\" data-api=\"/app/page/{space}/{id}/api\" data-csrf=\"{}\"></iframe>{BRIDGE}",
        escape(&csrf)
    );
    crate::site::page_public(&found.title, &body).into_response()
}

pub async fn content(State(app): State<App>, headers: HeaderMap, Path((space, id)): Path<(String, String)>) -> Response {
    let Some(account) = current_account(&app, &headers) else { return not_found() };
    let Some((_, html)) = find(&app, &account, &id).filter(|(p, _)| p.space == space) else { return not_found() };
    let html = match html.find("<head>") {
        Some(at) => format!("{}{CLIENT}{}", &html[..at + 6], &html[at + 6..]),
        None => format!("<!doctype html><meta charset=\"utf-8\">{CLIENT}{html}"),
    };
    let mut response = ([(header::CACHE_CONTROL, "no-store")], Html(html)).into_response();
    response.extensions_mut().insert(Isolated);
    response
}

/// Les seules opérations offertes à une page, toutes bornées à son espace.
fn operate(app: &App, auth: &KeyAuth, space: &str, op: &str, args: &Value) -> Result<Value, String> {
    let run = |name: &str, args: Value| crate::mcp::run_tool(app, auth, name, args);
    let text = |field: &str| args[field].as_str().unwrap_or("").to_string();
    let outside = || "Cette donnée n'appartient pas à l'espace de la page.".to_string();
    // Identifiants complets seulement : ni préfixe ni nom, pour rester dans l'espace.
    let base_here = |wanted: &str| -> Result<(), String> {
        let state = app.memory(&auth.account).and_then(|s| s.state().ok()).ok_or_else(outside)?;
        state.bases.values().any(|b| b.account == auth.account && b.space == space && b.id == wanted).then_some(()).ok_or_else(outside)
    };
    let row_here = |wanted: &str| -> Result<(), String> {
        let state = app.memory(&auth.account).and_then(|s| s.state().ok()).ok_or_else(outside)?;
        state.bases.values().any(|b| b.account == auth.account && b.space == space && b.row_log.iter().any(|r| r.id == wanted && r.status == RowStatus::Active)).then_some(()).ok_or_else(outside)
    };
    match op {
        "bases" => run("base_list", json!({ "space": space })),
        "rows" => {
            base_here(&text("base"))?;
            let mut wanted = json!({ "base": text("base") });
            for field in ["filters", "limit", "cursor", "oldest_first"] {
                if !args[field].is_null() {
                    wanted[field] = args[field].clone();
                }
            }
            run("base_rows", wanted)
        }
        "add" => {
            base_here(&text("base"))?;
            let mut row = json!({ "values": args["values"] });
            // Une origine rend l'envoi rejouable sans doublon.
            if args["origin"].is_array() {
                row["origin"] = args["origin"].clone();
            }
            run("base_add", json!({ "base": text("base"), "rows": [row] }))
        }
        "update" => {
            row_here(&text("row"))?;
            run("base_update", json!({ "row": text("row"), "values": args["values"], "reason": "Modifié depuis une page" }))
        }
        "retire" => {
            row_here(&text("row"))?;
            run("base_retire", json!({ "row": text("row"), "reason": "Retiré depuis une page" }))
        }
        _ => Err("Opération inconnue.".to_string()),
    }
}

pub async fn api(State(app): State<App>, headers: HeaderMap, Path((space, id)): Path<(String, String)>, Json(request): Json<Value>) -> Response {
    let refuse = |status: StatusCode, text: &str| (status, Json(json!({ "error": text }))).into_response();
    if !csrf_ok(&headers, request["csrf"].as_str().unwrap_or("")) {
        return refuse(StatusCode::FORBIDDEN, "Session expirée. Rechargez la page.");
    }
    let Some(account) = current_account(&app, &headers) else { return refuse(StatusCode::FORBIDDEN, "Session expirée. Rechargez la page.") };
    if find(&app, &account, &id).filter(|(p, _)| p.space == space).is_none() {
        return refuse(StatusCode::NOT_FOUND, "Page introuvable.");
    }
    let auth = KeyAuth::local(&account);
    match operate(&app, &auth, &space, request["op"].as_str().unwrap_or(""), &request["args"]) {
        Ok(done) => Json(done).into_response(),
        Err(detail) => {
            eprintln!("arcula: page, opération refusée : {detail}");
            refuse(StatusCode::BAD_REQUEST, "Rien n'a été enregistré. Vérifiez les valeurs, puis réessayez.")
        }
    }
}
