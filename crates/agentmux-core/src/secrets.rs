//! Secrets live in the OS keychain, never in the vault DB or the markdown export.
//!
//! `AGENTMUX_SECRET_<NAME>` overrides the keychain for headless/CI use and tests (read-only: AgentMux
//! can't change such a secret, see `externally_managed`). `AGENTMUX_SECRETS_FILE` replaces the
//! keychain with a JSON file (mode 0600) for headless machines and tests that need a writable store.

use anyhow::{anyhow, Result};
use std::sync::Mutex;

static FILE_LOCK: Mutex<()> = Mutex::new(());

fn file_store() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("MESHBOT_SECRETS_FILE").or_else(|| std::env::var_os("AGENTMUX_SECRETS_FILE")) {
        return Some(std::path::PathBuf::from(p));
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
            return Some(crate::config::home().join("secrets.json"));
        }
    }
    None
}

fn file_read(path: &std::path::Path) -> Result<serde_json::Map<String, serde_json::Value>> {
    match std::fs::read_to_string(path) {
        Ok(t) if !t.trim().is_empty() => Ok(serde_json::from_str(&t)?),
        Ok(_) => Ok(Default::default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(anyhow!("secrets file unreadable: {e}")),
    }
}

/// A lock on `<file>.lock`, held across processes (the CLI and the daemon) and released by the OS
/// if a process dies. Exclusive for updates, shared for reads.
fn file_lock(path: &std::path::Path, exclusive: bool) -> Result<std::fs::File> {
    let mut lp = path.as_os_str().to_owned();
    lp.push(".lock");
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(std::path::PathBuf::from(lp))?;
    if exclusive { f.lock()? } else { f.lock_shared()? }
    Ok(f)
}

fn file_update(path: &std::path::Path, f: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>)) -> Result<()> {
    let _g = FILE_LOCK.lock().unwrap();
    let _l = file_lock(path, true)?;
    let mut m = file_read(path)?;
    f(&mut m);
    crate::vault::atomic_write(path, &serde_json::to_string(&m)?)
}

/// One change at a time to a bot's credentials (its MCP token, its webhook key), across processes:
/// an OS file lock on `<AgentMux home>/run/token-<id>.lock`, held as long as the returned file is,
/// and released by the OS if the process dies. Waits up to 15 s.
pub fn bot_lock(agent: &str) -> Result<std::fs::File> {
    let dir = crate::config::home().join("run");
    std::fs::create_dir_all(&dir)?;
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(format!("token-{}.lock", agent.replace(':', "_"))))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(f),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(std::fs::TryLockError::WouldBlock) => anyhow::bail!("another change to @{agent}'s credentials is still in progress; run it again"),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

/// The environment variable that overrides this secret.
pub fn env_var_name(name: &str) -> String {
    env_name(name)
}

/// Set by the environment: AgentMux can read it but never change or delete it.
pub fn externally_managed(name: &str) -> bool {
    env_managed(name)
}

const SERVICE: &str = "dev.meshbot";
const LEGACY_SERVICE: &str = "dev.agentmux";

fn env_name(name: &str) -> String {
    format!("AGENTMUX_SECRET_{}", name.to_uppercase().replace(['-', '.', ':'], "_"))
}

fn mesh_env_name(name: &str) -> String {
    format!("MESHBOT_SECRET_{}", name.to_uppercase().replace(['-', '.', ':'], "_"))
}

pub fn get(name: &str) -> Result<Option<String>> {
    for k in [mesh_env_name(name), env_name(name)] {
        if let Ok(v) = std::env::var(&k) {
            if !v.is_empty() {
                return Ok(Some(v));
            }
        }
    }
    if let Some(path) = file_store() {
        let _g = FILE_LOCK.lock().unwrap();
        let _l = file_lock(&path, false)?;
        return Ok(file_read(&path)?.get(name).and_then(|v| v.as_str()).map(String::from));
    }
    let entry = keyring::Entry::new(SERVICE, name).map_err(|e| anyhow!("keychain unavailable: {e}"))?;
    match entry.get_password() {
        Ok(p) => Ok(Some(p)),
        Err(keyring::Error::NoEntry) => {
            if let Ok(legacy) = keyring::Entry::new(LEGACY_SERVICE, name) {
                if let Ok(p) = legacy.get_password() {
                    return Ok(Some(p));
                }
            }
            Ok(None)
        }
        Err(e) => Err(anyhow!("keychain read failed: {e}")),
    }
}

/// When a secret comes from the environment (CI, tests), the keychain is left alone entirely.
fn env_managed(name: &str) -> bool {
    std::env::var_os(mesh_env_name(name)).is_some() || std::env::var_os(env_name(name)).is_some()
}

pub fn set(name: &str, value: &str) -> Result<()> {
    if env_managed(name) {
        return Ok(());
    }
    if let Some(path) = file_store() {
        return file_update(&path, |m| {
            m.insert(name.to_string(), serde_json::json!(value));
        });
    }
    let entry = keyring::Entry::new(SERVICE, name).map_err(|e| anyhow!("keychain unavailable: {e}"))?;
    entry.set_password(value).map_err(|e| anyhow!("keychain write failed: {e}"))
}

pub fn delete(name: &str) -> Result<()> {
    if env_managed(name) {
        return Ok(());
    }
    if let Some(path) = file_store() {
        return file_update(&path, |m| {
            m.remove(name);
        });
    }
    let entry = keyring::Entry::new(SERVICE, name).map_err(|e| anyhow!("keychain unavailable: {e}"))?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(anyhow!("keychain delete failed: {e}")),
    }
}
