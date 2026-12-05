use std::io::IsTerminal;
use std::path::PathBuf;

use serde_json::{json, Value};

pub fn config_path() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".config")
        });
    base.join("arcula").join("credentials.json")
}

pub fn load() -> Option<(String, String)> {
    let text = std::fs::read_to_string(config_path()).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    Some((
        value.get("url")?.as_str()?.to_string(),
        value.get("key")?.as_str()?.to_string(),
    ))
}

pub fn save(url: &str, key: &str) -> std::io::Result<()> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = json!({ "url": url.trim_end_matches('/'), "key": key });
    std::fs::write(&path, serde_json::to_vec_pretty(&body).unwrap_or_default())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn call(url: &str, key: &str, tool: &str, arguments: Value) -> Result<Value, String> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    });
    let response = ureq::post(&format!("{}/mcp", url.trim_end_matches('/')))
        .header("Authorization", &format!("Bearer {key}"))
        .header("Content-Type", "application/json")
        .send(body.to_string())
        .map_err(|error| format!("connexion à {url} impossible : {error}"))?;
    let value: Value = response
        .into_body()
        .read_json()
        .map_err(|error| format!("réponse illisible : {error}"))?;
    if let Some(error) = value.get("error") {
        return Err(error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("erreur")
            .to_string());
    }
    let result = value.get("result").cloned().unwrap_or(Value::Null);
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        let text = result
            .pointer("/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or("erreur");
        return Err(text.to_string());
    }
    Ok(result)
}

pub fn text_of(result: &Value) -> String {
    result
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub fn login(url: &str, key: Option<String>) -> Result<(), String> {
    let key = match key {
        Some(key) => key,
        None => {
            if std::io::stdin().is_terminal() {
                rpassword::prompt_password("Clé d'accès (ark_...) : ")
                    .map_err(|error| error.to_string())?
            } else {
                return Err("Aucune clé fournie. Utilisez --key ou un terminal.".to_string());
            }
        }
    };
    let result = call(url, key.trim(), "whoami", json!({}))?;
    let account = text_of(&result);
    save(url, key.trim()).map_err(|error| error.to_string())?;
    println!("Connecté à {url} en tant que {account}");
    Ok(())
}

/// Read a secret from the controlling terminal (`/dev/tty`). Secrets are never
/// accepted as command-line arguments and never echoed.
pub fn read_passphrase(prompt: &str) -> Result<String, String> {
    rpassword::prompt_password(prompt)
        .map_err(|error| format!("lecture sur le terminal impossible : {error}"))
}

/// Read the same secret twice; refuses an empty or differing entry.
pub fn read_new_passphrase() -> Result<String, String> {
    let first = read_passphrase("Phrase de passe de la base : ")?;
    if first.is_empty() {
        return Err("La phrase de passe est vide.".to_string());
    }
    let again = read_passphrase("Répétez la phrase de passe : ")?;
    if first != again {
        return Err("Les deux saisies diffèrent.".to_string());
    }
    Ok(first)
}

pub fn require() -> Result<(String, String), String> {
    load().ok_or_else(|| {
        "Aucune instance connectée. Lancez : arcula login <adresse> --key <clé>".to_string()
    })
}

pub fn print_json(value: &Value) {
    if let Ok(text) = serde_json::from_str::<Value>(
        value
            .pointer("/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or("null"),
    ) {
        println!("{}", serde_json::to_string_pretty(&text).unwrap_or_default());
    } else {
        println!("{}", text_of(value));
    }
}
