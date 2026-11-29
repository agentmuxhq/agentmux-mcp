//! Thread handles: an opaque token AgentMux gives a cloud bot with everything it sends about a thread,
//! so the bot's follow-up lands in that exact thread instead of being routed by guesswork.
//!
//! `wsh_<session id>_<tag>`, tag = HMAC-SHA256(key, "wsh1|<session>|<agent>|<agent salt>") truncated to
//! 128 bits (32 hex chars), verified with the library's constant-time truncated check.
//!
//! - **Bound to one bot.** Another bot's handle, or a handle with a swapped session id, fails.
//! - **Dies with the bot.** Each bot has a random salt (`handles.salt.<id>`) deleted by `remove_bot`, so
//!   a new bot added later under the same name can't use the old bot's handles.
//! - **Revocable.** The install key is a random value in the vault's local settings (`handles.key`,
//!   never in `SYNC_SETTINGS`). Clearing it revokes every handle; bots then ask which thread.
//! - **Not secret, not expiring.** The session id inside is visible to the bot but useless without the
//!   tag (bots can't pass raw session ids: the gateway strips them). Handles don't expire; they only
//!   name threads the bot was already told about.
//!
//! Key and salt are created with an atomic insert-if-absent, so concurrent first uses agree.
use crate::vault::Vault;
use anyhow::{anyhow, bail, Result};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

const KEY_SETTING: &str = "handles.key";
const PREFIX: &str = "wsh_";

fn random() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

fn key(vault: &Vault) -> Result<Vec<u8>> {
    // Missing: created atomically. Cleared (revocation): replaced only if it still holds the value we
    // saw (compare-and-set), so concurrent first uses always end up agreeing on one key.
    let k = vault.setting_or_insert(KEY_SETTING, &random())?;
    if k.len() >= 32 {
        return Ok(k.into_bytes());
    }
    vault.setting_replace_if(KEY_SETTING, &k, &random())?;
    Ok(vault.setting(KEY_SETTING)?.unwrap_or_default().into_bytes())
}

fn mac_for(vault: &Vault, session: &str, agent: &str) -> Result<Hmac<Sha256>> {
    let salt = vault.setting_or_insert(&format!("handles.salt.{agent}"), &random())?;
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(&key(vault)?).map_err(|e| anyhow!("thread handle key: {e}"))?;
    m.update(format!("wsh1|{session}|{agent}|{salt}").as_bytes());
    Ok(m)
}

/// The handle for `session`, bound to `agent`.
pub fn issue(vault: &Vault, session: &str, agent: &str) -> Result<String> {
    let tag: String = mac_for(vault, session, agent)?.finalize().into_bytes()[..16].iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!("{PREFIX}{session}_{tag}"))
}

fn unhex16(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

/// The session a handle names, if it was issued to `agent` by this install.
pub fn verify(vault: &Vault, handle: &str, agent: &str) -> Result<String> {
    let Some(body) = handle.trim().strip_prefix(PREFIX) else { bail!("invalid_thread_handle: not a thread handle") };
    let Some((session, tag)) = body.rsplit_once('_') else { bail!("invalid_thread_handle: malformed") };
    let Some(tag) = unhex16(tag).filter(|_| !session.is_empty()) else { bail!("invalid_thread_handle: malformed") };
    if vault.setting(&format!("handles.salt.{agent}"))?.is_none() {
        bail!("invalid_thread_handle: this handle was not issued to you");
    }
    mac_for(vault, session, agent)?
        .verify_truncated_left(&tag)
        .map_err(|_| anyhow!("invalid_thread_handle: this handle was not issued to you (or AgentMux's handle key changed)"))?;
    Ok(session.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault(name: &str) -> Vault {
        let dir = std::env::temp_dir().join(format!("agentmux-handles-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Vault::open_at(&dir.join("vault.db"), &dir.join("threads")).unwrap()
    }

    #[test]
    fn roundtrip_binding_and_revocation() {
        let v = vault("rt");
        let h = issue(&v, "sess-abc123", "grok:ops").unwrap();
        assert!(h.starts_with("wsh_sess-abc123_"));
        assert_eq!(verify(&v, &h, "grok:ops").unwrap(), "sess-abc123");
        assert!(verify(&v, &h, "grok:other").is_err(), "bound to the bot it was issued to");
        assert!(verify(&v, &h.replace("sess-abc123", "sess-zzz999"), "grok:ops").is_err(), "session id can't be swapped");
        for bad in ["sess-abc123", "wsh_nounderscore", "wsh_s_zz", "wsh__0123456789abcdef0123456789abcdef"] {
            assert!(verify(&v, bad, "grok:ops").is_err(), "{bad}");
        }
        assert!(!crate::vault::SYNC_SETTINGS.contains(&KEY_SETTING), "the key must never travel with a sync");
        v.set_setting(KEY_SETTING, "").unwrap();
        assert!(verify(&v, &h, "grok:ops").is_err(), "a new key revokes old handles");
    }

    #[test]
    fn a_removed_bot_name_reused_does_not_inherit_handles() {
        let v = vault("reuse");
        let id = v.add_bot("Ops").unwrap();
        let h = issue(&v, "sess-1", &id).unwrap();
        v.remove_bot(&id).unwrap();
        let id2 = v.add_bot("Ops").unwrap();
        assert_eq!(id, id2, "same name, same id");
        assert!(verify(&v, &h, &id2).is_err(), "the new bot can't use the old bot's handle");
    }

    #[test]
    fn concurrent_first_use_agrees_on_one_key() {
        let v = std::sync::Arc::new(vault("race"));
        let hs: Vec<String> = (0..8)
            .map(|_| {
                let v = v.clone();
                std::thread::spawn(move || issue(&v, "sess-9", "grok:ops").unwrap())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        for h in &hs {
            assert_eq!(verify(&v, h, "grok:ops").unwrap(), "sess-9");
        }
    }
}
