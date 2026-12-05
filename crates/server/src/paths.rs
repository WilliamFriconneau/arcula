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
