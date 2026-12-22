// SPDX-License-Identifier: AGPL-3.0-only
//! Liste des assistants de la page Connexions : une ligne par assistant, une fenêtre qui guide
//! la connexion, et les accès déjà accordés rangés sous l'assistant qui les utilise.

use crate::i18n::{self, Language};
use crate::site::{escape, grant_scopes_label};
use crate::{ui::icon, App};

// Tracés de Simple Icons (CC0).
const MISTRAL_LOGO: &str = "M17.143 3.429v3.428h-3.429v3.429h-3.428V6.857H6.857V3.43H3.43v13.714H0v3.428h10.286v-3.428H6.857v-3.429h3.429v3.429h3.429v-3.429h3.428v3.429h-3.428v3.428H24v-3.428h-3.43V3.429z";
const GEMINI_LOGO: &str = "M11.04 19.32Q12 21.51 12 24q0-2.49.93-4.68.96-2.19 2.58-3.81t3.81-2.55Q21.51 12 24 12q-2.49 0-4.68-.93a12.3 12.3 0 0 1-3.81-2.58 12.3 12.3 0 0 1-2.58-3.81Q12 2.49 12 0q0 2.49-.96 4.68-.93 2.19-2.55 3.81a12.3 12.3 0 0 1-3.81 2.58Q2.49 12 0 12q2.49 0 4.68.96 2.19.93 3.81 2.55t2.55 3.81";
const CLAUDE_LOGO: &str = "m4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z";
const OPENAI_LOGO: &str = "M22.2819 9.8211a5.9847 5.9847 0 0 0-.5157-4.9108 6.0462 6.0462 0 0 0-6.5098-2.9A6.0651 6.0651 0 0 0 4.9807 4.1818a5.9847 5.9847 0 0 0-3.9977 2.9 6.0462 6.0462 0 0 0 .7427 7.0966 5.98 5.98 0 0 0 .511 4.9107 6.051 6.051 0 0 0 6.5146 2.9001A5.9847 5.9847 0 0 0 13.2599 24a6.0557 6.0557 0 0 0 5.7718-4.2058 5.9894 5.9894 0 0 0 3.9977-2.9001 6.0557 6.0557 0 0 0-.7475-7.0729zm-9.022 12.6081a4.4755 4.4755 0 0 1-2.8764-1.0408l.1419-.0804 4.7783-2.7582a.7948.7948 0 0 0 .3927-.6813v-6.7369l2.02 1.1686a.071.071 0 0 1 .038.052v5.5826a4.504 4.504 0 0 1-4.4945 4.4944zm-9.6607-4.1254a4.4708 4.4708 0 0 1-.5346-3.0137l.142.0852 4.783 2.7582a.7712.7712 0 0 0 .7806 0l5.8428-3.3685v2.3324a.0804.0804 0 0 1-.0332.0615L9.74 19.9502a4.4992 4.4992 0 0 1-6.1408-1.6464zM2.3408 7.8956a4.485 4.485 0 0 1 2.3655-1.9728V11.6a.7664.7664 0 0 0 .3879.6765l5.8144 3.3543-2.0201 1.1685a.0757.0757 0 0 1-.071 0l-4.8303-2.7865A4.504 4.504 0 0 1 2.3408 7.872zm16.5963 3.8558L13.1038 8.364 15.1192 7.2a.0757.0757 0 0 1 .071 0l4.8303 2.7913a4.4944 4.4944 0 0 1-.6765 8.1042v-5.6772a.79.79 0 0 0-.407-.667zm2.0107-3.0231l-.142-.0852-4.7735-2.7818a.7759.7759 0 0 0-.7854 0L9.409 9.2297V6.8974a.0662.0662 0 0 1 .0284-.0615l4.8303-2.7866a4.4992 4.4992 0 0 1 6.6802 4.66zM8.3065 12.863l-2.02-1.1638a.0804.0804 0 0 1-.038-.0567V6.0742a4.4992 4.4992 0 0 1 7.3757-3.4537l-.142.0805L8.704 5.459a.7948.7948 0 0 0-.3927.6813zm1.0976-2.3654l2.602-1.4998 2.6069 1.4998v2.9994l-2.5974 1.4997-2.6067-1.4997Z";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Claude,
    ChatGpt,
    ClaudeCode,
    Codex,
    Mistral,
    Gemini,
    VsCode,
    Other,
}

const KINDS: [Kind; 8] = [Kind::Claude, Kind::ChatGpt, Kind::ClaudeCode, Kind::Codex, Kind::Mistral, Kind::Gemini, Kind::VsCode, Kind::Other];

impl Kind {
    fn id(self) -> &'static str {
        match self {
            Kind::Claude => "claude",
            Kind::ChatGpt => "chatgpt",
            Kind::ClaudeCode => "claude-code",
            Kind::Codex => "codex",
            Kind::Mistral => "mistral",
            Kind::Gemini => "gemini",
            Kind::VsCode => "vscode",
            Kind::Other => "autre",
        }
    }

    fn name(self, language: Language) -> &'static str {
        match self {
            Kind::Claude => "Claude",
            Kind::ChatGpt => "ChatGPT",
            Kind::ClaudeCode => "Claude Code",
            Kind::Codex => "Codex",
            Kind::Mistral => "Mistral",
            Kind::Gemini => "Gemini",
            Kind::VsCode => "VS Code",
            Kind::Other => language.text(i18n::AST_OTHER_APP),
        }
    }

    fn detail(self, language: Language) -> &'static str {
        match self {
            Kind::Claude => language.text(i18n::AST_DETAIL_CLAUDE),
            Kind::ChatGpt => language.text(i18n::AST_DETAIL_CHATGPT),
            Kind::Mistral => language.text(i18n::AST_DETAIL_MISTRAL),
            Kind::Gemini => language.text(i18n::AST_DETAIL_GEMINI),
            Kind::ClaudeCode | Kind::Codex => language.text(i18n::AST_DETAIL_COMPUTER),
            Kind::VsCode => language.text(i18n::AST_DETAIL_COMPUTER),
            Kind::Other => language.text(i18n::AST_DETAIL_OTHER),
        }
    }

    fn logo(self) -> String {
        let (class, path) = match self {
            Kind::Claude | Kind::ClaudeCode => ("logo-ai claude", CLAUDE_LOGO),
            Kind::ChatGpt | Kind::Codex => ("logo-ai", OPENAI_LOGO),
            Kind::Mistral => ("logo-ai mistral", MISTRAL_LOGO),
            Kind::Gemini => ("logo-ai gemini", GEMINI_LOGO),
            Kind::VsCode => return icon("code"),
            Kind::Other => return icon("plug"),
        };
        format!("<svg class=\"{class}\" viewBox=\"0 0 24 24\" aria-hidden=\"true\" focusable=\"false\"><path d=\"{path}\"/></svg>")
    }

    /// The return address of Claude and ChatGPT belongs to them, so it proves who is connected.
    /// The programs on the person's own computer all return to it: only their name tells them apart,
    /// and a remote application cannot borrow it.
    fn of(name: &str, redirects: &[String]) -> Kind {
        let all_on = |hosts: &[&str]| {
            !redirects.is_empty()
                && redirects.iter().all(|uri| {
                    uri.strip_prefix("https://")
                        .and_then(|rest| rest.split(['/', '?', '#']).next())
                        .is_some_and(|host| hosts.contains(&host))
                })
        };
        if all_on(&["claude.ai", "claude.com"]) {
            return Kind::Claude;
        }
        if all_on(&["chatgpt.com", "chat.openai.com"]) {
            return Kind::ChatGpt;
        }
        // Mistral Vibe on the web calls from Mistral's own servers; its command line returns to this computer.
        // The web callbacks seen in practice come from two exact hosts (the chat and the integrations
        // callback, the latter registered by the client named "mistral-mcp-client"): only these hosts
        // are accepted, so that a look-alike subdomain cannot borrow the displayed name.
        let mistral_host = |host: &str| matches!(host, "chat.mistral.ai" | "callback.mistral.ai");
        if !redirects.is_empty()
            && redirects.iter().all(|uri| {
                uri.strip_prefix("https://").and_then(|rest| rest.split(['/', '?', '#']).next()).is_some_and(mistral_host)
            })
        {
            return Kind::Mistral;
        }
        if all_on(&["gemini.google.com"]) {
            return Kind::Gemini;
        }
        // Command-line clients return to this computer. VS Code also uses its documented HTTPS redirect.
        let cli_local = !redirects.is_empty()
            && redirects.iter().all(|uri| crate::oauth::loopback_parts(uri).is_some());
        let local = !redirects.is_empty()
            && redirects.iter().all(|uri| {
                crate::oauth::loopback_parts(uri).is_some() || uri == "https://vscode.dev/redirect"
            });
        let name = if local { name.trim().to_lowercase() } else { String::new() };
        if name.starts_with("claude code") && cli_local {
            Kind::ClaudeCode
        } else if name.starts_with("codex") && cli_local {
            Kind::Codex
        } else if (name.starts_with("mistral") || name == "vibe") && cli_local {
            Kind::Mistral
        } else if name.starts_with("gemini cli") && cli_local {
            // Gemini CLI registers its OAuth client as "Gemini CLI MCP Client" and returns to
            // http://localhost:<port>/oauth/callback (official documentation).
            Kind::Gemini
        } else if name.starts_with("visual studio code") || name.starts_with("vs code") {
            Kind::VsCode
        } else {
            Kind::Other
        }
    }
}

struct Grant {
    kind: Kind,
    client_id: String,
    name: String,
    scopes: String,
    created: i64,
    used: Option<i64>,
}

/// One entry per application, even when it was authorized twice with different rights.
fn grants(app: &App, account: &str) -> Vec<Grant> {
    let Ok(store) = app.store.lock() else { return Vec::new() };
    let mut out: Vec<Grant> = Vec::new();
    for (client_id, name, scopes, created, used) in store.oauth_grants(account).unwrap_or_default() {
        if let Some(known) = out.iter_mut().find(|grant| grant.client_id == client_id) {
            known.scopes = format!("{} {scopes}", known.scopes);
            known.created = known.created.min(created);
            known.used = known.used.max(used);
            continue;
        }
        let redirects = store.oauth_client(&client_id).ok().flatten().map(|client| client.redirect_uris).unwrap_or_default();
        out.push(Grant { kind: Kind::of(&name, &redirects), client_id, name, scopes, created, used });
    }
    out
}

pub(crate) fn day(at: i64, language: Language) -> String {
    let Some(at) = chrono::DateTime::from_timestamp(at, 0) else { return "—".to_string() };
    let date = at.with_timezone(&chrono::Local).date_naive();
    match (chrono::Local::now().date_naive() - date).num_days() {
        0 => language.text(i18n::AST_DAY_TODAY).to_string(),
        1 => language.text(i18n::AST_DAY_YESTERDAY).to_string(),
        days @ 2..=30 => language.format(i18n::AST_DAY_DAYS, &[("days", &days.to_string())]),
        _ => language.format(
            i18n::AST_DAY_ON,
            &[("date", &date.format("%d/%m/%Y").to_string())],
        ),
    }
}

fn last_use(used: Option<i64>, language: Language) -> String {
    used.map(|at| language.format(i18n::AST_USED, &[("when", &day(at, language))]))
        .unwrap_or_else(|| language.text(i18n::AST_NOT_USED).to_string())
}

/// Claude, ChatGPT and the web modes of Mistral and Gemini call from their own servers:
/// they need a public https address, on port 443.
fn reachable_from_outside(address: &str) -> bool {
    if address.len() > 2000
        || address.contains('#')
        || address.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return false;
    }
    let Ok(parsed) = url::Url::parse(address) else { return false };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some_and(|port| port != 443)
    {
        return false;
    }
    let Some(url::Host::Domain(host)) = parsed.host() else { return false };
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if host.is_empty()
        || ["localhost", ".local", ".lan", ".home", ".internal", ".localhost"].iter().any(|end| {
            host == end.trim_start_matches('.') || host.ends_with(end)
        })
    {
        return false;
    }
    host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

fn steps(items: &[String]) -> String {
    format!("<ol class=\"steps\">{}</ol>", items.iter().map(|item| format!("<li><div>{item}</div></li>")).collect::<String>())
}

fn open_button(href: &str, logo: &str, label: &str, new_tab: bool, language: Language) -> String {
    let (target, arrow) = if new_tab {
        (
            " target=\"_blank\" rel=\"noopener\"",
            format!(
                "<span aria-hidden=\"true\">↗</span><span class=\"sr\"> {}</span>",
                language.text(i18n::AST_NEW_TAB)
            ),
        )
    } else {
        ("", String::new())
    };
    format!("<p class=\"go\"><a class=\"btn\" href=\"{}\"{target}>{logo}{label}{arrow}</a></p>", escape(href))
}

fn guide(kind: Kind, base: &str, language: Language) -> String {
    let address = format!("{base}/mcp");
    let shown = escape(&address);
    let authorize = language.text(i18n::GUIDE_AUTHORIZE).to_string();
    let unreachable = |name: &str, label| {
        format!(
            "<p class=\"alert warn\">{} <a href=\"/brancher\">{}</a></p>",
            language.format(
                label,
                &[("name", name), ("address", &shown)],
            ),
            language.text(i18n::GUIDE_SEE_GUIDE),
        )
    };
    if matches!(kind, Kind::Claude | Kind::ChatGpt) && !reachable_from_outside(base) {
        return unreachable(kind.name(language), i18n::GUIDE_UNREACHABLE);
    }
    match kind {
        Kind::Claude => format!(
            "{}{}<p class=\"muted small\">{}</p>",
            steps(&[
                language.text(i18n::GUIDE_CLAUDE_STEP_1).to_string(),
                language.text(i18n::GUIDE_CLAUDE_STEP_2).to_string(),
                authorize,
            ]),
            open_button(
                &crate::tutorial::claude_link(&address),
                &kind.logo(),
                language.text(i18n::GUIDE_ADD_CLAUDE),
                true,
                language
            ),
            language.text(i18n::GUIDE_CLAUDE_NOTE),
        ),
        Kind::ChatGpt => format!(
            "{}{}",
            steps(&[
                format!("{}<pre data-copy>{shown}</pre>", language.text(i18n::GUIDE_COPY_ADDRESS)),
                language.text(i18n::GUIDE_CHATGPT_STEP_2).to_string(),
                language.text(i18n::GUIDE_CHATGPT_STEP_3).to_string(),
                language.text(i18n::GUIDE_CHATGPT_STEP_4).to_string(),
                authorize,
            ]),
            open_button("https://chatgpt.com/plugins", &kind.logo(), language.text(i18n::GUIDE_OPEN_CHATGPT), true, language)
        ),
        Kind::ClaudeCode => steps(&[
            format!(
                "{}<pre data-copy>claude mcp add --transport http arcula {shown} &amp;&amp; claude mcp login arcula</pre>",
                language.text(i18n::GUIDE_COPY_COMMAND)
            ),
            authorize,
        ]),
        Kind::Codex => steps(&[
            format!(
                "{}<pre data-copy>codex mcp add arcula --url {shown}</pre>",
                language.text(i18n::GUIDE_COPY_COMMAND)
            ),
            authorize,
        ]),
        Kind::Mistral => format!(
            "<h3>{}</h3>{}<p class=\"muted small\">{}</p>\
<h3>{}</h3>{}{}",
            language.text(i18n::GUIDE_MISTRAL_WEB_HEADING),
            if reachable_from_outside(base) {
                steps(&[
                    format!("{}<pre data-copy>{shown}</pre>", language.text(i18n::GUIDE_COPY_ADDRESS)),
                    language.text(i18n::GUIDE_MISTRAL_STEP_2).to_string(),
                    language.text(i18n::GUIDE_MISTRAL_STEP_3).to_string(),
                    authorize.clone(),
                ])
            } else {
                format!(
                    "<p class=\"alert warn\">{} <a href=\"/brancher\">{}</a></p>",
                    language.format(i18n::GUIDE_MISTRAL_UNREACHABLE, &[("address", &shown)]),
                    language.text(i18n::GUIDE_SEE_GUIDE),
                )
            },
            language.text(i18n::GUIDE_MISTRAL_NOTE),
            language.text(i18n::GUIDE_MISTRAL_CLI_HEADING),
            steps(&[
                format!(
                    "{}<pre data-copy>vibe mcp add arcula --transport streamable-http --url {shown}</pre>",
                    language.text(i18n::GUIDE_MISTRAL_CLI_STEP)
                ),
                authorize,
            ]),
            format!(
                "<p class=\"go\"><a class=\"touch\" href=\"https://docs.mistral.ai/vibe/work/web/connectors/mcp-connectors\" target=\"_blank\" rel=\"noopener\">{}<span aria-hidden=\"true\"> ↗</span><span class=\"sr\"> {}</span></a> <a class=\"touch\" href=\"https://docs.mistral.ai/vibe/code/cli/mcp-servers\" target=\"_blank\" rel=\"noopener\">{}<span aria-hidden=\"true\"> ↗</span><span class=\"sr\"> {}</span></a></p>",
                language.text(i18n::GUIDE_MISTRAL_DOC),
                language.text(i18n::AST_NEW_TAB),
                language.text(i18n::GUIDE_VIBE_DOC),
                language.text(i18n::AST_NEW_TAB),
            ),
        ),
        Kind::Gemini => format!(
            "<h3>{}</h3>{}<p class=\"muted small\">{}</p>\
<p class=\"muted small\">{}</p>\
<h3>{}</h3>{}{}",
            language.text(i18n::GUIDE_GEMINI_WEB_HEADING),
            if reachable_from_outside(base) {
                steps(&[
                    format!("{}<pre data-copy>{shown}</pre>", language.text(i18n::GUIDE_COPY_ADDRESS)),
                    language.text(i18n::GUIDE_GEMINI_STEP_2).to_string(),
                    language.text(i18n::GUIDE_GEMINI_STEP_3).to_string(),
                    authorize.clone(),
                ])
            } else {
                format!(
                    "<p class=\"alert warn\">{} <a href=\"/brancher\">{}</a></p>",
                    language.format(i18n::GUIDE_GEMINI_UNREACHABLE, &[("address", &shown)]),
                    language.text(i18n::GUIDE_SEE_GUIDE),
                )
            },
            language.text(i18n::GUIDE_GEMINI_NOTE_1),
            language.text(i18n::GUIDE_GEMINI_NOTE_2),
            language.text(i18n::GUIDE_GEMINI_CLI_HEADING),
            steps(&[
                format!(
                    "{}<pre data-copy>gemini mcp add --transport http arcula {shown}</pre>",
                    language.text(i18n::GUIDE_COPY_COMMAND)
                ),
                // The command itself is not translated: it is what the person
                // types in the terminal.
                format!(
                    "{}<pre data-copy>/mcp auth arcula</pre>",
                    language.text(i18n::GUIDE_GEMINI_CLI_STEP_2)
                ),
                authorize,
            ]),
            format!(
                "<p class=\"go\"><a class=\"touch\" href=\"https://support.google.com/gemini/answer/17209137?hl=en\" target=\"_blank\" rel=\"noopener\">{}<span aria-hidden=\"true\"> ↗</span><span class=\"sr\"> {}</span></a> <a class=\"touch\" href=\"https://github.com/google-gemini/gemini-cli/blob/main/docs/tools/mcp-server.md\" target=\"_blank\" rel=\"noopener\">{}<span aria-hidden=\"true\"> ↗</span><span class=\"sr\"> {}</span></a></p>",
                language.text(i18n::GUIDE_GOOGLE_DOC),
                language.text(i18n::AST_NEW_TAB),
                language.text(i18n::GUIDE_GEMINI_CLI_DOC),
                language.text(i18n::AST_NEW_TAB),
            ),
        ),
        Kind::VsCode => format!(
            "{}{}",
            steps(&[
                language.text(i18n::GUIDE_VSCODE_STEP_1).to_string(),
                language.text(i18n::GUIDE_VSCODE_STEP_2).to_string(),
                authorize,
            ]),
            open_button(
                &crate::tutorial::vscode_link(&address),
                &kind.logo(),
                language.text(i18n::GUIDE_ADD_VSCODE),
                false,
                language
            ),
        ),
        Kind::Other => format!(
            "{}<p>{}</p>\
<p class=\"go\"><button type=\"button\" class=\"secondary\" data-open=\"nouvelle-cle\">{}{}</button> <a class=\"touch\" href=\"/brancher\">{}</a></p>",
            steps(&[
                format!(
                    "{}<pre data-copy>{shown}</pre>",
                    language.text(i18n::GUIDE_OTHER_STEP_1)
                ),
                authorize,
            ]),
            language.text(i18n::GUIDE_OTHER_NO_PAGE),
            icon("plus"),
            language.text(i18n::GUIDE_NEW_KEY),
            language.text(i18n::CONN_GUIDES),
        ),
    }
}

fn access_list(grants: &[&Grant], language: Language) -> String {
    let items: String = grants
        .iter()
        .map(|grant| {
            format!(
                "<li><div><strong>{name}</strong><span>{rights}</span><span>{connected}</span></div>\
<form method=\"post\" action=\"/account/oauth/revoke\"><input type=\"hidden\" name=\"client_id\" value=\"{id}\"><button type=\"submit\" class=\"danger small\" aria-label=\"{aria}\">{remove}</button></form></li>",
                name = escape(&grant.name),
                rights = language.format(
                    i18n::AST_RIGHTS,
                    &[("scopes", &escape(&grant_scopes_label(&grant.scopes, language)))],
                ),
                connected = language.format(
                    i18n::AST_CONNECTED_ON,
                    &[
                        ("created", &day(grant.created, language)),
                        ("used", &last_use(grant.used, language).to_lowercase()),
                    ],
                ),
                id = escape(&grant.client_id),
                aria = language.format(
                    i18n::AST_REMOVE_ACCESS_OF,
                    &[
                        ("name", &escape(&grant.name)),
                        ("scopes", &escape(&grant_scopes_label(&grant.scopes, language))),
                        ("created", &day(grant.created, language)),
                    ],
                ),
                remove = language.text(i18n::AST_REMOVE_ACCESS),
            )
        })
        .collect();
    format!("<ul class=\"accesses\">{items}</ul>")
}

/// A window opened by any button carrying `data-open` with its identifier.
pub(crate) fn window(id: &str, title: &str, content: &str, language: Language) -> String {
    format!(
        "<dialog class=\"sheet\" id=\"{id}\" aria-labelledby=\"{id}-titre\"><div class=\"sheet-in\">\
<div class=\"sheet-head\"><h2 id=\"{id}-titre\" tabindex=\"-1\" autofocus>{title}</h2><button type=\"button\" class=\"close\" data-close aria-label=\"{close}\"><svg class=\"ic\" viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M6 6l12 12M18 6L6 18\"/></svg></button></div>\
{content}</div></dialog>",
        close = language.text(i18n::AST_CLOSE),
    )
}

pub(crate) fn list(app: &App, account: &str, base: &str, language: Language) -> String {
    let all = grants(app, account);
    let (mut rows, mut windows) = (String::new(), String::new());
    for kind in KINDS {
        let mine: Vec<&Grant> = all.iter().filter(|grant| grant.kind == kind).collect();
        let (id, name) = (kind.id(), kind.name(language));
        let connected = !mine.is_empty();
        let badge = match mine.len() {
            0 => String::new(),
            1 => format!("<span class=\"badge on\">{}</span>", language.text(i18n::AST_CONNECTED)),
            count if kind == Kind::Other => format!(
                "<span class=\"badge on\">{}</span>",
                language.format(i18n::AST_CONNECTED_MANY, &[("count", &count.to_string())])
            ),
            count => format!(
                "<span class=\"badge on\">{}</span>",
                language.format(i18n::AST_CONNECTIONS, &[("count", &count.to_string())])
            ),
        };
        let detail = if !connected {
            kind.detail(language).to_string()
        } else if kind == Kind::Other {
            let mut names: Vec<&str> = mine.iter().map(|grant| grant.name.as_str()).collect();
            names.sort_unstable();
            names.dedup();
            escape(&names.join(", "))
        } else {
            last_use(mine.iter().filter_map(|grant| grant.used).max(), language)
        };
        let label = match (connected, kind) {
            (true, _) => language.text(i18n::AST_MANAGE),
            (false, Kind::Other) => language.text(i18n::AST_CONFIGURE),
            (false, _) => language.text(i18n::AST_CONNECT),
        };
        rows.push_str(&format!(
            "<li data-assistant=\"{id}\" data-count=\"{count}\"><span class=\"mark\">{logo}</span><div class=\"who-ai\"><span class=\"line\"><strong>{name}</strong>{badge}</span><span class=\"muted\">{detail}</span></div>\
<button type=\"button\" class=\"secondary small\" data-open=\"connecter-{id}\" aria-haspopup=\"dialog\" aria-label=\"{label} {name}\">{label}</button></li>",
            count = mine.len(),
            logo = kind.logo(),
        ));
        let about = format!("<p class=\"muted\">{}</p>", language.text(i18n::AST_ABOUT));
        let computer = if matches!(kind, Kind::ClaudeCode | Kind::Codex | Kind::VsCode) {
            format!("<p class=\"phone-only\">{}</p>", language.text(i18n::AST_ON_COMPUTER))
        } else {
            String::new()
        };
        let content = if connected {
            format!(
                "{}<details class=\"again\"><summary>{}</summary>{}</details>",
                access_list(&mine, language),
                language.text(if kind == Kind::Other { i18n::AST_ADD_OTHER } else { i18n::AST_ADD_ANOTHER }),
                guide(kind, base, language)
            )
        } else {
            format!("{about}{computer}{}", guide(kind, base, language))
        };
        let title = format!("{}{}", kind.logo(), if connected {
            name.to_string()
        } else if kind == Kind::Other {
            language.text(i18n::AST_CONNECT_APP).to_string()
        } else {
            language.format(i18n::AST_CONNECT_NAME, &[("name", name)])
        });
        windows.push_str(&window(&format!("connecter-{id}"), &title, &content, language));
    }
    format!("<ul class=\"assistants\" id=\"applications\">{rows}</ul>{windows}")
}

/// Opens and closes the windows, and reloads the page when an assistant got connected meanwhile.
pub(crate) const SCRIPT: &str = r#"<script>
(function () {
  var opened = null;
  function open(id) {
    var dialog = document.getElementById(id);
    if (!dialog) { return; }
    document.querySelectorAll("dialog[open]").forEach(function (other) { other.close(); });
    dialog.showModal(); opened = dialog;
  }
  document.querySelectorAll("[data-open]").forEach(function (button) {
    button.addEventListener("click", function () { open(button.getAttribute("data-open")); });
  });
  document.querySelectorAll("dialog.sheet").forEach(function (dialog) {
    dialog.querySelector("[data-close]").addEventListener("click", function () { dialog.close(); });
    dialog.addEventListener("mousedown", function (event) {
      // The scroll bar also belongs to the dialog: only a press outside the frame closes it.
      var box = dialog.getBoundingClientRect();
      if (event.clientX < box.left || event.clientX > box.right || event.clientY < box.top || event.clientY > box.bottom) { dialog.close(); }
    });
  });
  var busy = false;
  function check() {
    if (busy || document.hidden || !opened || !opened.open || opened.id.indexOf("connecter-") !== 0) { return; }
    var id = opened.id.slice(10), row = "[data-assistant=" + id + "]";
    busy = true;
    fetch("/connexions", { cache: "no-store" }).then(function (answer) { return answer.ok ? answer.text() : ""; }).then(function (text) {
      busy = false;
      var now = new DOMParser().parseFromString(text, "text/html").querySelector(row);
      if (now && +now.dataset.count > +document.querySelector(row).dataset.count) { location.reload(); }
    }, function () { busy = false; });
  }
  window.addEventListener("focus", check);
  document.addEventListener("visibilitychange", check);
})();
</script>"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn of(name: &str, redirects: &[&str]) -> Kind {
        Kind::of(name, &redirects.iter().map(|uri| uri.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn an_assistant_is_recognized_by_its_return_address_then_by_its_name() {
        assert_eq!(of("Claude", &["https://claude.ai/api/mcp/auth_callback"]), Kind::Claude);
        assert_eq!(of("ChatGPT", &["https://chatgpt.com/connector/oauth/x"]), Kind::ChatGpt);
        assert_eq!(of("Claude Code (arcula)", &["http://localhost:4000/callback"]), Kind::ClaudeCode);
        assert_eq!(of("Codex", &["http://127.0.0.1:4000/callback"]), Kind::Codex);
        assert_eq!(of("Mistral Vibe", &["https://chat.mistral.ai/connectors/oauth/callback"]), Kind::Mistral);
        assert_eq!(
            of("mistral-mcp-client", &["https://callback.mistral.ai/v1/integrations_auth/oauth2_callback"]),
            Kind::Mistral
        );
        assert_eq!(of("Mistral", &["https://x.callback.mistral.ai/cb"]), Kind::Other);
        assert_eq!(of("Mistral", &["https://callback.mistral.ai.example.test/cb"]), Kind::Other);
        assert_eq!(of("Vibe", &["http://127.0.0.1:47823/callback"]), Kind::Mistral);
        // Only the tested host is accepted: the bare domain and any other subdomain stay in Other.
        assert_eq!(of("Mistral", &["https://mistral.ai/cb"]), Kind::Other);
        assert_eq!(of("Mistral", &["https://x.mistral.ai/cb"]), Kind::Other);
        assert_eq!(of("Mistral", &["https://chat.mistral.ai/cb", "https://x.mistral.ai/cb"]), Kind::Other);
        assert_eq!(of("Mistral", &["https://mistral.ai.example.test/cb"]), Kind::Other);
        assert_eq!(of("Mistral", &["https://mistral.ai@example.test/cb"]), Kind::Other);
        assert_eq!(of("Mistral", &["https://example.test\\@x.mistral.ai/cb"]), Kind::Other);
        assert_eq!(of("Vibe Coding Tool", &["http://127.0.0.1:1/cb"]), Kind::Other);
        assert_eq!(of("Mistral", &["https://example.test/cb"]), Kind::Other);
        assert_eq!(of("Mistral", &["https://mistral.ai/cb", "https://example.test/cb"]), Kind::Other);
        assert_eq!(of("Gemini CLI MCP Client", &["http://localhost:47823/oauth/callback"]), Kind::Gemini);
        assert_eq!(of("Gemini", &["https://gemini.google.com/apps/oauth/callback"]), Kind::Gemini);
        assert_eq!(of("Gemini", &["https://gemini.google.com.example.test/cb"]), Kind::Other);
        assert_eq!(of("Gemini", &["https://gemini.google.com@example.test/cb"]), Kind::Other);
        assert_eq!(of("Gemini", &["https://gemini.google.com/cb", "https://example.test/cb"]), Kind::Other);
        assert_eq!(of("Gemini", &["http://127.0.0.1:1/cb"]), Kind::Other);
        // A remote application cannot borrow the command line name, including through the VS Code redirect.
        assert_eq!(of("Gemini CLI MCP Client", &["https://example.test/cb"]), Kind::Other);
        assert_eq!(of("Vibe", &["https://vscode.dev/redirect"]), Kind::Other);
        assert_eq!(of("Gemini CLI MCP Client", &["https://vscode.dev/redirect"]), Kind::Other);
        assert_eq!(of("Gemini CLI MCP Client", &["http://127.0.0.1:1/cb", "https://vscode.dev/redirect"]), Kind::Other);
        assert_eq!(of("Claude Code", &["https://vscode.dev/redirect"]), Kind::Other);
        assert_eq!(of("Codex", &["https://vscode.dev/redirect"]), Kind::Other);
        // Userinfo and look-alike hosts do not open the CLI name comparison either.
        assert_eq!(of("Codex", &["http://127.0.0.1:80@evil/cb"]), Kind::Other);
        assert_eq!(of("Codex", &["http://[::1]@evil/cb"]), Kind::Other);
        assert_eq!(of("Codex", &["http://127.0.0.1.evil/cb"]), Kind::Other);
        assert_eq!(of("Codex", &["http://127.0.0.1:80\\evil/cb"]), Kind::Other);
        assert_eq!(of("Codex", &["http://[::1]:80\\evil/cb"]), Kind::Other);
        assert_eq!(of("Codex", &["http://[::1]:8080/cb"]), Kind::Codex);
        assert_eq!(of("Visual Studio Code", &["https://vscode.dev/redirect"]), Kind::VsCode);
        assert_eq!(of("Visual Studio Code", &["http://127.0.0.1:33418", "https://vscode.dev/redirect"]), Kind::VsCode);
        // A borrowed name, a look-alike host or a mixed list is not Claude.
        assert_eq!(of("Claude", &["https://example.test/callback"]), Kind::Other);
        assert_eq!(of("Claude", &["https://claude.ai.example.test/callback"]), Kind::Other);
        assert_eq!(of("Claude", &["https://claude.ai@example.test/callback"]), Kind::Other);
        assert_eq!(of("Claude", &["https://claude.ai/cb", "https://example.test/cb"]), Kind::Other);
        assert_eq!(of("Claude", &[]), Kind::Other);
        assert_eq!(of("Claude Code", &["https://example.test/callback"]), Kind::Other);
        assert_eq!(of("Codex", &["http://localhost:1/cb", "https://example.test/cb"]), Kind::Other);
    }

    #[test]
    fn only_a_public_https_address_can_be_reached_by_claude_and_chatgpt() {
        for yes in [
            "https://memoire.example.org",
            "https://memoire.example.org:443",
            "https://MEMOIRE.EXAMPLE.ORG",
            "https://memoire.example.org.",
        ] {
            assert!(reachable_from_outside(yes), "{yes}");
        }
        for no in [
            "http://memoire.example.org",
            "https://memoire.example.org:8443",
            "https://localhost",
            "https://192.0.2.4",
            "https://127.1",
            "https://0x7f.0.0.1",
            "https://maison.local",
            "https://maison.local.",
            "https://example.org@127.0.0.1",
            "https://memoire.example.org\\@127.0.0.1",
            "https://memoire..example.org",
            "https://-memoire.example.org",
            "https://[::1]",
        ] {
            assert!(!reachable_from_outside(no), "{no}");
        }
    }
}
