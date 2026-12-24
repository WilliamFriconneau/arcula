// SPDX-License-Identifier: AGPL-3.0-only
use std::path::PathBuf;

/// Data directory of the app for the current OS. No OS-specific path in the core.
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("ARCULA_DATA_DIR") {
        return PathBuf::from(dir);
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(program_data) = std::env::var("PROGRAMDATA") {
            return PathBuf::from(program_data).join("Arcula");
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join("Library/Application Support/Arcula");
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("arcula");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".local/share/arcula");
        }
    }

    PathBuf::from(".")
}

/// Base visée quand ni `--db` ni `ARCULA_DB` ne sont donnés.
///
/// Sous Linux, le script d’installation fait tourner Scribe comme service, avec
/// sa mémoire dans un dossier réservé. Une commande lancée à la main ne doit
/// pas créer à côté une seconde mémoire, vide : le propriétaire de ce dossier
/// vise celle du service ; un autre utilisateur sans mémoire personnelle reçoit
/// une explication quand la commande porte sur un compte (`needs_memory`).
pub fn default_database(needs_memory: bool) -> Result<PathBuf, String> {
    let own = data_dir().join("arcula.db");
    #[cfg(target_os = "linux")]
    if std::env::var_os("ARCULA_DATA_DIR").is_none() {
        let unit = std::fs::read_to_string("/etc/systemd/system/arcula.service");
        if let Some(service) = unit.ok().and_then(|unit| service_database(&unit)) {
            use std::os::unix::fs::MetadataExt;
            let owner = |path: &std::path::Path| std::fs::metadata(path).ok().map(|m| m.uid());
            let me = owner(std::path::Path::new("/proc/self"));
            if me.is_some() && me == service.parent().and_then(owner) {
                return Ok(service);
            }
            if needs_memory && !own.is_file() {
                return Err(format!(
                    "Scribe tourne comme service sur cet ordinateur : sa mémoire est dans {}. \
                     Lancez la commande avec « sudo -u arcula », ou branchez l’assistant \
                     par http://127.0.0.1:8791/mcp avec une clé.",
                    service.display()
                ));
            }
        }
    }
    let _ = needs_memory;
    Ok(own)
}

/// Base déclarée par le fichier de service (`Environment=ARCULA_DB=…`).
#[cfg(any(target_os = "linux", test))]
fn service_database(unit: &str) -> Option<PathBuf> {
    unit.lines()
        .find_map(|line| line.trim().strip_prefix("Environment=ARCULA_DB="))
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_service_unit_names_its_database() {
        let unit = "[Service]\nEnvironment=ARCULA_DB=/var/lib/arcula/arcula.db\n";
        assert_eq!(
            service_database(unit),
            Some(PathBuf::from("/var/lib/arcula/arcula.db"))
        );
        assert_eq!(service_database("[Service]\nType=simple\n"), None);
    }
}
