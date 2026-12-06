//! The public-facing side of AgentMux, for agents that run in someone's cloud (Grok routines).
//!
//! * a token-guarded streamable-HTTP MCP endpoint on 127.0.0.1 (`POST /mcp`), and
//! * an optional tunnel (cloudflared by default, or ngrok) that publishes that endpoint over HTTPS.
//!
//! Nothing here is reachable from outside until the user starts a tunnel, and even then the token
//! only unlocks a small tool set (`REMOTE_TOOLS`): enough to answer a question, never to wake other
//! agents or read the workspace.

use crate::core::{CallerCtx, Core};
use crate::{config, mcp, secrets, wakers};
use anyhow::{anyhow, bail, Result};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::sync::{oneshot, Notify};

/// The original bot (`grok`) keeps the pre-multi-bot secret name.
fn bind_key(agent: &str) -> String {
    format!("bot.{agent}.token_bind")
}

/// "<registration start>|<first 16 bytes of SHA-256(token), hex>": which registration a token
/// belongs to, without storing the token.
fn token_bind(since: &str, token: &str) -> String {
    use sha2::{Digest, Sha256};
    let h: String = Sha256::digest(token.as_bytes())[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{since}|{h}")
}

fn token_secret(agent: &str) -> String {
    match agent.strip_prefix("grok:") {
        Some(slug) => format!("grok-mcp-token:{slug}"),
        None => "grok-mcp-token".into(),
    }
}
/// Tools a remote (tunnelled) caller may use.
pub const REMOTE_TOOLS: &[&str] = &[
    "mux_whoami",
    "mux_contacts",
    "mux_register",
    "mux_inbox",
    "mux_reply",
    "mux_updates",
    "mux_sessions",
    "mux_search",
    "mux_brief",
    "mux_send_note",
    "mux_system_status",
    "mux_activity",
    "mux_memory_status",
    "mux_remember",
    "mux_memories",
    "mux_forget",
    "mux_engines_status",
    "mux_models",
    "mux_ui_guide",
    "mux_settings_get",
    "mux_rename_room",
    "mux_rename_session",
    "mux_list_plans",
    "mux_get_plan",
    "mux_create_plan",
];
/// Added for a bot that has been switched on to start conversations.
pub const ASK_TOOLS: &[&str] = &["mux_ask_peer", "mux_get_reply", "mux_approve", "mux_dispatch_job"];
/// Per bot: at most this many new questions to other agents per hour.
pub const MAX_ASKS_PER_HOUR: usize = 30;
const CF_TOKEN_SECRET: &str = "cloudflare-tunnel-token";
const OWNER_TOKEN_SECRET: &str = "web-owner-token";
const OWNER_COOKIE_NAME: &str = "meshbot_owner";
/// The last permanent tunnel config that worked (JSON), and the host the user chose to give up.
const LAST_GOOD: &str = "tunnel.last_good";
const LOST_DISMISSED: &str = "tunnel.last_good_dismissed";
const NGROK_TOKEN_SECRET: &str = "ngrok-authtoken";
pub const PROVIDERS: &[&str] = &["cloudflared", "ngrok"];
const DEFAULT_PORT: u16 = 4317;
const START_TIMEOUT: Duration = Duration::from_secs(45);

fn metrics_port(port: u16) -> u16 {
    port.wrapping_add(20000)
}

/// The config file every AgentMux-started cloudflared tunnel runs with, so the user's own
/// ~/.cloudflared/config.yml (another tunnel's credentials, ingress rules) never applies.
/// cloudflared rejects an empty file, so it holds one harmless setting.
fn cloudflared_own_config() -> Result<std::path::PathBuf> {
    let p = crate::config::home().join("cloudflared.yml");
    let body = "# Written by AgentMux; it keeps ~/.cloudflared/config.yml out of AgentMux's tunnel.\nno-autoupdate: true\n";
    if std::fs::read_to_string(&p).ok().as_deref() != Some(body) {
        std::fs::create_dir_all(p.parent().unwrap_or(std::path::Path::new(".")))?;
        std::fs::write(&p, body)?;
    }
    Ok(p)
}

/// First pid whose command line matches `pattern` (pgrep -f).
fn find_pid(pattern: &str) -> Option<u32> {
    let out = std::process::Command::new("pgrep").args(["-f", pattern]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().find_map(|l| l.trim().parse().ok())
}

fn alive(pid: u32) -> bool {
    std::process::Command::new("kill").args(["-0", &pid.to_string()]).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success())
}

pub fn port() -> u16 {
    std::env::var("AGENTMUX_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Stopped,
    Starting,
    Running,
    Failed,
    /// The provider refused our credentials (Cloudflare "Unauthorized: Invalid tunnel secret", an
    /// expired login certificate, an invalid ngrok authtoken): waiting won't help, `reauth` will.
    NeedsReauth,
}

impl Phase {
    fn as_str(self) -> &'static str {
        match self {
            Phase::Stopped => "stopped",
            Phase::Starting => "starting",
            Phase::Running => "running",
            Phase::Failed => "error",
            Phase::NeedsReauth => "needs_reauth",
        }
    }
}

struct TunnelState {
    phase: Phase,
    url: Option<String>,
    error: Option<String>,
    last_log: Option<String>,
    kill: Option<Arc<Notify>>,
    done: Option<oneshot::Receiver<()>>,
    /// Bumped on every start/stop so a stale supervisor can't overwrite newer state.
    epoch: u64,
    /// Set when the provider refused our credentials while starting: the message to show.
    reauth: Option<String>,
}

struct Limiter {
    window: Instant,
    total: u32,
    bad: u32,
}

pub struct Gateway {
    core: Arc<Core>,
    /// Cached bot tokens: agent → (binding, token). Used only while the vault's binding for the bot
    /// is unchanged, so a removal, re-add or rotation by any process invalidates it.
    tokens: Mutex<HashMap<String, (String, String)>>,
    tunnel: Mutex<TunnelState>,
    http: Mutex<Option<String>>,
    /// The task serving HTTP, so the port can be handed back to another AgentMux process.
    http_task: Mutex<Option<tokio::task::AbortHandle>>,
    limiter: Mutex<Limiter>,
    asks: Mutex<HashMap<String, Vec<Instant>>>,
    paused: std::sync::atomic::AtomicBool,
}

impl Gateway {
    pub fn new(core: Arc<Core>) -> Arc<Self> {
        let g = Arc::new(Self {
            core,
            tokens: Mutex::new(HashMap::new()),
            tunnel: Mutex::new(TunnelState { phase: Phase::Stopped, url: None, error: None, last_log: None, kill: None, done: None, epoch: 0, reauth: None }),
            http: Mutex::new(None),
            http_task: Mutex::new(None),
            limiter: Mutex::new(Limiter { window: Instant::now(), total: 0, bad: 0 }),
            asks: Mutex::new(HashMap::new()),
            paused: std::sync::atomic::AtomicBool::new(false),
        });
        g.remember_good();
        g
    }

    // ───────── token ─────────

    /// The bearer token one Grok bot presents. Created on first use and kept in the OS keychain.
    /// A stored token is only valid for the registration it was bound to (`token_bind`); one left
    /// over from a removed bot of the same name is replaced, never reused.
    pub fn token(&self, agent: &str) -> Result<String> {
        if !crate::providers::remote_access(agent) {
            bail!("'{agent}' does not accept remote connections");
        }
        if let Some(t) = self.valid_token(agent)? {
            return Ok(t);
        }
        if secrets::externally_managed(&token_secret(agent)) {
            bail!(
                "@{agent}'s token comes from the environment ({}) and isn't bound to this registration of the bot. If that value is meant for it, bind it with `agentmux bot token {agent} --adopt`",
                secrets::env_var_name(&token_secret(agent))
            );
        }
        // Under the lock, look again: another process may have just issued one (two first lookups
        // must not each make their own), and a token bound to this registration that this process
        // can't read (it lives in another process's Keychain or environment) must never be
        // silently replaced: only `--rotate` does that.
        let lock = self.token_lock(agent)?;
        if let Some(t) = self.valid_token(agent)? {
            return Ok(t);
        }
        let v = &self.core.vault;
        let since = v.agent_since(agent)?;
        if v.setting(&bind_key(agent))?.is_some_and(|b| b.starts_with(&format!("{since}|"))) {
            bail!("@{agent} has a token, but not one this process can read (it's in another process's Keychain or environment). Use that one, or replace it everywhere with `agentmux bot token {agent} --rotate`");
        }
        self.issue_token_locked(agent, lock)
    }

    /// Replace a bot's token; anything holding the old one is locked out immediately, in every
    /// AgentMux process. Fails (and changes nothing) if the token can't actually be replaced: one
    /// set in the environment, or another change to the same bot's token still in progress.
    pub fn rotate_token(&self, agent: &str) -> Result<String> {
        if !crate::providers::remote_access(agent) {
            bail!("'{agent}' does not accept remote connections");
        }
        if secrets::externally_managed(&token_secret(agent)) {
            bail!("@{agent}'s token comes from the environment ({}); rotate it there, then `agentmux bot token {agent} --adopt`", secrets::env_var_name(&token_secret(agent)));
        }
        let lock = self.token_lock(agent)?;
        self.issue_token_locked(agent, lock)
    }

    /// Bind the token currently stored for `agent` (the Keychain, the secrets file, or its environment
    /// variable) to its current registration. The only way a binding changes besides issuing a new
    /// token: an explicit, registration-scoped operation (`agentmux bot token <id> --adopt`). Logins
    /// never rebind, so a process holding an old environment can't undo it.
    pub fn adopt_token(&self, agent: &str) -> Result<()> {
        if !crate::providers::remote_access(agent) {
            bail!("'{agent}' does not accept remote connections");
        }
        let _lock = self.token_lock(agent)?;
        let v = &self.core.vault;
        let t = secrets::get(&token_secret(agent))?.ok_or_else(|| anyhow!("no token is stored or set for @{agent}"))?;
        v.set_setting(&bind_key(agent), &token_bind(&v.agent_since(agent)?, &t))?;
        v.del_setting(&format!("bot.{agent}.legacy_token"))?;
        self.tokens.lock().unwrap().remove(agent);
        Ok(())
    }

    /// One change to a bot's credentials at a time across processes (`secrets::bot_lock`).
    fn token_lock(&self, agent: &str) -> Result<std::fs::File> {
        secrets::bot_lock(agent)
    }

    /// A new token, under the token lock (held by the caller): the binding is published by
    /// compare-and-set, then the secret is written and read back. On failure the previous binding is
    /// restored exactly (a missing one stays missing), so the old token keeps working and a retry
    /// starts clean.
    fn issue_token_locked(&self, agent: &str, _lock: std::fs::File) -> Result<String> {
        let v = &self.core.vault;
        let key = bind_key(agent);
        let old = v.setting(&key)?;
        let t = new_token();
        let bind = token_bind(&v.agent_since(agent)?, &t);
        let published = match &old {
            None => v.setting_or_insert(&key, &bind)? == bind,
            Some(o) => v.setting_replace_if(&key, o, &bind)?,
        };
        if !published {
            bail!("another change to @{agent}'s token happened at the same time; run it again");
        }
        let written = secrets::set(&token_secret(agent), &t).and_then(|_| secrets::get(&token_secret(agent)));
        match written {
            Ok(Some(back)) if back == t => {}
            other => {
                let _ = match &old {
                    None => v.setting_delete_if(&key, &bind),
                    Some(o) => v.setting_replace_if(&key, &bind, o),
                };
                bail!("could not store @{agent}'s new token: {}", match other { Err(e) => e.to_string(), _ => "the stored value didn't change".into() });
            }
        }
        v.del_setting(&format!("bot.{agent}.legacy_token"))?;
        self.tokens.lock().unwrap().insert(agent.to_string(), (bind, t.clone()));
        Ok(t)
    }

    /// The bot's stored token, if it is valid: its fingerprint matches the vault's binding for the
    /// current registration (`bot.<id>.token_bind` = registration start + token fingerprint).
    /// Authentication only compares; it never changes a binding. The one exception is adoption of an
    /// unbound token by a bot that existed before bindings (`bot.<id>.legacy_token`, cleared on
    /// removal) or the fixed `grok` bot (which can't be removed), once.
    fn valid_token(&self, agent: &str) -> Result<Option<String>> {
        let v = &self.core.vault;
        let key = bind_key(agent);
        let since = v.agent_since(agent)?;
        let current = v.setting(&key)?;
        // A registration removed on this vault never authenticates again (even if a stale sync
        // brought its start back), cached or not.
        if v.is_revoked(agent, &since)? {
            self.tokens.lock().unwrap().remove(agent);
            return Ok(None);
        }
        if let (Some((b, t)), Some(c)) = (self.tokens.lock().unwrap().get(agent), current.as_ref()) {
            if b == c && b.starts_with(&format!("{since}|")) {
                return Ok(Some(t.clone()));
            }
        }
        let Some(t) = secrets::get(&token_secret(agent))? else { return Ok(None) };
        let mine = token_bind(&since, &t);
        let ok = match &current {
            Some(c) => *c == mine,
            None => {
                let legacy = agent == "grok" || v.setting(&format!("bot.{agent}.legacy_token"))?.as_deref() == Some("1");
                let adopted = legacy && v.setting_or_insert(&key, &mine)? == mine;
                if adopted {
                    v.del_setting(&format!("bot.{agent}.legacy_token"))?;
                }
                adopted
            }
        };
        if !ok {
            return Ok(None);
        }
        self.tokens.lock().unwrap().insert(agent.to_string(), (mine, t.clone()));
        Ok(Some(t))
    }

    /// Forget every cached token; the stored ones are read (and checked) again on the next request.
    pub fn reload_tokens(&self) {
        self.tokens.lock().unwrap().clear();
    }

    /// Drop a removed bot's stored token. `removed_since` is the registration that was removed
    /// (`Vault::remove_bot`'s result): if a bot has been added under the same id since, its token is
    /// left alone, so a delayed cleanup never deletes the replacement's. The binding stays in the
    /// vault either way, so a copy that can't be deleted is still never valid for a later bot.
    pub fn forget(&self, agent: &str, removed_since: &str) -> Result<()> {
        self.tokens.lock().unwrap().remove(agent);
        let _lock = self.token_lock(agent)?;
        let v = &self.core.vault;
        if v.setting(&format!("bot.{agent}.since"))?.is_some_and(|s| s != removed_since) {
            return Ok(()); // re-added since: not ours to delete
        }
        secrets::delete(&token_secret(agent))
    }

    /// Which bot owns this bearer token? Existing, currently valid tokens only; nothing is created.
    fn identify(&self, presented: &str) -> Option<String> {
        if let Some(a) = self.identify_once(presented) {
            return Some(a);
        }
        self.tokens.lock().unwrap().clear();
        self.identify_once(presented)
    }

    fn identify_once(&self, presented: &str) -> Option<String> {
        let bots: Vec<String> = self
            .core
            .vault
            .providers()
            .ok()?
            .into_iter()
            .filter(|p| p["family"] == "grok")
            .filter_map(|p| p["id"].as_str().map(String::from))
            .collect();
        let mut found = None;
        for agent in bots {
            let token = self.valid_token(&agent).ok().flatten();
            // Compare against every bot so timing doesn't reveal which one matched.
            if let Some(t) = token {
                if ct_eq(presented.as_bytes(), t.as_bytes()) && found.is_none() {
                    found = Some(agent);
                }
            }
        }
        found
    }

    /// While paused (AgentMux turned off) the HTTP endpoint answers 503 and the tunnel is down.
    pub fn set_paused(&self, on: bool) {
        self.paused.store(on, std::sync::atomic::Ordering::SeqCst);
        self.emit();
    }

    /// Whether the HTTP endpoint is listening (it may wait for another AgentMux process to free the port).
    pub fn http_bound(&self) -> bool {
        self.http.lock().unwrap().is_some()
    }

    pub fn paused(&self) -> bool {
        self.paused.load(std::sync::atomic::Ordering::SeqCst)
    }

    // ───────── settings ─────────

    pub fn provider(&self) -> String {
        self.core
            .vault
            .setting("tunnel.provider")
            .ok()
            .flatten()
            .filter(|p| PROVIDERS.contains(&p.as_str()))
            .unwrap_or_else(|| "cloudflared".into())
    }

    fn ngrok_domain(&self) -> Option<String> {
        self.setting("tunnel.ngrok_domain")
    }

    fn setting(&self, key: &str) -> Option<String> {
        self.core.vault.setting(key).ok().flatten().filter(|v| !v.is_empty())
    }

    /// `quick` (temporary trycloudflare URL), `named` (tunnel in the user's account, created here)
    /// or `token` (tunnel made in the Cloudflare dashboard).
    fn cf_mode(&self) -> String {
        self.setting("tunnel.cf_mode").filter(|m| matches!(m.as_str(), "named" | "token")).unwrap_or_else(|| "quick".into())
    }

    /// A tunnel whose public URL survives restarts.
    pub fn permanent(&self) -> bool {
        match self.provider().as_str() {
            "ngrok" => self.ngrok_domain().is_some(),
            _ => self.cf_mode() != "quick" && self.setting("tunnel.cf_hostname").is_some(),
        }
    }

    fn permanent_host(&self) -> Option<String> {
        if !self.permanent() {
            return None;
        }
        if self.provider() == "ngrok" { self.ngrok_domain() } else { self.setting("tunnel.cf_hostname") }
    }

    // ───────── permanent-URL guard ─────────
    //
    // The permanent URL is what Grok's connector is configured with, so losing it silently is
    // costly. The working config is kept aside (`tunnel.last_good`), a vanished permanent URL is
    // reported instead of quietly replaced by a temporary one, and one call restores it.

    /// Save the current permanent config as the last known good one.
    pub fn remember_good(&self) {
        let Some(host) = self.permanent_host() else { return };
        let keys = ["tunnel.provider", "tunnel.cf_mode", "tunnel.cf_tunnel", "tunnel.cf_hostname", "tunnel.cf_zone", "tunnel.ngrok_domain"];
        let mut snap = serde_json::Map::new();
        for k in keys {
            if let Some(v) = self.setting(k) {
                snap.insert(k.to_string(), json!(v));
            }
        }
        snap.insert("host".into(), json!(host));
        let v = Value::Object(snap).to_string();
        if self.setting(LAST_GOOD).as_deref() != Some(v.as_str()) {
            let _ = self.core.vault.set_setting(LAST_GOOD, &v);
        }
        let _ = self.core.vault.del_setting(LOST_DISMISSED);
    }

    fn last_good(&self) -> Option<Value> {
        self.setting(LAST_GOOD).and_then(|s| serde_json::from_str::<Value>(&s).ok())
    }

    /// The permanent host that was configured and has since disappeared, unless the user chose
    /// to give it up (reset to temporary, switched provider, or dismissed the warning).
    pub fn lost_permanent(&self) -> Option<String> {
        if self.permanent() {
            return None;
        }
        let host = self.last_good()?["host"].as_str()?.to_string();
        (self.setting(LOST_DISMISSED).as_deref() != Some(host.as_str())).then_some(host)
    }

    /// The user decided the old permanent URL is gone for good: stop warning about it.
    pub fn dismiss_lost(&self) -> Result<()> {
        if let Some(h) = self.last_good().and_then(|g| g["host"].as_str().map(String::from)) {
            self.core.vault.set_setting(LOST_DISMISSED, &h)?;
        }
        self.clear_error();
        self.emit();
        Ok(())
    }

    /// Put the last known good permanent config back. Returns its host.
    pub fn restore_last_good(&self) -> Result<String> {
        self.ensure_stopped()?;
        let g = self.last_good().ok_or_else(|| anyhow!("there's no saved permanent tunnel to restore"))?;
        let get = |k: &str| g[k].as_str().map(String::from);
        let host = get("host").ok_or_else(|| anyhow!("the saved tunnel config is incomplete"))?;
        match get("tunnel.cf_mode").as_deref() {
            Some("named") => {
                let id = get("tunnel.cf_tunnel").ok_or_else(|| anyhow!("the saved tunnel config has no tunnel id"))?;
                let creds = Self::cf_cert().with_file_name(format!("{id}.json"));
                if !creds.exists() {
                    bail!("the Cloudflare credentials for tunnel {id} are missing ({}); set the domain up again", creds.display());
                }
            }
            Some("token") if secrets::get(CF_TOKEN_SECRET).ok().flatten().is_none() => {
                bail!("the Cloudflare tunnel token is no longer in the keychain; paste it again under Public access")
            }
            _ => {}
        }
        let v = &self.core.vault;
        for k in ["tunnel.provider", "tunnel.cf_mode", "tunnel.cf_tunnel", "tunnel.cf_hostname", "tunnel.cf_zone", "tunnel.ngrok_domain"] {
            if let Some(val) = get(k) {
                v.set_setting(k, &val)?;
            }
        }
        v.del_setting(LOST_DISMISSED)?;
        self.clear_error();
        self.emit();
        if self.permanent_host().as_deref() != Some(host.as_str()) {
            bail!("restored the settings, but {host} still isn't the permanent URL; set it up again");
        }
        tracing::info!("restored permanent tunnel {host}");
        Ok(host)
    }

    pub fn autostart(&self) -> bool {
        self.setting("tunnel.autostart").as_deref() == Some("1")
    }

    pub fn set_autostart(&self, on: bool) -> Result<()> {
        if on && !self.permanent() {
            bail!("only a permanent tunnel can start automatically; a temporary URL would change every launch");
        }
        self.core.vault.set_setting("tunnel.autostart", if on { "1" } else { "0" })?;
        self.emit();
        Ok(())
    }

/// Drop a stale "tunnel exited" message once the user changes the setup.
    fn clear_error(&self) {
        let mut t = self.tunnel.lock().unwrap();
        if !matches!(t.phase, Phase::Starting | Phase::Running) {
            t.error = None;
            t.phase = Phase::Stopped;
        }
    }

        fn ensure_stopped(&self) -> Result<()> {
        if matches!(self.tunnel.lock().unwrap().phase, Phase::Starting | Phase::Running) {
            bail!("stop the tunnel first");
        }
        Ok(())
    }

    // ───────── permanent tunnels: Cloudflare ─────────

    fn cf_cert() -> std::path::PathBuf {
        std::env::var("TUNNEL_ORIGIN_CERT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| dirs::home_dir().unwrap_or_default().join(".cloudflared/cert.pem"))
    }

    /// Runs cloudflared; returns (stdout, stdout+stderr). Its log lines go to stderr.
    async fn cloudflared(args: &[&str]) -> Result<(String, String)> {
        let bin = wakers::find_bin("cloudflared").ok_or_else(|| anyhow!("cloudflared is not installed. Install it with: brew install cloudflared"))?;
        let out = Command::new(bin).args(args).env("PATH", wakers::spawn_path()).stdin(std::process::Stdio::null()).output().await?;
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        for l in text.lines() {
            note_outdated(l);
        }
        if !out.status.success() {
            let tail: String = text.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
            bail!("cloudflared {} failed: {}", args.first().copied().unwrap_or(""), tail.trim());
        }
        Ok((String::from_utf8_lossy(&out.stdout).to_string(), text))
    }

    /// The domain the Cloudflare login was authorised for. The login certificate only carries the
    /// zone id, so ask the API with the certificate's own (tunnel-scoped) token.
    pub async fn cf_detect_zone(&self) -> Result<String> {
        use base64::Engine;
        let pem = std::fs::read_to_string(Self::cf_cert())?;
        let b64: String = pem
            .split("-----BEGIN ARGO TUNNEL TOKEN-----")
            .nth(1)
            .and_then(|r| r.split("-----END ARGO TUNNEL TOKEN-----").next())
            .ok_or_else(|| anyhow!("the Cloudflare login file has no tunnel token"))?
            .split_whitespace()
            .collect();
        let tok: Value = serde_json::from_slice(&base64::engine::general_purpose::STANDARD.decode(b64)?)?;
        let (zone_id, account, api) = (
            tok["zoneID"].as_str().unwrap_or(""),
            tok["accountID"].as_str().unwrap_or(""),
            tok["apiToken"].as_str().unwrap_or(""),
        );
        let client = reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?;
        let v: Value = client
            .get(format!("https://api.cloudflare.com/client/v4/zones?account.id={account}&per_page=50"))
            .bearer_auth(api)
            .send()
            .await?
            .json()
            .await?;
        let name = v["result"]
            .as_array()
            .and_then(|zs| zs.iter().find(|z| z["id"] == zone_id))
            .and_then(|z| z["name"].as_str())
            .ok_or_else(|| anyhow!("Cloudflare didn't return the authorised domain"))?
            .to_string();
        self.core.vault.set_setting("tunnel.cf_zone", &name)?;
        self.emit();
        Ok(name)
    }

    /// Opens the browser so the user can authorise a domain. Waits (up to 5 min) for the cert,
    /// then fills in which domain was picked.
    pub async fn cf_login(&self) -> Result<()> {
        if Self::cf_cert().exists() {
            if self.setting("tunnel.cf_zone").is_none() {
                let _ = self.cf_detect_zone().await;
            }
            return Ok(());
        }
        tokio::time::timeout(Duration::from_secs(300), Self::cloudflared(&["tunnel", "login"]))
            .await
            .map_err(|_| anyhow!("timed out waiting for the Cloudflare login in your browser"))??;
        if !Self::cf_cert().exists() {
            bail!("Cloudflare login finished but no certificate was saved");
        }
        if let Err(e) = self.cf_detect_zone().await {
            tracing::warn!("could not read the authorised Cloudflare domain: {e}");
        }
        self.emit();
        Ok(())
    }

    /// Log in again and pick a different domain. The old login is kept as a backup file.
    pub async fn cf_switch_domain(&self) -> Result<()> {
        let cert = Self::cf_cert();
        if cert.exists() {
            let bak = cert.with_file_name(format!("cert.pem.agentmux-{}.bak", chrono::Utc::now().format("%Y%m%d%H%M%S")));
            std::fs::rename(&cert, &bak)?;
        }
        let _ = self.core.vault.del_setting("tunnel.cf_zone");
        self.clear_error();
        self.emit();
        self.cf_login().await
    }

    /// Create (or reuse) a named tunnel in the user's account and point a hostname at it.
    /// `input` is a full hostname (`mux.example.com`) or just a subdomain (`mux`): Cloudflare
    /// then puts it under the domain picked in the browser at login, and we read back which.
    pub async fn cf_create(&self, input: &str) -> Result<String> {
        let raw = input.trim().trim_end_matches('.').to_lowercase();
        let label_only = !raw.contains('.');
        if label_only {
            if raw.is_empty() || crate::config::slug(&raw) != raw {
                bail!("enter a subdomain like mux (letters, numbers and dashes), or a full hostname");
            }
        } else {
            valid_hostname(&raw)?;
        }
        if !Self::cf_cert().exists() {
            bail!("connect Cloudflare first");
        }
        let name = format!("agentmux-{}", crate::config::slug(&raw));
        let find = |json: &str| -> Option<String> {
            let v: Value = serde_json::from_str(json).ok()?;
            v.as_array()?.iter().find(|t| t["deleted_at"].is_null() || t["deleted_at"].as_str().is_some_and(|d| d.starts_with("0001")))?["id"]
                .as_str()
                .map(String::from)
        };
        let mut id = find(&Self::cloudflared(&["tunnel", "list", "-o", "json", "-n", &name]).await?.0);
        if id.is_none() {
            Self::cloudflared(&["tunnel", "create", &name]).await?;
            id = find(&Self::cloudflared(&["tunnel", "list", "-o", "json", "-n", &name]).await?.0);
        }
        let id = id.ok_or_else(|| anyhow!("created tunnel {name} but could not read its id"))?;
        let (_, log) = Self::cloudflared(&["tunnel", "route", "dns", "--overwrite-dns", &id, &raw]).await?;
        let host = routed_hostname(&log).or_else(|| (!label_only).then(|| raw.clone())).ok_or_else(|| {
            anyhow!("Cloudflare didn't say which domain it used. Enter the full hostname instead, e.g. {raw}.yourdomain.com")
        })?;
        let host = valid_hostname(&host)?;
        if !label_only && host != raw {
            // cloudflared puts a name outside the logged-in zone *under* that zone
            // (mux.other.com -> mux.other.com.yourzone.com). Never report the wrong URL.
            let zone = host.strip_prefix(&format!("{raw}.")).unwrap_or("the domain you connected").to_string();
            if zone.contains('.') {
                let _ = self.core.vault.set_setting("tunnel.cf_zone", &zone);
            }
            self.emit();
            bail!(
                "{raw} isn't on the Cloudflare domain you connected ({zone}), so Cloudflare created {host} instead. \
Delete that DNS record in the Cloudflare dashboard, then use a subdomain of {zone}, or connect the domain you want with \"use a different domain\" (its DNS must be on Cloudflare)."
            );
        }
        let v = &self.core.vault;
        v.set_setting("tunnel.provider", "cloudflared")?;
        v.del_setting("tunnel.verified_host")?;
        v.set_setting("tunnel.cf_mode", "named")?;
        v.set_setting("tunnel.cf_tunnel", &id)?;
        v.set_setting("tunnel.cf_hostname", &host)?;
        if let Some((_, zone)) = host.split_once('.') {
            if label_only {
                v.set_setting("tunnel.cf_zone", zone)?;
            }
        }
        self.emit();
        Ok(host)
    }

    /// Check the public URL really reaches this app (DNS can take a little while to appear).
    pub async fn verify(&self) -> Result<String> {
        let url = self.tunnel.lock().unwrap().url.clone().ok_or_else(|| anyhow!("the tunnel isn't running"))?;
        let host = url.trim_start_matches("https://").to_string();
        if tokio::net::lookup_host((host.as_str(), 443)).await.is_err() {
            bail!(
                "{host} doesn't resolve. Its domain's DNS must be on Cloudflare (check the domain's nameservers), and the record may take a few minutes to appear."
            );
        }
        let client = reqwest::Client::builder().timeout(Duration::from_secs(8)).build()?;
        let mut last = String::new();
        for _ in 0..12 {
            match client.get(format!("{url}/healthz")).send().await {
                Ok(r) if r.status().is_success() => {
                    let v: Value = r.json().await.unwrap_or(Value::Null);
                    if v["service"] == "agentmux" {
                        self.core.vault.set_setting("tunnel.verified_host", &host)?;
                        self.remember_good();
                        self.emit();
                        return Ok(format!("Verified: {url}/mcp reaches this Mac from the internet"));
                    }
                    last = "something else answered at that address".into();
                }
                Ok(r) => last = format!("HTTP {}", r.status().as_u16()),
                Err(e) => last = e.without_url().to_string(),
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        bail!("{url} isn't reachable yet ({last}). New DNS records can take a few minutes; try Test again shortly.")
    }

    /// Use a tunnel created in the Cloudflare dashboard. Its public hostname must point at
    /// http://localhost:<port> there; the token goes to the keychain.
    pub fn cf_use_token(&self, token: &str, hostname: &str) -> Result<()> {
        self.ensure_stopped()?;
        let host = valid_hostname(hostname)?;
        let token = token.trim();
        if token.len() < 40 || token.contains(char::is_whitespace) {
            bail!("that doesn't look like a Cloudflare tunnel token (copy it from the tunnel's install command)");
        }
        secrets::set(CF_TOKEN_SECRET, token)?;
        let v = &self.core.vault;
        v.set_setting("tunnel.provider", "cloudflared")?;
        v.set_setting("tunnel.cf_mode", "token")?;
        v.set_setting("tunnel.cf_hostname", &host)?;
        self.emit();
        Ok(())
    }

    /// Back to temporary quick tunnels. The tunnel and DNS record stay in the user's account.
    pub fn cf_reset(&self) -> Result<()> {
        self.ensure_stopped()?;
        let v = &self.core.vault;
        for k in ["tunnel.cf_mode", "tunnel.cf_tunnel", "tunnel.cf_hostname", "tunnel.cf_zone", "tunnel.verified_host"] {
            v.del_setting(k)?;
        }
        let _ = secrets::delete(CF_TOKEN_SECRET);
        v.set_setting("tunnel.autostart", "0")?;
        // Deliberate: don't warn that the permanent URL is gone (it can still be restored).
        if let Some(h) = self.last_good().and_then(|g| g["host"].as_str().map(String::from)) {
            v.set_setting(LOST_DISMISSED, &h)?;
        }
        self.clear_error();
        self.emit();
        Ok(())
    }

    /// Start the Cloudflare setup over (e.g. moving to another domain): stop the tunnel, forget every
    /// Cloudflare tunnel setting including the saved "last working" setup, and sign out of Cloudflare
    /// (the login file is kept as a backup) so the next setup opens the sign-in page and its domain
    /// picker fresh. Tunnels, credentials files and DNS records stay in the Cloudflare account.
    pub async fn cf_start_over(&self) -> Result<()> {
        self.stop().await;
        self.cf_reset()?;
        let v = &self.core.vault;
        v.del_setting(LAST_GOOD)?;
        v.del_setting(LOST_DISMISSED)?;
        let cert = Self::cf_cert();
        if cert.exists() {
            let bak = cert.with_file_name(format!("cert.pem.agentmux-{}.bak", chrono::Utc::now().format("%Y%m%d%H%M%S")));
            std::fs::rename(&cert, &bak)?;
        }
        self.clear_error();
        self.emit();
        Ok(())
    }

    // ───────── permanent tunnels: ngrok ─────────

    /// Store the ngrok authtoken (keychain) and/or the reserved domain.
    pub fn ngrok_setup(&self, authtoken: Option<&str>, domain: Option<&str>) -> Result<()> {
        self.ensure_stopped()?;
        if let Some(t) = authtoken.map(str::trim).filter(|t| !t.is_empty()) {
            if t.contains(char::is_whitespace) {
                bail!("the ngrok authtoken can't contain spaces");
            }
            secrets::set(NGROK_TOKEN_SECRET, t)?;
            self.core.vault.set_setting("tunnel.ngrok_authtoken", "1")?;
        }
        self.core.vault.set_setting("tunnel.provider", "ngrok")?;
        self.set_provider("ngrok", domain)
    }

    pub fn set_provider(&self, provider: &str, ngrok_domain: Option<&str>) -> Result<()> {
        if !PROVIDERS.contains(&provider) {
            bail!("unknown tunnel provider '{provider}' (use cloudflared or ngrok)");
        }
        if matches!(self.tunnel.lock().unwrap().phase, Phase::Starting | Phase::Running) {
            bail!("stop the tunnel before changing the provider");
        }
        let domain = ngrok_domain.map(str::trim).unwrap_or("");
        if !domain.is_empty() && valid_hostname(domain).is_err() {
            bail!("ngrok domain must be a bare hostname like my-app.ngrok-free.app");
        }
        let switching = self.provider() != provider;
        self.core.vault.set_setting("tunnel.provider", provider)?;
        if switching {
            if let Some(h) = self.last_good().and_then(|g| g["host"].as_str().map(String::from)) {
                self.core.vault.set_setting(LOST_DISMISSED, &h)?;
            }
        }
        if ngrok_domain.is_some() {
            if domain.is_empty() {
                self.core.vault.del_setting("tunnel.ngrok_domain")?;
            } else {
                self.core.vault.set_setting("tunnel.ngrok_domain", &domain.to_lowercase())?;
            }
        }
        if !self.permanent() {
            self.core.vault.set_setting("tunnel.autostart", "0")?;
        }
        self.emit();
        Ok(())
    }

    // ───────── status ─────────

    pub fn status(&self) -> Value {
        let t = self.tunnel.lock().unwrap();
        let mcp_url = t.url.as_ref().map(|u| format!("{u}/mcp"));
        json!({
            "provider": self.provider(),
            "ngrokDomain": self.ngrok_domain(),
            "ngrokAuthtoken": self.setting("tunnel.ngrok_authtoken").is_some(),
            "cfMode": self.cf_mode(),
            "cfHostname": self.setting("tunnel.cf_hostname"),
            "cfZone": self.setting("tunnel.cf_zone"),
            "cfLoggedIn": Self::cf_cert().exists(),
            "permanent": self.permanent(),
            // The permanent hostname has been reached through the internet at least once.
            "lostPermanent": self.lost_permanent(),
            "verified": self.permanent_host().is_some_and(|h| self.setting("tunnel.verified_host").as_deref() == Some(h.as_str())),
            "autostart": self.autostart(),
            "installed": {
                "cloudflared": wakers::find_bin("cloudflared").is_some(),
                "ngrok": wakers::find_bin("ngrok").is_some(),
            },
            "paused": self.paused(),
            "state": t.phase.as_str(),
            // What fixes a needs_reauth: a Cloudflare login, a fresh dashboard token, or a new ngrok authtoken.
            "reauth": (t.phase == Phase::NeedsReauth).then(|| self.reauth_kind()),
            // cloudflared said it's outdated: {current, latest, via: "brew" | "cloudflared update"}.
            "cloudflaredUpdate": OUTDATED.lock().unwrap().clone().map(|(c, l)| json!({"current": c, "latest": l, "via": cloudflared_upgrade_via().0})),
            "url": t.url,
            "mcpUrl": mcp_url,
            "error": t.error,
            "port": port(),
            "http": *self.http.lock().unwrap(),
            "tools": REMOTE_TOOLS,
        })
    }

    fn emit(&self) {
        let running = matches!(self.tunnel.lock().unwrap().phase, Phase::Running);
        if running {
            self.remember_good();
        }
        self.core.emit("tunnel", self.status());
    }

    // ───────── tunnel ─────────

    pub async fn start(self: &Arc<Self>) -> Result<()> {
        // Never quietly swap a cleared permanent URL for a temporary one.
        if let Some(h) = self.lost_permanent() {
            bail!(
                "your permanent tunnel {h} was cleared from the settings. Restore it (Public access → Restore, or `agentmux tunnel restore`), or choose to use a temporary tunnel instead"
            );
        }
        let provider = self.provider();
        let (bin_name, hint) = if provider == "ngrok" { ("ngrok", "brew install ngrok") } else { ("cloudflared", "brew install cloudflared") };
        let Some(bin) = wakers::find_bin(bin_name) else {
            bail!("{bin_name} is not installed. Install it with: {hint}");
        };
        if self.http.lock().unwrap().is_none() {
            bail!("the local HTTP endpoint is not running (is port {} already in use?)", port());
        }

        // Every bot gets its token before anything is exposed.
        let bots: Vec<String> = self.core.vault.providers()?.into_iter().filter(|p| p["family"] == "grok").filter_map(|p| p["id"].as_str().map(String::from)).collect();
        for b in bots {
            self.token(&b)?;
        }

        let port = port();
        let local = format!("http://127.0.0.1:{port}");
        let metrics = format!("127.0.0.1:{}", metrics_port(port));
        let mut cmd = Command::new(bin);
        cmd.env("PATH", wakers::spawn_path());
        // For permanent tunnels the URL is known up front; we only wait for the connection.
        let mut known: Option<String> = None;
        if provider == "ngrok" {
            cmd.args(["http", &port.to_string(), "--log=stdout", "--log-format=json"]);
            if let Some(d) = self.ngrok_domain() {
                cmd.args(["--url", &d]);
                known = Some(format!("https://{d}"));
            }
            if self.setting("tunnel.ngrok_authtoken").is_some() {
                if let Some(t) = secrets::get(NGROK_TOKEN_SECRET)? {
                    cmd.env("NGROK_AUTHTOKEN", t); // env, not argv: invisible to `ps`
                }
            }
        } else {
            // A fixed metrics port lets a relaunched app find this tunnel again (see `adopt`).
            // AgentMux's own (near-empty) config file: without `--config`, cloudflared reads
            // ~/.cloudflared/config.yml, which belongs to whatever else runs on this Mac. Its
            // `credentials-file` / `tunnel` / `ingress` then override ours, and Cloudflare answers
            // "Invalid tunnel secret" for a tunnel whose credentials are fine.
            let own_cfg = cloudflared_own_config()?;
            let own_cfg = own_cfg.to_string_lossy().to_string();
            cmd.args(["tunnel", "--no-autoupdate", "--config", &own_cfg, "--metrics", &metrics]);
            let host = self.setting("tunnel.cf_hostname");
            match (self.cf_mode().as_str(), host) {
                ("named", Some(h)) => {
                    let id = self.setting("tunnel.cf_tunnel").ok_or_else(|| anyhow!("no Cloudflare tunnel configured; set it up again"))?;
                    let cred = Self::cf_cert().with_file_name(format!("{id}.json"));
                    let cred = cred.to_string_lossy().to_string();
                    cmd.args(["run", "--cred-file", &cred, "--url", &local, &id]);
                    known = Some(format!("https://{h}"));
                }
                ("token", Some(h)) => {
                    let t = secrets::get(CF_TOKEN_SECRET)?.ok_or_else(|| anyhow!("the Cloudflare tunnel token is missing from the keychain; paste it again"))?;
                    cmd.env("TUNNEL_TOKEN", t).args(["run", "--url", &local]);
                    known = Some(format!("https://{h}"));
                }
                _ => {
                    cmd.args(["--url", &local]);
                }
            }
        }
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);

        let kill = Arc::new(Notify::new());
        let (done_tx, done_rx) = oneshot::channel();
        let epoch = {
            let mut t = self.tunnel.lock().unwrap();
            if matches!(t.phase, Phase::Starting | Phase::Running) {
                bail!("the tunnel is already running");
            }
            let mut child = cmd.spawn().map_err(|e| anyhow!("could not start {bin_name}: {e}"))?;
            t.epoch += 1;
            t.phase = Phase::Starting;
            t.url = None;
            t.error = None;
            t.reauth = None;
            t.last_log = None;
            t.kill = Some(kill.clone());
            t.done = Some(done_rx);
            let epoch = t.epoch;

            if let Some(o) = child.stdout.take() {
                self.clone().scan(o, provider.clone(), known.clone(), epoch);
            }
            if let Some(e) = child.stderr.take() {
                self.clone().scan(e, provider.clone(), known.clone(), epoch);
            }
            let me = self.clone();
            tokio::spawn(async move {
                let died = tokio::select! {
                    r = child.wait() => Some(r),
                    _ = kill.notified() => { let _ = child.kill().await; None }
                };
                me.finished(epoch, died.is_some());
                let _ = done_tx.send(());
            });
            epoch
        };
        // Give up if no public URL shows up.
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(START_TIMEOUT).await;
            let kill = {
                let mut t = me.tunnel.lock().unwrap();
                if t.epoch == epoch && t.phase == Phase::Starting {
                    let log = t.last_log.clone().unwrap_or_default();
                    t.error = Some(format!("{bin_name} did not connect within {}s. {log}", START_TIMEOUT.as_secs()).trim().to_string());
                    t.kill.clone()
                } else {
                    None
                }
            };
            if let Some(k) = kill {
                k.notify_one();
            }
        });
        self.emit();
        Ok(())
    }

    /// Take over a tunnel left running by a previous app process (the app was restarted or
    /// crashed), so the URL already pasted into Grok keeps working. Returns true if adopted.
    pub async fn adopt(self: &Arc<Self>) -> bool {
        let port = port();
        let http = reqwest::Client::builder().timeout(Duration::from_secs(2)).build();
        let Ok(http) = http else { return false };
        let mut found: Option<(u32, &str, String)> = None;

        let permanent_cf = self.provider() == "cloudflared" && self.permanent();
        if permanent_cf {
            // The hostname is in settings; just find the process we launched.
            if let (Some(pid), Some(h)) = (
                find_pid(&format!("cloudflared tunnel --no-autoupdate( --config [^ ]+)? --metrics 127.0.0.1:{} run", metrics_port(port))),
                self.setting("tunnel.cf_hostname"),
            ) {
                found = Some((pid, "cloudflared", format!("https://{h}")));
            }
        } else if let Some(pid) = find_pid(&format!("cloudflared tunnel --no-autoupdate( --config [^ ]+)?( --metrics [^ ]+)? --url http://127.0.0.1:{port}")) {
            // Older launches used cloudflared's default metrics ports (20241-20245).
            for mp in std::iter::once(metrics_port(port)).chain(20241..=20245) {
                let Ok(r) = http.get(format!("http://127.0.0.1:{mp}/quicktunnel")).send().await else { continue };
                let host = r.json::<Value>().await.ok().and_then(|v| v["hostname"].as_str().map(String::from)).unwrap_or_default();
                if host.ends_with(".trycloudflare.com") {
                    found = Some((pid, "cloudflared", format!("https://{host}")));
                    break;
                }
            }
        }
        if found.is_none() {
            if let Some(pid) = find_pid(&format!("ngrok http {port}")) {
                if let Ok(r) = http.get("http://127.0.0.1:4040/api/tunnels").send().await {
                    let v: Value = r.json().await.unwrap_or(Value::Null);
                    let url = v["tunnels"].as_array().into_iter().flatten().find_map(|t| {
                        let u = t["public_url"].as_str()?;
                        let addr = t["config"]["addr"].as_str().unwrap_or("");
                        (u.starts_with("https://") && addr.ends_with(&format!(":{port}"))).then(|| u.to_string())
                    });
                    if let Some(u) = url {
                        found = Some((pid, "ngrok", u));
                    }
                }
            }
        }
        let Some((pid, provider, url)) = found else { return false };

        let kill = Arc::new(Notify::new());
        let (done_tx, done_rx) = oneshot::channel();
        let epoch = {
            let mut t = self.tunnel.lock().unwrap();
            if matches!(t.phase, Phase::Starting | Phase::Running) {
                return false;
            }
            t.epoch += 1;
            t.phase = Phase::Running;
            t.url = Some(url);
            t.error = None;
            t.last_log = None;
            t.kill = Some(kill.clone());
            t.done = Some(done_rx);
            t.epoch
        };
        let _ = self.core.vault.set_setting("tunnel.provider", provider);
        tracing::info!("adopted running {provider} tunnel (pid {pid})");
        // Not our child any more, so supervise it by pid.
        let me = self.clone();
        tokio::spawn(async move {
            let died = loop {
                tokio::select! {
                    _ = kill.notified() => {
                        let _ = tokio::process::Command::new("kill").arg(pid.to_string()).status().await;
                        for _ in 0..30 {
                            if !alive(pid) { break; }
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                        break false;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(3)) => {
                        if !alive(pid) { break true; }
                    }
                }
            };
            me.finished(epoch, died);
            let _ = done_tx.send(());
        });
        self.emit();
        true
    }

    pub async fn stop(&self) {
        let (kill, done) = {
            let mut t = self.tunnel.lock().unwrap();
            t.epoch += 1; // the supervisor's late report is ignored
            t.phase = Phase::Stopped;
            t.url = None;
            t.error = None;
            t.reauth = None;
            (t.kill.take(), t.done.take())
        };
        if let Some(k) = kill {
            k.notify_one();
        }
        if let Some(d) = done {
            let _ = tokio::time::timeout(Duration::from_secs(3), d).await;
        }
        self.emit();
    }

    /// Supervisor callback: the tunnel process is gone.
    fn finished(&self, epoch: u64, died: bool) {
        {
            let mut t = self.tunnel.lock().unwrap();
            if t.epoch != epoch {
                return;
            }
            let had_url = t.url.is_some();
            t.url = None;
            t.kill = None;
            t.done = None;
            if let Some(msg) = t.reauth.clone() {
                t.phase = Phase::NeedsReauth;
                t.error = Some(msg);
            } else if died || t.error.is_some() {
                let why = t.error.clone().or_else(|| t.last_log.clone()).unwrap_or_else(|| "the tunnel process exited".into());
                t.phase = if had_url { Phase::Stopped } else { Phase::Failed };
                t.error = Some(why);
            } else {
                t.phase = Phase::Stopped;
            }
        }
        self.emit();
    }

    fn scan<R: AsyncRead + Unpin + Send + 'static>(self: Arc<Self>, r: R, provider: String, known: Option<String>, epoch: u64) {
        tokio::spawn(async move {
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut changed = false;
                let mut stop_now = None;
                {
                    let mut t = self.tunnel.lock().unwrap();
                    if t.epoch != epoch {
                        return;
                    }
                    if let Some(msg) = notable_error(&provider, &line) {
                        t.last_log = Some(msg);
                    }
                    if provider == "cloudflared" {
                        note_outdated(&line);
                    }
                    // Credentials refused: stop now (retrying won't help) and say how to fix it.
                    if t.url.is_none() && t.reauth.is_none() && auth_failure(&provider, &line) {
                        let msg = self.reauth_message(&provider, &line);
                        t.reauth = Some(msg.clone());
                        t.error = Some(msg);
                        stop_now = t.kill.clone();
                    }
                    if t.url.is_none() {
                        let hit = match &known {
                            // Named/token Cloudflare tunnels: the hostname is ours; wait for a live edge connection.
                            Some(u) if provider == "cloudflared" => line.contains("Registered tunnel connection").then(|| u.clone()),
                            _ => find_public_url(&provider, &line),
                        };
                        if let Some(url) = hit {
                            t.url = Some(url);
                            t.phase = Phase::Running;
                            changed = true;
                        }
                    }
                }
                if let Some(k) = stop_now {
                    k.notify_one();
                }
                if changed {
                    self.emit();
                }
            }
        });
    }

    /// What fixes a refused login, for the app's button: `cloudflare-login` (Reconnect Cloudflare),
    /// `cloudflare-token` (paste a fresh dashboard token) or `ngrok-authtoken`.
    fn reauth_kind(&self) -> &'static str {
        if self.provider() == "ngrok" {
            "ngrok-authtoken"
        } else if self.cf_mode() == "token" {
            "cloudflare-token"
        } else {
            "cloudflare-login"
        }
    }

    fn reauth_message(&self, provider: &str, line: &str) -> String {
        let said: String = line.trim().chars().take(200).collect();
        if provider == "ngrok" {
            let domain = self.ngrok_domain().map(|d| format!(" Your domain ({d}) and Grok connectors stay the same.")).unwrap_or_default();
            return format!("ngrok rejected the authtoken ({said}). Update the ngrok authtoken to reconnect.{domain}");
        }
        let host = self.setting("tunnel.cf_hostname").map(|h| format!("your domain ({h})")).unwrap_or_else(|| "your domain".into());
        let fix = if self.cf_mode() == "token" {
            "Copy a fresh tunnel token from the Cloudflare dashboard and paste it in Public access"
        } else {
            "Reconnect Cloudflare (Public access, or `agentmux tunnel reauth`) to fix it"
        };
        format!("Cloudflare no longer accepts this tunnel's credentials ({said}). {fix}; {host} and your Grok connectors stay the same.")
    }

    /// Fix a refused login without changing the public URL. Cloudflare (named tunnel): refresh the
    /// tunnel's credentials file for the same tunnel id (`cloudflared tunnel token --cred-file`; DNS
    /// route untouched), logging in again in the browser first only if the stored login no longer
    /// works; old files are kept as backups. ngrok: store the new authtoken. Then start the tunnel
    /// and wait until it is connected (the public check runs in the background). Returns the URL.
    /// Upgrade cloudflared (it warned it's outdated): `brew upgrade cloudflared` for a Homebrew
    /// install, else `cloudflared update`. A running tunnel is restarted on the new version.
    /// Returns the version now installed.
    pub async fn upgrade_cloudflared(self: &Arc<Self>) -> Result<String> {
        let (via, mut cmd) = cloudflared_upgrade_via();
        let was_running = self.tunnel.lock().unwrap().phase == Phase::Running;
        if was_running {
            self.stop().await;
        }
        let prog = cmd.remove(0);
        let out = Command::new(&prog).args(&cmd).env("PATH", wakers::spawn_path()).stdin(std::process::Stdio::null()).output().await
            .map_err(|e| anyhow!("couldn't run {via}: {e}"))?;
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        // `cloudflared update` exits 11 after a successful update.
        if !out.status.success() && out.status.code() != Some(11) {
            let tail: String = text.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
            if was_running {
                let _ = self.start().await;
            }
            bail!("{via} failed: {}", tail.trim());
        }
        let version = Self::cloudflared(&["--version"]).await.map(|(o, _)| o.trim().to_string()).unwrap_or_default();
        *OUTDATED.lock().unwrap() = None;
        if was_running {
            self.start().await?;
        }
        self.emit();
        Ok(version)
    }

    pub async fn reauth(self: &Arc<Self>, ngrok_authtoken: Option<&str>) -> Result<String> {
        let r = self.reauth_inner(ngrok_authtoken).await;
        if let Err(e) = &r {
            // Still needs reconnecting: keep the button, with what went wrong.
            let mut t = self.tunnel.lock().unwrap();
            if t.phase != Phase::Running {
                t.phase = Phase::NeedsReauth;
                t.error = Some(e.to_string());
            }
            drop(t);
            self.emit();
        }
        r
    }

    async fn reauth_inner(self: &Arc<Self>, ngrok_authtoken: Option<&str>) -> Result<String> {
        self.stop().await;
        let stamp = chrono::Utc::now().format("%Y%m%d%H%M%S").to_string();
        if self.provider() == "ngrok" {
            let t = ngrok_authtoken.map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| {
                anyhow!("paste a new ngrok authtoken (dashboard.ngrok.com → Your Authtoken) to reconnect")
            })?;
            self.ngrok_setup(Some(t), None)?;
        } else {
            match self.cf_mode().as_str() {
                "named" => {
                    let id = self.setting("tunnel.cf_tunnel").ok_or_else(|| anyhow!("no Cloudflare tunnel is configured; set it up in Public access"))?;
                    let cert = Self::cf_cert();
                    let cred = cert.with_file_name(format!("{id}.json"));
                    if cred.exists() {
                        std::fs::copy(&cred, cred.with_file_name(format!("{id}.json.agentmux-{stamp}.bak")))?;
                    }
                    // `tunnel token --cred-file` refuses to overwrite a file, so the fresh credentials
                    // go to a new file that then replaces the old one in a single rename.
                    let fresh = cred.with_file_name(format!("{id}.json.agentmux-new-{stamp}"));
                    let fresh_s = fresh.to_string_lossy().to_string();
                    let args = ["tunnel", "token", "--cred-file", fresh_s.as_str(), id.as_str()];
                    let refresh = || async {
                        let _ = std::fs::remove_file(&fresh);
                        let r = Self::cloudflared(&args).await;
                        if r.is_ok() {
                            std::fs::rename(&fresh, &cred)?;
                        } else {
                            let _ = std::fs::remove_file(&fresh);
                        }
                        r.map(|_| ())
                    };
                    let first = if cert.exists() { refresh().await } else { Err(anyhow!("no Cloudflare login on this Mac")) };
                    if let Err(e) = first {
                        // Only a login problem sends you to the browser; anything else is reported as is.
                        let login_problem = !cert.exists() || auth_failure("cloudflared", &e.to_string()) || {
                            let m = e.to_string().to_lowercase();
                            m.contains("login") || m.contains("origin cert") || m.contains("cert.pem") || m.contains("unauthorized") || m.contains("authentication")
                        };
                        if !login_problem {
                            bail!("Cloudflare wouldn't give this tunnel new credentials: {e}");
                        }
                        // The stored login is missing or no longer accepted: log in again in the
                        // browser (the old login file is kept as a backup), then refresh.
                        let old_cert = cert.with_file_name(format!("cert.pem.agentmux-{stamp}.bak"));
                        if cert.exists() {
                            std::fs::rename(&cert, &old_cert)?;
                        }
                        if let Err(le) = self.cf_login().await {
                            // Abandoned or failed login: put the previous login file back.
                            if !cert.exists() && old_cert.exists() {
                                let _ = std::fs::rename(&old_cert, &cert);
                            }
                            return Err(le);
                        }
                        refresh().await.map_err(|e| anyhow!("logged in again, but Cloudflare wouldn't give this tunnel new credentials ({e}). Is it the same Cloudflare account the tunnel was created in?"))?;
                    }
                }
                "token" => bail!(
                    "this tunnel uses a token from the Cloudflare dashboard: copy a fresh one there (Zero Trust → Networks → Tunnels → your tunnel → install command) and paste it in Public access"
                ),
                _ => {} // temporary tunnels have no credentials to refresh
            }
        }
        self.start().await?;
        let deadline = tokio::time::Instant::now() + START_TIMEOUT + Duration::from_secs(5);
        loop {
            let (phase, url, error) = {
                let t = self.tunnel.lock().unwrap();
                (t.phase, t.url.clone(), t.error.clone())
            };
            match phase {
                Phase::Running => {
                    // The public check (DNS + /healthz over the internet) runs in the background;
                    // `AGENTMUX_NO_TUNNEL_VERIFY` skips it (offline machines, tests).
                    if std::env::var_os("AGENTMUX_NO_TUNNEL_VERIFY").is_none() {
                        let me = self.clone();
                        tokio::spawn(async move {
                            if let Err(e) = me.verify().await {
                                tracing::warn!("tunnel reconnected, but the public check hasn't passed yet: {e}");
                            }
                        });
                    }
                    return Ok(url.unwrap_or_default());
                }
                Phase::Starting if tokio::time::Instant::now() < deadline => tokio::time::sleep(Duration::from_millis(200)).await,
                _ => bail!("{}", error.unwrap_or_else(|| "the tunnel didn't come back up".into())),
            }
        }
    }

    // ───────── HTTP ─────────

    /// Give the HTTP port back (close the listener) so another AgentMux process can serve it.
    pub fn release_http(&self) {
        if let Some(h) = self.http_task.lock().unwrap().take() {
            h.abort();
        }
        if self.http.lock().unwrap().take().is_some() {
            tracing::info!("released the HTTP port");
            self.emit();
        }
    }

    /// Serve HTTP only while `owns()` says this process owns the AgentMux socket. The tunnel and the
    /// HTTP port always belong to the socket's owner, so the app and the background service can
    /// never end up with one each. Keeps retrying while the port is busy, and drops it as soon as
    /// ownership is lost.
    pub async fn serve_http_while(self: Arc<Self>, owns: impl Fn() -> bool + Send + Sync + 'static) {
        let mut warned = false;
        loop {
            if owns() {
                let g = self.clone();
                let mut task = tokio::spawn(async move { g.serve_http().await });
                *self.http_task.lock().unwrap() = Some(task.abort_handle());
                loop {
                    tokio::select! {
                        r = &mut task => {
                            if let Ok(Err(e)) = r {
                                if !warned {
                                    tracing::info!("HTTP gateway waiting: {e}");
                                    warned = true;
                                }
                            }
                            break;
                        }
                        _ = tokio::time::sleep(Duration::from_secs(1)) => {
                            if !owns() {
                                self.release_http();
                                let _ = (&mut task).await;
                                break;
                            }
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    /// Stop the AgentMux process holding our HTTP port (an old daemon, a dev build) so this one
    /// can bind it. Never touches a process that isn't AgentMux.
    pub async fn take_over_port(&self) -> Result<String> {
        if self.http_bound() {
            return Ok("AgentMux already has the port.".into());
        }
        let Some(h) = port_holder() else {
            return Ok("The port is free; AgentMux will pick it up in a moment.".into());
        };
        if !h.agentmux {
            bail!("Port {} is used by {} (pid {}), which isn't AgentMux, so it was left alone. Quit that program, or start AgentMux with a different AGENTMUX_PORT.", port(), h.path, h.pid);
        }
        if h.pid == std::process::id() {
            // This app holds the port while another AgentMux process owns the socket: hand it over.
            self.release_http();
            return Ok("Released the port. The AgentMux background service will pick it up in a moment.".into());
        }
        let kill = |sig: &str| std::process::Command::new("kill").args([sig, &h.pid.to_string()]).status();
        kill("-TERM")?;
        for i in 0..40 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if port_holder().is_none_or(|x| x.pid != h.pid) {
                break;
            }
            if i == 29 {
                let _ = kill("-KILL");
            }
        }
        if port_holder().is_some_and(|x| x.pid == h.pid) {
            bail!("pid {} did not exit", h.pid);
        }
        tracing::info!("stopped AgentMux process {} ({}) holding port {}", h.pid, h.path, port());
        Ok(format!("Stopped the other AgentMux process (pid {}, {}). This app now serves port {}.", h.pid, h.path, port()))
    }

    pub async fn serve_http(self: Arc<Self>) -> Result<()> {
        let bind_all = std::env::var("MESHBOT_BIND_ALL").as_deref() == Ok("1")
            || std::env::var("AGENTMUX_BIND_ALL").as_deref() == Ok("1");
        let ip = if bind_all { [0, 0, 0, 0] } else { [127, 0, 0, 1] };
        let addr = SocketAddr::from((ip, port()));
        let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| anyhow!("cannot listen on {addr}: {e}"))?;
        *self.http.lock().unwrap() = Some(addr.to_string());
        tracing::info!("meshbot http gateway on http://{addr}/mcp (web_ui={})", crate::web_assets::web_ui_enabled());
        self.emit();
        let app = build_router(self);
        axum::serve(listener, app).await?;
        Ok(())
    }

    /// Return (creating if absent) the Browser Owner Session token used to unlock `/api/rpc` and `/api/events`.
    /// Completely separate from Remote Bot MCP tokens (`agmx_...`) and Routine Webhook secrets.
    pub fn owner_token(&self) -> Result<String> {
        if let Ok(v) = std::env::var("MESHBOT_OWNER_TOKEN").or_else(|_| std::env::var("AGENTMUX_OWNER_TOKEN")) {
            let trimmed = v.trim().to_string();
            if !trimmed.is_empty() {
                return Ok(trimmed);
            }
        }
        if let Some(tok) = secrets::get(OWNER_TOKEN_SECRET)? {
            if !tok.trim().is_empty() {
                return Ok(tok);
            }
        }
        let tok = format!("mb_own_{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        secrets::set(OWNER_TOKEN_SECRET, &tok)?;
        Ok(tok)
    }

    pub fn rotate_owner_token(&self) -> Result<String> {
        let tok = format!("mb_own_{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        secrets::set(OWNER_TOKEN_SECRET, &tok)?;
        Ok(tok)
    }

    /// True ONLY when the caller presents the exact Browser Owner Session token via
    /// `Authorization: Bearer <token>` or `Cookie: meshbot_owner=<token>`.
    /// Remote bot tokens (`agmx_...`) and webhook secrets are ALWAYS rejected here.
    pub fn verify_owner(&self, headers: &HeaderMap) -> bool {
        let Ok(expected) = self.owner_token() else {
            return false;
        };
        if let Some(bearer) = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim)
        {
            if !bearer.is_empty() && ct_eq(bearer.as_bytes(), expected.as_bytes()) {
                return true;
            }
        }
        if let Some(cookie_hdr) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
            for part in cookie_hdr.split(';') {
                if let Some((k, v)) = part.trim().split_once('=') {
                    if k.trim() == OWNER_COOKIE_NAME && ct_eq(v.trim().as_bytes(), expected.as_bytes()) {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn host_allowed(&self, headers: &HeaderMap) -> bool {
        let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else { return false };
        let host = host.to_lowercase();
        let name = host.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map(|(h, _)| h).unwrap_or(&host);
        if matches!(name, "localhost" | "127.0.0.1" | "[::1]") {
            return true;
        }
        if let Ok(allowed) = std::env::var("MESHBOT_PUBLIC_HOST") {
            if allowed.eq_ignore_ascii_case(name) {
                return true;
            }
        }
        let t = self.tunnel.lock().unwrap();
        t.url.as_deref().and_then(|u| u.strip_prefix("https://")).is_some_and(|h| h.eq_ignore_ascii_case(name))
    }

    /// When the guard engine is on and rates `question` as a likely prompt injection (at or above
    /// `engine.guard.threshold`, default 0.8), the refusal to send back. The block is recorded in
    /// the Cloud bots room so you can see it. A guard that fails lets the question through and logs why.
    pub async fn guard_blocks(&self, agent: &str, question: &str) -> Option<String> {
        let v = &self.core.vault;
        let p = match crate::engines::guard(v, question).await {
            Ok(Some(p)) => p,
            Ok(None) => return None,
            Err(e) => {
                tracing::warn!("guard engine failed; letting @{agent}'s question through: {e}");
                return None;
            }
        };
        let threshold = v.setting("engine.guard.threshold").ok().flatten().and_then(|t| t.parse::<f64>().ok()).unwrap_or(0.8);
        if p < threshold {
            return None;
        }
        // Recorded as a decision, never by creating a room or thread. If the Cloud bots room already
        // has a thread, the block is also shown there.
        let text = format!("Blocked a question from @{agent}: the guard rated it {p:.2} likely to be a prompt injection. It was: {}", crate::memory::clip(question, 400));
        let home = crate::config::home().to_string_lossy().to_string();
        let room = v.lookup_room(&home).ok().flatten();
        let _ = v.record_decision(agent, room.as_deref(), None, "blocked", "guard", &json!({"rating": p, "question": crate::memory::clip(question, 400)}), 0, None, None);
        if let Some(room) = room {
            if let Ok(Some(sess)) = v.latest_session(&room) {
                if let Ok(msg) = v.add_message(&sess, &room, "agentmux", Some("user"), "system", &text, None, None) {
                    self.core.emit("message", msg);
                }
            }
        }
        Some(format!("AgentMux's guard blocked this question (rated {p:.2} likely to be a prompt injection). Rephrase it as a plain request."))
    }

    /// Start a fresh rate-limit window (tests that deliberately make many refused requests).
    #[doc(hidden)]
    pub fn reset_rate_limits(&self) {
        *self.limiter.lock().unwrap() = Limiter { window: Instant::now(), total: 0, bad: 0 };
    }

    /// Crude brute-force / flood guard: 300 requests and 10 bad tokens per minute.
    fn admit(&self) -> bool {
        let mut l = self.limiter.lock().unwrap();
        if l.window.elapsed() > Duration::from_secs(60) {
            *l = Limiter { window: Instant::now(), total: 0, bad: 0 };
        }
        l.total += 1;
        l.total <= 300 && l.bad < 10
    }

    /// Sliding one-hour budget of new questions per bot.
    fn ask_allowed(&self, agent: &str) -> bool {
        let mut m = self.asks.lock().unwrap();
        let v = m.entry(agent.to_string()).or_default();
        v.retain(|t| t.elapsed() < Duration::from_secs(3600));
        if v.len() >= MAX_ASKS_PER_HOUR {
            return false;
        }
        v.push(Instant::now());
        true
    }

    fn note_bad_token(&self) {
        self.limiter.lock().unwrap().bad += 1;
    }
}

async fn healthz() -> Json<Value> {
    Json(json!({"ok": true, "service": "meshbot"}))
}

pub fn build_router(state: Arc<Gateway>) -> Router {
    let mut r = Router::new()
        .route("/mcp", post(mcp_post))
        .route("/healthz", get(healthz))
        .route("/webhooks/routine/{id}", post(routine_webhook_post))
        .route("/api/auth/me", get(auth_me))
        .route("/api/auth/login", post(auth_login))
        .route("/api/auth/logout", post(auth_logout))
        .route("/api/rpc", post(api_rpc))
        .route("/api/events", get(api_events));

    if crate::web_assets::web_ui_enabled() || crate::web_assets::has_web_bundle() {
        r = r
            .route("/", get(web_root))
            .route("/{*path}", get(web_fallback));
    }

    r.with_state(state)
}

async fn web_root() -> Response {
    crate::web_assets::serve("index.html")
}

async fn web_fallback(axum::extract::Path(path): axum::extract::Path<String>) -> Response {
    crate::web_assets::serve(&path)
}

async fn auth_me(State(g): State<Arc<Gateway>>, headers: HeaderMap) -> Response {
    if !g.host_allowed(&headers) {
        return (StatusCode::FORBIDDEN, "unexpected Host header").into_response();
    }
    let authed = g.verify_owner(&headers);
    Json(json!({
        "authenticated": authed,
        "webEnabled": crate::web_assets::web_ui_enabled(),
        "hasWebBundle": crate::web_assets::has_web_bundle(),
    }))
    .into_response()
}

async fn auth_login(State(g): State<Arc<Gateway>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    if !g.host_allowed(&headers) {
        return (StatusCode::FORBIDDEN, "unexpected Host header").into_response();
    }
    if !g.admit() {
        return (StatusCode::TOO_MANY_REQUESTS, "slow down").into_response();
    }
    let presented = body.get("token").and_then(|v| v.as_str()).unwrap_or("").trim();
    let Ok(expected) = g.owner_token() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "owner token store unavailable").into_response();
    };
    if presented.is_empty() || !ct_eq(presented.as_bytes(), expected.as_bytes()) {
        g.note_bad_token();
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "Invalid owner access token"})),
        )
            .into_response();
    }
    let cookie = format!("{OWNER_COOKIE_NAME}={expected}; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000");
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(json!({"authenticated": true})),
    )
        .into_response()
}

async fn auth_logout() -> Response {
    let cookie = format!("{OWNER_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0");
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(json!({"authenticated": false})),
    )
        .into_response()
}

/// 3rd credential boundary: strictly validates `am_routine.webhook_secret` for that routine ID
/// (accepts Bearer or `X-MeshBot-Secret` or `X-MeshBot-Signature: sha256=<hex>`), deduplicates
/// retries via deterministic SHA-256 `occurrence_id`, and rejects Owner & Bot MCP tokens.
async fn routine_webhook_post(
    State(g): State<Arc<Gateway>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !g.host_allowed(&headers) {
        return (StatusCode::FORBIDDEN, "unexpected Host header").into_response();
    }
    if !g.admit() {
        return (StatusCode::TOO_MANY_REQUESTS, "slow down").into_response();
    }
    let Ok(Some(routine)) = g.core.vault.get_routine(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({"error": "unknown routine"}))).into_response();
    };
    let Some(expected) = routine.webhook_secret.as_deref().filter(|s| !s.is_empty()) else {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "routine does not accept webhook triggers"}))).into_response();
    };
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    let x_secret = headers
        .get("X-MeshBot-Secret")
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    let sig_ok = headers
        .get("X-MeshBot-Signature")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("sha256="))
        .is_some_and(|hex_sig| {
            use hmac::{Hmac, KeyInit, Mac};
            let Ok(mut mac) = Hmac::<sha2::Sha256>::new_from_slice(expected.as_bytes()) else {
                return false;
            };
            mac.update(&body);
            let computed = mac
                .finalize()
                .into_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            ct_eq(hex_sig.trim().as_bytes(), computed.as_bytes())
        });
    let token_ok = bearer.is_some_and(|t| ct_eq(t.as_bytes(), expected.as_bytes()))
        || x_secret.is_some_and(|t| ct_eq(t.as_bytes(), expected.as_bytes()))
        || sig_ok;
    if !token_ok {
        g.note_bad_token();
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"error": "invalid webhook secret"})),
        )
            .into_response();
    }
    if !routine.enabled {
        return (StatusCode::CONFLICT, Json(json!({"error": "routine is disabled"}))).into_response();
    }

    use sha2::Digest;
    let body_text = String::from_utf8_lossy(&body).to_string();
    let dedup_key = headers
        .get("X-Idempotency-Key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            sha2::Sha256::digest(&body)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        });
    let occ_id = format!("wh:{}:{}", routine.id, dedup_key);
    let summary = crate::memory::clip(&body_text, 1200);
    match crate::routines::enqueue_occurrence(&g.core, &routine, &occ_id, "webhook", Some(&summary), 0) {
        Ok(crate::routines::DispatchOutcome::Started { run_id, ticket_id, occurrence_id }) => (
            StatusCode::ACCEPTED,
            Json(json!({"status": "started", "runId": run_id, "ticketId": ticket_id, "occurrenceId": occurrence_id})),
        )
            .into_response(),
        Ok(crate::routines::DispatchOutcome::Duplicate { occurrence_id }) => (
            StatusCode::OK,
            Json(json!({"status": "deduped", "deduped": true, "occurrenceId": occurrence_id})),
        )
            .into_response(),
        Ok(crate::routines::DispatchOutcome::ChainLimitReached { hop }) => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error": format!("chain hop limit ({hop}) reached")})),
        )
            .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

async fn api_rpc(State(g): State<Arc<Gateway>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    if !g.host_allowed(&headers) {
        return (StatusCode::FORBIDDEN, "unexpected Host header").into_response();
    }
    if !g.admit() {
        return (StatusCode::TOO_MANY_REQUESTS, "slow down").into_response();
    }
    if !g.verify_owner(&headers) {
        g.note_bad_token();
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"error": "Owner authentication required (remote bot and webhook credentials are rejected on /api/rpc)"})),
        )
            .into_response();
    }
    let Some(cmd) = body.get("cmd").and_then(|v| v.as_str()) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "missing cmd"}))).into_response();
    };
    let args = body.get("args").cloned().unwrap_or_else(|| json!({}));
    match crate::rpc::dispatch(&g.core, Some(&g), "web", cmd, args).await {
        Ok(val) => Json(json!({ "ok": true, "result": val })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

async fn api_events(State(g): State<Arc<Gateway>>, headers: HeaderMap) -> Response {
    if !g.host_allowed(&headers) {
        return (StatusCode::FORBIDDEN, "unexpected Host header").into_response();
    }
    if !g.verify_owner(&headers) {
        g.note_bad_token();
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            "owner authentication required",
        )
            .into_response();
    }
    let rx = g.core.subscribe();
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(val) => {
                    let data = serde_json::to_string(&val).unwrap_or_else(|_| "{}".into());
                    let ev = axum::response::sse::Event::default().event("mux").data(data);
                    return Some((Ok::<_, std::convert::Infallible>(ev), rx));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    axum::response::sse::Sse::new(stream)
        .keep_alive(axum::response::sse::KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

async fn mcp_post(State(g): State<Arc<Gateway>>, headers: HeaderMap, body: Bytes) -> Response {
    if g.paused() {
        return (StatusCode::SERVICE_UNAVAILABLE, "AgentMux is turned off").into_response();
    }
    if !g.host_allowed(&headers) {
        return (StatusCode::FORBIDDEN, "unexpected Host header").into_response();
    }
    if !g.admit() {
        return (StatusCode::TOO_MANY_REQUESTS, "slow down").into_response();
    }
    let presented = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    let Some(agent) = g.identify(presented) else {
        g.note_bad_token();
        return (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")], "invalid or missing bearer token").into_response();
    };
    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return (StatusCode::BAD_REQUEST, Json(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}}))).into_response(),
    };
    // The tool set is decided per request, so flipping the switch takes effect immediately.
    let mut tools: Vec<&str> = REMOTE_TOOLS.to_vec();
    if g.core.vault.can_ask(&agent) {
        tools.extend_from_slice(ASK_TOOLS);
    }
    let ctx = CallerCtx { agent: agent.clone(), cwd: config::home().to_string_lossy().to_string(), hop: 0, parent: None };
    let handle = |mut item: Value| {
        let g = g.clone();
        let (ctx, tools, agent) = (ctx.clone(), tools.clone(), agent.clone());
        async move {
            // Listing sessions stays in the bot's own neutral room: no peeking at a workspace's topics.
            if item["method"] == "tools/call" && matches!(item["params"]["name"].as_str(), Some("mux_sessions") | Some("mux_brief")) {
                if let Some(a) = item["params"]["arguments"].as_object_mut() {
                    a.remove("room");
                }
            }
            if item["method"] == "tools/call" && item["params"]["name"] == "mux_ask_peer" && tools.contains(&"mux_ask_peer") {
                // A remote bot can never force an arbitrary session id (only an authorized thread handle).
                // Keep any clean short product `room` hint so `decision.rs` / `route_product` can route
                // project tasks out of Inbox while keeping repo/diff read-only.
                if let Some(a) = item["params"]["arguments"].as_object_mut() {
                    a.remove("session");
                    let bad_room = a
                        .get("room")
                        .and_then(|v| v.as_str())
                        .is_some_and(|r| r.len() > 60 || r.contains('/') || r.contains('\\') || r.contains(".."));
                    if bad_room {
                        a.remove("room");
                    }
                }
                // The one exception: a thread handle AgentMux issued to this bot. It is checked before
                // the question budget and the guard, so an invalid one is refused outright and costs nothing.
                let handle_ok = match item["params"]["arguments"].get("thread") {
                    None | Some(Value::Null) => true,
                    Some(Value::String(h)) if !h.trim().is_empty() => crate::handles::verify(&g.core.vault, h, &agent).is_ok(),
                    Some(_) => false,
                };
                if !handle_ok {
                    let id = item.get("id").cloned().unwrap_or(Value::Null);
                    return Some(json!({"jsonrpc": "2.0", "id": id, "result": {"isError": true,
                        "content": [{"type": "text", "text": "invalid_thread_handle: this thread handle was not issued to you"}]}}));
                }
                if !g.ask_allowed(&agent) {
                    let id = item.get("id").cloned().unwrap_or(Value::Null);
                    return Some(json!({"jsonrpc": "2.0", "id": id, "result": {"isError": true,
                        "content": [{"type": "text", "text": format!("question limit reached ({MAX_ASKS_PER_HOUR} per hour); try again later")}]}}));
                }
                // The guard (optional): screen a cloud bot's question before a local agent reads it.
                let q = item["params"]["arguments"]["question"].as_str().unwrap_or("").to_string();
                if let Some(blocked) = g.guard_blocks(&agent, &q).await {
                    let id = item.get("id").cloned().unwrap_or(Value::Null);
                    return Some(json!({"jsonrpc": "2.0", "id": id, "result": {"isError": true, "content": [{"type": "text", "text": blocked}]}}));
                }
            }
            mcp::handle_scoped(&g.core, &ctx, item, Some(&tools)).await
        }
    };
    match req {
        Value::Array(items) => {
            let mut out = vec![];
            for item in items {
                if let Some(r) = handle(item).await {
                    out.push(r);
                }
            }
            if out.is_empty() { StatusCode::ACCEPTED.into_response() } else { Json(Value::Array(out)).into_response() }
        }
        item => match handle(item).await {
            Some(r) => Json(r).into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        },
    }
}

fn new_token() -> String {
    format!("agmx_{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// The hostname `cloudflared tunnel route dns` reports, e.g. "Added CNAME mux.example.com which
/// will route to this tunnel" or "mux.example.com is already configured to route to your tunnel".
pub fn routed_hostname(log: &str) -> Option<String> {
    for line in log.lines() {
        if let Some(rest) = line.split("Added CNAME ").nth(1) {
            return rest.split_whitespace().next().map(|h| h.trim_end_matches('.').to_lowercase());
        }
        if let Some(i) = line.find(" is already configured to route to your tunnel") {
            return line[..i].split_whitespace().last().map(|h| h.trim_end_matches('.').to_lowercase());
        }
    }
    None
}

/// A bare DNS hostname with at least one dot (no scheme, path or port).
fn valid_hostname(raw: &str) -> Result<String> {
    let h = raw.trim().trim_end_matches('.').to_lowercase();
    let ok = h.len() <= 253
        && h.contains('.')
        && h.split('.').all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    if !ok {
        bail!("enter a hostname like mux.example.com (no https:// or path)");
    }
    Ok(h)
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The public https URL in one line of tunnel output, if there is one.
pub fn find_public_url(provider: &str, line: &str) -> Option<String> {
    if provider == "ngrok" {
        let v: Value = serde_json::from_str(line).ok()?;
        if v["msg"] == "started tunnel" {
            let u = v["url"].as_str()?;
            return u.starts_with("https://").then(|| u.trim_end_matches('/').to_string());
        }
        return None;
    }
    let start = line.find("https://")?;
    let rest = &line[start..];
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == ':' || c == '/' || c == '.' || c == '-')).unwrap_or(rest.len());
    let url = &rest[..end];
    (url.ends_with(".trycloudflare.com") && url != "https://api.trycloudflare.com").then(|| url.to_string())
}

/// Does this log line mean the provider refused our credentials (so retrying won't help)?
pub fn auth_failure(provider: &str, line: &str) -> bool {
    let l = line.to_lowercase();
    if provider == "ngrok" {
        return ["err_ngrok_105", "err_ngrok_107", "err_ngrok_4018", "authtoken you specified", "authentication failed", "invalid authtoken"].iter().any(|p| l.contains(p));
    }
    l.contains("unauthorized")
        || l.contains("invalid tunnel secret")
        || (l.contains("cert.pem") && (l.contains("not found") || l.contains("no such file") || l.contains("expired") || l.contains("cannot determine")))
        || l.contains("cannot determine default origin certificate")
        || (l.contains("credentials") && (l.contains("unmarshal") || l.contains("invalid") || l.contains("no such file") || l.contains("not found") || l.contains("couldn't read")))
}

/// A line worth showing the user if the tunnel fails to come up.
fn notable_error(provider: &str, line: &str) -> Option<String> {
    if provider == "ngrok" {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            let e = v["err"].as_str().filter(|e| !e.is_empty() && *e != "<nil>")?;
            return Some(e.lines().next().unwrap_or(e).chars().take(300).collect());
        }
        return line.contains("ERR_NGROK").then(|| line.chars().take(300).collect());
    }
    (line.contains(" ERR ") || line.contains("failed")).then(|| line.chars().take(300).collect())
}

/// Who is listening on the gateway port, if anyone.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortHolder {
    pub pid: u32,
    pub path: String,
    pub agentmux: bool,
    /// This very process holds the port.
    pub is_self: bool,
}

pub fn port_holder() -> Option<PortHolder> {
    let out = std::process::Command::new("lsof")
        .args(["-nP", &format!("-iTCP:{}", port()), "-sTCP:LISTEN", "-Fp"])
        .output()
        .ok()?;
    let pid: u32 = String::from_utf8_lossy(&out.stdout).lines().find_map(|l| l.strip_prefix('p')?.parse().ok())?;
    let ps = std::process::Command::new("ps").args(["-o", "comm=", "-p", &pid.to_string()]).output().ok()?;
    let path = String::from_utf8_lossy(&ps.stdout).trim().to_string();
    let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    Some(PortHolder { pid, is_self: pid == std::process::id(), agentmux: matches!(name.as_str(), "agentmux" | "agentmux-app" | "agentmux-cli"), path })
}

#[cfg(test)]
mod token_tests {
    use super::*;

    /// A first issue that fails leaves nothing behind; then eight Gateways rotate one bot's token at
    /// once: they take turns under the OS lock, the last token reported is the only valid one, and
    /// any that couldn't get the lock say why. The binding never disagrees with the stored token.
    #[test]
    fn concurrent_rotations_never_report_a_dead_token() {
        let dir = std::env::temp_dir().join(format!("agentmux-token-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: the only test in this crate that touches secrets or these variables.
        unsafe {
            std::env::set_var("AGENTMUX_HOME", dir.join("home"));
            // First a store that can't be written (its folder doesn't exist).
            std::env::set_var("AGENTMUX_SECRETS_FILE", dir.join("missing").join("secrets.json"));
        }
        let vault = Arc::new(crate::vault::Vault::open_at(&dir.join("vault.db"), &dir.join("threads")).unwrap());
        let core = Core::with_vault(vault);
        let bot = core.vault.add_bot("Racer").unwrap();
        // A failed first issue (the secret can't be written) rolls back to no binding at all, not an
        // empty one, so a retry works. Rotation goes straight to the write, so this exercises it.
        let e = Gateway::new(core.clone()).rotate_token(&bot).unwrap_err();
        assert!(e.to_string().contains("could not store"), "{e}");
        assert_eq!(core.vault.setting(&format!("bot.{bot}.token_bind")).unwrap(), None);
        unsafe { std::env::set_var("AGENTMUX_SECRETS_FILE", dir.join("secrets.json")) };
        Gateway::new(core.clone()).token(&bot).unwrap();
        // The lock lives in the AgentMux home given, not the real one.
        assert!(dir.join("home/run").join(format!("token-{}.lock", bot.replace(':', "_"))).exists());
        let results: Vec<Result<String>> = (0..8)
            .map(|_| {
                let (c, b) = (core.clone(), bot.clone());
                std::thread::spawn(move || Gateway::new(c).rotate_token(&b))
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect();
        let final_token = Gateway::new(core.clone()).token(&bot).unwrap();
        let ok: Vec<&String> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
        assert!(!ok.is_empty());
        assert!(ok.contains(&&final_token), "the valid token is one a rotation returned");
        for r in &results {
            if let Err(e) = r {
                assert!(e.to_string().contains("same time") || e.to_string().contains("in progress"), "{e}");
            }
        }
        let g = Gateway::new(core.clone());
        for t in &ok {
            assert_eq!(g.identify(t).is_some(), **t == final_token, "only the last reported token works");
        }

        // A process that can't read the bound token (another process's store) is told so; showing
        // the token never silently replaces it.
        let bound = core.vault.setting(&format!("bot.{bot}.token_bind")).unwrap();
        unsafe { std::env::set_var("AGENTMUX_SECRETS_FILE", dir.join("other-process.json")) };
        let e = Gateway::new(core.clone()).token(&bot).unwrap_err();
        assert!(e.to_string().contains("can read"), "{e}");
        assert_eq!(core.vault.setting(&format!("bot.{bot}.token_bind")).unwrap(), bound, "binding untouched");
        unsafe { std::env::set_var("AGENTMUX_SECRETS_FILE", dir.join("secrets.json")) };
        assert_eq!(Gateway::new(core.clone()).token(&bot).unwrap(), final_token);

        // Eight first lookups of a new bot at once: one token, the same for all.
        let twin = core.vault.add_bot("Twin").unwrap();
        let firsts: Vec<String> = (0..8)
            .map(|_| {
                let (c, b) = (core.clone(), twin.clone());
                std::thread::spawn(move || Gateway::new(c).token(&b).unwrap())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect();
        assert!(firsts.iter().all(|t| *t == firsts[0]), "{firsts:?}");

        // Removed and re-added before a delayed cleanup runs: the cleanup (scoped to the removed
        // registration) leaves the new bot's token alone.
        let phoenix = core.vault.add_bot("Phoenix").unwrap();
        Gateway::new(core.clone()).token(&phoenix).unwrap();
        let removed = core.vault.remove_bot(&phoenix).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(core.vault.add_bot("Phoenix").unwrap(), phoenix);
        let fresh = Gateway::new(core.clone()).token(&phoenix).unwrap();
        Gateway::new(core.clone()).forget(&phoenix, &removed).unwrap();
        assert!(Gateway::new(core.clone()).identify(&fresh).is_some(), "the replacement's token survives a late cleanup");

        // A registered bot whose registration start is missing gets no history (fails closed).
        core.vault.del_setting(&format!("bot.{twin}.since")).unwrap();
        assert_eq!(core.vault.agent_since(&twin).unwrap(), "~");
        assert_eq!(core.vault.agent_since("grok").unwrap(), "", "the fixed bot has no registration boundary");
    }
}

/// The latest "your cloudflared is outdated" warning seen: (current, latest).
static OUTDATED: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

/// Note cloudflared's "Your version X is outdated. We recommend upgrading it to Y" warning.
pub fn note_outdated(line: &str) {
    if let (Some(a), Some(b)) = (line.find("Your version "), line.find(" is outdated")) {
        let current = line[a + "Your version ".len()..b].trim().to_string();
        let latest = line.find("upgrading it to ").map(|i| line[i + "upgrading it to ".len()..].trim().trim_end_matches('.').to_string()).unwrap_or_default();
        if !current.is_empty() {
            *OUTDATED.lock().unwrap() = Some((current, latest));
        }
    }
}

/// How this Mac's cloudflared is upgraded: (description, command). A Homebrew install (its real path
/// is in a Cellar) with `brew upgrade cloudflared`; anything else with `cloudflared update`.
fn cloudflared_upgrade_via() -> (&'static str, Vec<String>) {
    let bin = wakers::find_bin("cloudflared");
    let real = bin.as_ref().and_then(|b| std::fs::canonicalize(b).ok());
    let brew = wakers::find_bin("brew").or_else(|| ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"].iter().map(std::path::PathBuf::from).find(|p| p.is_file()));
    match (real.filter(|r| r.to_string_lossy().contains("/Cellar/")), brew) {
        (Some(_), Some(brew)) => ("brew upgrade cloudflared", vec![brew.to_string_lossy().to_string(), "upgrade".into(), "cloudflared".into()]),
        _ => ("cloudflared update", vec![bin.map(|b| b.to_string_lossy().to_string()).unwrap_or_else(|| "cloudflared".into()), "update".into()]),
    }
}
