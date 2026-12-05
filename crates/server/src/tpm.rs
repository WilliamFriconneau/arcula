// SPDX-License-Identifier: AGPL-3.0-only
//! Automatic unlock of the encrypted database with a TPM 2.0 chip.
//!
//! The SQLCipher passphrase is the real database key. This module never changes
//! that: it only seals a copy of the passphrase with the TPM so the service can
//! unseal it at boot. The same passphrase (or recovery key) still opens the
//! database when the TPM is gone, wiped or moved to another motherboard.
//!
//! Every OS interaction lives behind the [`Tpm`] trait. The production
//! implementation is [`SystemTpm`]; tests use [`FakeTpm`] and never touch the
//! real chip.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::Serialize;

/// Credential name shared by the sealed file, the systemd drop-in and the
/// server at boot (`$CREDENTIALS_DIRECTORY/arcula-db-key`).
pub const CREDENTIAL_NAME: &str = "arcula-db-key";

/// File name of the systemd drop-in written by `arcula tpm enroll`.
const DROPIN_NAME: &str = "10-tpm.conf";

#[derive(Debug, thiserror::Error)]
pub enum TpmError {
    #[error("TPM indisponible : {0}")]
    Unavailable(String),
    #[error("scellement TPM impossible : {0}")]
    Seal(String),
    #[error("descellement TPM impossible : {0}")]
    Unseal(String),
    #[error("argument invalide : {0}")]
    Invalid(String),
    #[error("entrée/sortie : {0}")]
    Io(#[from] std::io::Error),
}

/// A TPM that can seal and unseal a short secret.
pub trait Tpm {
    /// True when a usable TPM 2.0 is present on this machine.
    fn available(&self) -> bool;
    /// French reason shown in the interface when [`Tpm::available`] is false.
    fn unavailable_reason(&self) -> String;
    /// Seal `secret` under the TPM and return the sealed blob.
    fn seal(&self, name: &str, secret: &[u8]) -> Result<Vec<u8>, TpmError>;
    /// Unseal a blob produced by [`Tpm::seal`].
    fn unseal(&self, name: &str, blob: &[u8]) -> Result<Vec<u8>, TpmError>;
}

/// Files owned by the TPM option. Kept in a struct so tests can point them at
/// a temporary directory and never write to `/etc` or the real data directory.
#[derive(Clone, Debug)]
pub struct TpmPaths {
    /// Directory holding the sealed credential, the state file and the audit log.
    pub dir: PathBuf,
    /// Directory of the systemd unit drop-ins.
    pub unit_dir: PathBuf,
}

impl TpmPaths {
    /// Paths derived from the data directory, overridable through environment
    /// variables (`ARCULA_TPM_DIR`, `ARCULA_SYSTEMD_UNIT_DIR`).
    pub fn from_env(data_dir: &Path) -> Self {
        let dir = std::env::var_os("ARCULA_TPM_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join("tpm"));
        let unit_dir = std::env::var_os("ARCULA_SYSTEMD_UNIT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/etc/systemd/system/arcula.service.d"));
        TpmPaths { dir, unit_dir }
    }

    /// Explicit paths, for tests.
    pub fn new(dir: impl Into<PathBuf>, unit_dir: impl Into<PathBuf>) -> Self {
        TpmPaths {
            dir: dir.into(),
            unit_dir: unit_dir.into(),
        }
    }

    pub fn credential(&self) -> PathBuf {
        self.dir.join(format!("{CREDENTIAL_NAME}.cred"))
    }

    pub fn state(&self) -> PathBuf {
        self.dir.join("state.json")
    }

    pub fn audit(&self) -> PathBuf {
        self.dir.join("audit.log")
    }

    pub fn dropin(&self) -> PathBuf {
        self.unit_dir.join(DROPIN_NAME)
    }
}

/// Observed state of the option. Serialized as `arcula tpm status --json`.
#[derive(Clone, Debug, Serialize)]
pub struct Status {
    /// A usable TPM 2.0 was found.
    pub available: bool,
    /// Why the option is unavailable, when it is.
    pub reason: Option<String>,
    /// A sealed credential exists and is loaded for the next boot.
    pub enrolled: bool,
    /// Catalogued by the service, mostly for support.
    pub credential_path: String,
    pub enrolled_at: Option<i64>,
    /// Last unseal error, kept until a successful unseal or a re-enrollment.
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
struct StoredState {
    #[serde(default)]
    enrolled_at: Option<i64>,
    #[serde(default)]
    last_error: Option<String>,
}

/// Read the current state without touching the TPM.
pub fn status(tpm: &dyn Tpm, paths: &TpmPaths) -> Status {
    let available = tpm.available();
    let stored = read_state(paths);
    let enrolled = paths.credential().exists();
    Status {
        available,
        reason: if available {
            None
        } else {
            Some(tpm.unavailable_reason())
        },
        enrolled,
        credential_path: paths.credential().display().to_string(),
        enrolled_at: stored.enrolled_at,
        last_error: stored.last_error,
    }
}

/// Seal `passphrase` with the TPM and install the credential and the unit
/// drop-in. The caller is responsible for checking the passphrase first.
pub fn enroll(tpm: &dyn Tpm, paths: &TpmPaths, passphrase: &str) -> Result<(), TpmError> {
    if passphrase.is_empty() {
        return Err(TpmError::Invalid("phrase de passe vide".into()));
    }
    if !tpm.available() {
        return Err(TpmError::Unavailable(tpm.unavailable_reason()));
    }

    std::fs::create_dir_all(&paths.dir)?;
    let blob = tpm.seal(CREDENTIAL_NAME, passphrase.as_bytes())?;
    write_private(&paths.credential(), &blob)?;

    let now = arcula_core::now();
    let state = StoredState {
        enrolled_at: Some(now),
        last_error: None,
    };
    write_state(paths, &state)?;

    // A missing drop-in means no automatic unlock: fail and roll back rather
    // than leave the user believing the option is on.
    if let Err(error) = write_dropin(paths) {
        let _ = std::fs::remove_file(paths.credential());
        let _ = write_state(paths, &StoredState::default());
        return Err(error);
    }

    record(paths, "enroll");
    Ok(())
}

/// Revoke the enrollment. The database stays encrypted and readable with the
/// passphrase; only the boot-time unlock is removed.
pub fn disable(paths: &TpmPaths) -> Result<(), TpmError> {
    let was_enrolled = paths.credential().exists();
    match std::fs::remove_file(paths.credential()) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(TpmError::Io(error)),
    }
    let _ = std::fs::remove_file(paths.dropin());
    write_state(paths, &StoredState::default())?;
    record(
        paths,
        if was_enrolled {
            "disable"
        } else {
            "disable (already off)"
        },
    );
    Ok(())
}

/// Revoke then enroll again, used after a motherboard change.
pub fn reenroll(tpm: &dyn Tpm, paths: &TpmPaths, passphrase: &str) -> Result<(), TpmError> {
    disable(paths)?;
    enroll(tpm, paths, passphrase)?;
    record(paths, "reenroll");
    Ok(())
}

/// Unseal the stored passphrase. On failure the error is kept in the state file
/// so `arcula tpm status` can report the last unseal error.
pub fn unseal(tpm: &dyn Tpm, paths: &TpmPaths) -> Result<Vec<u8>, TpmError> {
    let blob = std::fs::read(paths.credential()).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            TpmError::Unseal("aucun enrôlement TPM".into())
        } else {
            TpmError::Io(error)
        }
    })?;
    match tpm.unseal(CREDENTIAL_NAME, &blob) {
        Ok(secret) => {
            let mut state = read_state(paths);
            if state.last_error.is_some() {
                state.last_error = None;
                let _ = write_state(paths, &state);
            }
            Ok(secret)
        }
        Err(error) => {
            let mut state = read_state(paths);
            state.last_error = Some(error.to_string());
            let _ = write_state(paths, &state);
            record(paths, &format!("unseal failed: {error}"));
            Err(error)
        }
    }
}

/// Unseal the passphrase as a UTF-8 string, for the server at boot.
pub fn unseal_passphrase(tpm: &dyn Tpm, paths: &TpmPaths) -> Result<String, TpmError> {
    let secret = unseal(tpm, paths)?;
    String::from_utf8(secret)
        .map_err(|_| TpmError::Unseal("credential TPM illisible (UTF-8)".into()))
}

/// The systemd drop-in text, exposed for documentation and tests.
pub fn dropin_content(credential: &Path) -> String {
    format!(
        "# Managed by `arcula tpm enroll`. Remove with `arcula tpm disable`.\n\
[Service]\n\
LoadCredentialEncrypted={CREDENTIAL_NAME}:{}\n",
        credential.display()
    )
}

fn write_dropin(paths: &TpmPaths) -> Result<(), TpmError> {
    std::fs::create_dir_all(&paths.unit_dir)?;
    write_public(
        &paths.dropin(),
        dropin_content(&paths.credential()).as_bytes(),
    )
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), TpmError> {
    write_with_mode(path, bytes, 0o600)
}

fn write_public(path: &Path, bytes: &[u8]) -> Result<(), TpmError> {
    write_with_mode(path, bytes, 0o644)
}

fn write_with_mode(path: &Path, bytes: &[u8], mode: u32) -> Result<(), TpmError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    {
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(mode))?;
    }
    std::fs::rename(&temporary, path)?;
    Ok(())
}

fn read_state(paths: &TpmPaths) -> StoredState {
    std::fs::read_to_string(paths.state())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_state(paths: &TpmPaths, state: &StoredState) -> Result<(), TpmError> {
    let text =
        serde_json::to_vec_pretty(state).map_err(|error| TpmError::Invalid(error.to_string()))?;
    write_private(&paths.state(), &text)
}

/// Append a line to the local audit log. Best effort: never fails an action.
fn record(paths: &TpmPaths, event: &str) {
    let line = format!("{}\t{}\n", arcula_core::now(), event.replace('\n', " "));
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.audit())
    {
        let _ = file.write_all(line.as_bytes());
    }
    tracing::info!(event, "tpm");
}

/// Production implementation backed by `systemd-creds`.
///
/// The secret travels through pipes only: `systemd-creds encrypt - -` reads
/// stdin and writes stdout, so the passphrase is never written in clear on
/// disk and never appears on a command line.
pub struct SystemTpm;

impl Tpm for SystemTpm {
    fn available(&self) -> bool {
        tpm_availability().0
    }

    fn unavailable_reason(&self) -> String {
        tpm_availability().1
    }

    fn seal(&self, name: &str, secret: &[u8]) -> Result<Vec<u8>, TpmError> {
        run_creds(
            &[
                "encrypt",
                "--with-key=tpm2",
                &format!("--name={name}"),
                "-",
                "-",
            ],
            Some(secret),
        )
        .map_err(|error| TpmError::Seal(error))
    }

    fn unseal(&self, name: &str, blob: &[u8]) -> Result<Vec<u8>, TpmError> {
        run_creds(
            &["decrypt", &format!("--name={name}"), "-", "-"],
            Some(blob),
        )
        .map_err(|error| TpmError::Unseal(error))
    }
}

fn run_creds(args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let mut child = Command::new("systemd-creds")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("systemd-creds introuvable : {error}"))?;
    if let Some(bytes) = input {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "entrée systemd-creds indisponible".to_string())?;
        stdin
            .write_all(bytes)
            .map_err(|error| format!("envoi à systemd-creds impossible : {error}"))?;
        // Drop closes the pipe so systemd-creds can finish.
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("systemd-creds interrompu : {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(stderr.trim().to_string());
    }
    Ok(output.stdout)
}

#[cfg(target_os = "linux")]
fn tpm_availability() -> (bool, String) {
    match Command::new("systemd-creds").arg("--version").output() {
        Ok(output) if output.status.success() => {}
        _ => {
            return (
                false,
                "systemd-creds est absent : systemd 250 ou plus récent est nécessaire.".into(),
            )
        }
    }
    match Command::new("systemd-analyze").arg("has-tpm2").output() {
        Ok(output) if output.status.success() => (true, String::new()),
        Ok(_) => (
            false,
            "Aucune puce TPM 2.0 utilisable n'a été détectée sur cette machine.".into(),
        ),
        Err(_) => (
            false,
            "systemd-analyze est absent : impossible de détecter le TPM.".into(),
        ),
    }
}

#[cfg(not(target_os = "linux"))]
fn tpm_availability() -> (bool, String) {
    (
        false,
        "Le déverrouillage automatique par TPM n'est disponible que sous Linux.".into(),
    )
}

/// In-memory TPM for tests and offline previews. It never touches a real chip.
#[derive(Default)]
pub struct FakeTpm {
    pub available: bool,
    pub fail_unseal: bool,
    pub reason: String,
    sealed: Mutex<HashMap<Vec<u8>, Vec<u8>>>,
    next: AtomicU64,
}

impl FakeTpm {
    /// A working fake TPM.
    pub fn present() -> Self {
        FakeTpm {
            available: true,
            fail_unseal: false,
            reason: String::new(),
            sealed: Mutex::new(HashMap::new()),
            next: AtomicU64::new(0),
        }
    }

    /// A machine without a usable TPM.
    pub fn absent(reason: &str) -> Self {
        FakeTpm {
            available: false,
            fail_unseal: false,
            reason: reason.to_string(),
            sealed: Mutex::new(HashMap::new()),
            next: AtomicU64::new(0),
        }
    }

    /// Simulate a TPM that refuses to unseal (wiped chip, new motherboard).
    pub fn break_unseal(&mut self) {
        self.fail_unseal = true;
    }
}

impl Tpm for FakeTpm {
    fn available(&self) -> bool {
        self.available
    }

    fn unavailable_reason(&self) -> String {
        self.reason.clone()
    }

    fn seal(&self, _name: &str, secret: &[u8]) -> Result<Vec<u8>, TpmError> {
        if !self.available {
            return Err(TpmError::Unavailable(self.reason.clone()));
        }
        // The blob never contains the secret in clear, like a real sealed file.
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let blob = format!("fake-tpm:{id}").into_bytes();
        self.sealed
            .lock()
            .map_err(|_| TpmError::Seal("verrou empoisonné".into()))?
            .insert(blob.clone(), secret.to_vec());
        Ok(blob)
    }

    fn unseal(&self, _name: &str, blob: &[u8]) -> Result<Vec<u8>, TpmError> {
        if self.fail_unseal {
            return Err(TpmError::Unseal(
                "le TPM a refusé de desceller la clé".into(),
            ));
        }
        self.sealed
            .lock()
            .map_err(|_| TpmError::Unseal("verrou empoisonné".into()))?
            .get(blob)
            .cloned()
            .ok_or_else(|| TpmError::Unseal("credential TPM inconnu".into()))
    }
}
