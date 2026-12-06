//! Provider plugins. One file per agent; `all()` is the registry the rest of the core iterates.
//!
//! To add a provider: implement [`Provider`] in a new file here, add it to [`builtin`], and add a
//! test. No other core file needs a `match agent` arm. For simple CLI agents, a TOML manifest in
//! `~/.agentmux/providers/` does the same without any Rust (see `manifest.rs`).

use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub mod chat_hook;
pub mod claude_code;
pub mod claude_desktop;
pub mod codex;
pub mod cursor;
pub mod deepseek;
pub mod gemini;
pub mod grok;
pub mod hermes;
pub mod kimi;
pub mod manifest;
pub mod minimax;
pub mod nous;
pub mod opencode;
pub mod openrouter;
pub mod zai;

/// How a provider shows up in the UI and in `mux_contacts`.
#[derive(Clone, Debug)]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub color: String,
    /// One line on how it connects, e.g. "MCP stdio · ~/.cursor/mcp.json".
    pub hint: String,
}

/// What a provider can do. The core and the UI branch on these, never on provider ids.
#[derive(Clone, Debug)]
pub struct Capabilities {
    /// Many named instances (`<family>:<slug>`), each with its own identity by default.
    pub multi_instance: bool,
    /// Reachable over the HTTP gateway with a bearer token and a small tool set.
    pub remote_access: bool,
    /// How a question wakes it: "cli" (headless run), "webhook" or "inbox" (it polls `mux_inbox`).
    pub wake: &'static str,
    /// Has a context hook that injects AgentMux updates into its own chat.
    pub context_hook: bool,
    /// Default connection method for this family ("cli" | "isolated_cli" | "oauth" | "webhook" | "inbox").
    pub default_connection: &'static str,
    /// Connection methods supported by this provider family.
    pub supported_connections: &'static [&'static str],
}

pub struct WakeRequest<'a> {
    pub prompt: &'a str,
    pub workspace: &'a str,
    pub allow_edits: bool,
    pub ticket: &'a str,
    /// A session id AgentMux chose for this run ("" = the adapter decides), so it can resume the
    /// same session for the thread's next question (`resume.rs`).
    pub session: &'a str,
    /// Optional per-task / per-plan model override (e.g. "gpt-5", "sonnet-4-thinking", "o3").
    pub model: Option<&'a str>,
}

/// A headless command that answers a ticket on stdout.
pub struct WakeSpec {
    pub bin: PathBuf,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiProtocol {
    OpenAiChat,
    AnthropicMessages,
}

#[derive(Clone, Debug)]
pub enum ApiAuth {
    Bearer(String),
    Header { name: String, value: String },
}

/// Specification for running a direct HTTP API / Subscription provider through `api_runner`.
#[derive(Clone, Debug)]
pub struct ApiSpec {
    pub protocol: ApiProtocol,
    pub base_url: String,
    pub auth: ApiAuth,
    pub model: String,
    pub reasoning_effort: Option<String>,
    pub extra_headers: Vec<(String, String)>,
}

/// One quota or usage window for a provider (5h rolling session, 7d weekly, per-model scope, monthly spend, etc.).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindow {
    pub id: String,
    pub label: String,
    /// "5h" | "hourly" | "daily" | "weekly" | "monthly" | "custom"
    pub period: String,
    pub used_percent: Option<f64>,
    pub used_amount: Option<f64>,
    pub limit_amount: Option<f64>,
    pub unit: Option<String>,
    pub resets_at: Option<String>,
    pub scope: Option<String>,
}

/// Local AgentMux run telemetry aggregated from `am_run`.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalUsageStats {
    pub runs_today: i64,
    pub runs_7d: i64,
    pub runs_30d: i64,
    pub input_tokens: i64,
    pub cached_tokens: i64,
    pub output_tokens: i64,
    pub total_cost_usd: f64,
}

/// Normalized usage & quota report for one provider profile (`claude`, `claude:work`, `chatgpt`, etc.).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsage {
    pub agent: String,
    pub provider_name: String,
    pub plan_type: Option<String>,
    /// "ok" | "stale" | "unavailable" | "unsupported"
    pub status: String,
    /// "api" | "cli" | "local_only"
    pub source: String,
    pub fetched_at: String,
    pub note: Option<String>,
    pub windows: Vec<UsageWindow>,
    pub local: LocalUsageStats,
}

/// Live connectivity & readiness status for one provider profile (`cursor`, `claude`, `grok`, etc.).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderHealth {
    pub agent: String,
    /// "online" | "waiting" | "offline" | "auth_error" | "not_installed" | "not_configured" | "inbox_only"
    pub status: String,
    /// True when the provider can accept and process messages right now.
    pub reachable: bool,
    pub detail: String,
    pub checked_at: String,
    pub latency_ms: u64,
    pub open_tickets: i64,
    pub waiting_ticket: Option<String>,
    pub waiting_secs: Option<i64>,
}

pub trait Provider: Send + Sync {
    fn info(&self) -> ProviderInfo;
    fn caps(&self) -> Capabilities;
    /// (installed, detail) for the connect screen.
    fn detect(&self) -> (bool, String);
    /// Is AgentMux registered as an MCP server in this agent?
    fn configured(&self) -> bool;
    /// Register AgentMux. `link` is the stable `~/.agentmux/bin/agentmux` path.
    fn install(&self, link: &Path) -> Result<String>;
    fn uninstall(&self) -> Result<String>;
    /// The headless command to wake it, or None if it is woken another way.
    fn wake(&self, _req: &WakeRequest) -> Option<WakeSpec> {
        None
    }
    /// Direct HTTP API spec for `wake == "api"` providers (`api_runner.rs`).
    fn api_spec(
        &self,
        _vault: &crate::vault::Vault,
        _profile_id: &str,
        _model_override: Option<&str>,
    ) -> Option<ApiSpec> {
        None
    }
    /// Does a wake with `allow_edits: false` actually stop it editing (a CLI flag, not just the
    /// prompt)? The built-in adapters all pass a plan / read-only / ask mode. A custom manifest
    /// does only when it declares `read_only_args`.
    fn enforces_read_only(&self) -> bool {
        true
    }
    /// Provider-specific switches, e.g. `("hook", true)`. Returns a status line.
    fn set_option(&self, name: &str, _on: bool) -> Result<String> {
        bail!("{} has no option '{name}'", self.info().name)
    }
    /// Current values of the switches `set_option` accepts.
    fn options(&self) -> Value {
        json!({})
    }
    /// Fetch live subscription quotas + local telemetry for `profile_id` (e.g. `claude` or `claude:work`).
    fn fetch_usage<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderUsage> + Send + 'a>> {
        let info = self.info();
        let agent = profile_id.to_string();
        let local = vault.agent_usage_stats(&agent).unwrap_or_default();
        Box::pin(async move {
            ProviderUsage {
                agent,
                provider_name: info.name,
                plan_type: None,
                status: "unsupported".into(),
                source: "local_only".into(),
                fetched_at: chrono::Utc::now().to_rfc3339(),
                note: Some("Live remote quota API is not supported for this provider; showing AgentMux local run stats.".into()),
                windows: Vec::new(),
                local,
            }
        })
    }
    /// Live health/connectivity probe for `profile_id` (checks binary/app, MCP registration, and auth/readiness).
    fn ping<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let info = self.info();
        let caps = self.caps();
        let (installed, detail) = self.detect();
        let configured = self.configured();
        let method = family_connection_method(vault, profile_id);
        let agent = profile_id.to_string();
        Box::pin(async move {
            let (status, reachable, msg) = if method == "oauth" && crate::auth::load_oauth_token(&agent).is_some() {
                ("online", true, format!("{} OAuth connected", info.name))
            } else if !installed {
                ("not_installed", false, detail)
            } else if !configured && method == "cli" {
                ("not_configured", false, format!("Register AgentMux MCP in {}", info.name))
            } else if caps.wake == "inbox" || method == "inbox" {
                ("inbox_only", true, "Polls AgentMux inbox when active".into())
            } else {
                ("online", true, detail)
            };
            ProviderHealth {
                agent,
                status: status.into(),
                reachable,
                detail: msg,
                checked_at: chrono::Utc::now().to_rfc3339(),
                latency_ms: 0,
                open_tickets: 0,
                waiting_ticket: None,
                waiting_secs: None,
            }
        })
    }
}

pub(crate) async fn run_ping_cmd(
    bin: &Path,
    args: &[&str],
    extra_env: &[(String, String)],
) -> std::result::Result<(bool, Option<i32>, String), String> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .env("PATH", crate::wakers::spawn_path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let child = cmd.spawn().map_err(|e| format!("failed to launch {}: {e}", bin.display()))?;
    let out = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait_with_output())
        .await
        .map_err(|_| format!("{} timed out after 5s", bin.display()))?
        .map_err(|e| format!("{} failed: {e}", bin.display()))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let combined = crate::wakers::strip_ansi(format!("{stdout}\n{stderr}").trim());
    Ok((out.status.success(), out.status.code(), combined))
}

const HEALTH_CACHE_TTL_SECS: i64 = 30;

fn apply_waiting_overlay(vault: &crate::vault::Vault, mut h: ProviderHealth) -> ProviderHealth {
    if let Ok(open) = vault.open_tickets_for(&h.agent) {
        h.open_tickets = open.len() as i64;
        if let Some((tid, created_at)) = open.first() {
            h.waiting_ticket = Some(tid.clone());
            if let Ok(ts) = chrono::DateTime::parse_from_rfc3339(created_at) {
                let secs = chrono::Utc::now()
                    .signed_duration_since(ts.with_timezone(&chrono::Utc))
                    .num_seconds()
                    .max(0);
                h.waiting_secs = Some(secs);
            }
            if h.reachable {
                h.status = "waiting".into();
            }
        } else {
            h.waiting_ticket = None;
            h.waiting_secs = None;
        }
    }
    h
}

/// Check live health (`Provider::ping`) for `profile_id` (30s SQLite cache + live waiting-ticket overlay).
pub async fn ping_health(vault: &crate::vault::Vault, profile_id: &str, refresh: bool) -> Result<ProviderHealth> {
    let p = get(profile_id).ok_or_else(|| anyhow::anyhow!("unknown provider '{profile_id}'"))?;
    if !refresh {
        if let Ok(Some((cached, checked_at))) = vault.cached_health(profile_id) {
            if let Ok(ts) = chrono::DateTime::parse_from_rfc3339(&checked_at) {
                let age = chrono::Utc::now().signed_duration_since(ts.with_timezone(&chrono::Utc)).num_seconds();
                if age >= 0 && age < HEALTH_CACHE_TTL_SECS {
                    return Ok(apply_waiting_overlay(vault, cached));
                }
            }
        }
    }
    let t0 = std::time::Instant::now();
    let mut h = p.ping(vault, profile_id).await;
    if h.latency_ms == 0 {
        h.latency_ms = t0.elapsed().as_millis() as u64;
    }
    let _ = vault.save_cached_health(profile_id, &h);
    Ok(apply_waiting_overlay(vault, h))
}

/// Run a list of borrowed futures concurrently without requiring `'static`.
fn join_all_pin<'a, T: Send + 'a>(
    mut futs: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<T>> + Send + 'a>> {
    Box::pin(async move {
        match futs.len() {
            0 => vec![],
            1 => vec![futs.pop().unwrap().await],
            n => {
                let right = futs.split_off(n / 2);
                let (mut a, b) = tokio::join!(join_all_pin(futs), join_all_pin(right));
                a.extend(b);
                a
            }
        }
    })
}

/// Check live health across all providers/profiles in Vault (plus built-in providers) concurrently.
pub async fn ping_all_health(vault: &crate::vault::Vault, refresh: bool) -> Result<Vec<ProviderHealth>> {
    let mut ids: Vec<String> = Vec::new();
    if let Ok(ps) = vault.providers() {
        for v in ps {
            if let Some(id) = v["id"].as_str() {
                if get(id).is_some() && !ids.iter().any(|x| x == id) {
                    ids.push(id.to_string());
                }
            }
        }
    }
    for p in all() {
        let id = p.info().id;
        if !ids.iter().any(|x| x == &id) {
            ids.push(id);
        }
    }
    let futs: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = Result<ProviderHealth>> + Send + '_>>> = ids
        .into_iter()
        .map(|id| {
            let fut: std::pin::Pin<Box<dyn std::future::Future<Output = Result<ProviderHealth>> + Send + '_>> =
                Box::pin(async move { ping_health(vault, &id, refresh).await });
            fut
        })
        .collect();
    let results = join_all_pin(futs).await;
    Ok(results.into_iter().flatten().collect())
}

pub(crate) fn usage_http_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().timeout(std::time::Duration::from_secs(10)).build()?)
}

pub(crate) fn unix_secs_to_rfc3339(secs: i64) -> Option<String> {
    chrono::DateTime::<chrono::Utc>::from_timestamp(secs, 0).map(|dt| dt.to_rfc3339())
}

pub(crate) fn unix_ms_to_rfc3339(ms: i64) -> Option<String> {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms).map(|dt| dt.to_rfc3339())
}

pub(crate) fn profile_home_dir(vault: &crate::vault::Vault, profile_id: &str) -> Option<PathBuf> {
    vault
        .providers()
        .ok()?
        .into_iter()
        .find(|p| p["id"].as_str() == Some(profile_id))
        .and_then(|p| p["profileDir"].as_str().map(PathBuf::from))
        .filter(|p| !p.as_os_str().is_empty())
}

pub(crate) fn skip_keychain() -> bool {
    std::env::var("AGENTMUX_SKIP_KEYCHAIN").ok().as_deref() == Some("1")
}

const USAGE_CACHE_TTL_SECS: i64 = 60;

/// Fetch usage for a single profile (`claude`, `claude:work`, `chatgpt`, etc.) with 60s SQLite cache.
pub async fn get_usage(vault: &crate::vault::Vault, profile_id: &str, refresh: bool) -> Result<ProviderUsage> {
    let p = get(profile_id).ok_or_else(|| anyhow::anyhow!("unknown provider '{profile_id}'"))?;
    let cached = vault.cached_usage(profile_id).ok().flatten();
    if !refresh {
        if let Some((u, fetched_at)) = &cached {
            if let Ok(ts) = chrono::DateTime::parse_from_rfc3339(fetched_at) {
                let age = chrono::Utc::now().signed_duration_since(ts.with_timezone(&chrono::Utc)).num_seconds();
                if age >= 0 && age < USAGE_CACHE_TTL_SECS {
                    return Ok(u.clone());
                }
            }
        }
    }
    let fresh = p.fetch_usage(vault, profile_id).await;
    if fresh.status == "unavailable" {
        if let Some((mut prev, _)) = cached {
            prev.status = "stale".into();
            prev.local = fresh.local;
            if prev.note.is_none() {
                prev.note = fresh.note;
            }
            return Ok(prev);
        }
    }
    let _ = vault.save_cached_usage(profile_id, &fresh);
    Ok(fresh)
}

/// Fetch usage across all active profiles known in Vault (plus built-in providers).
pub async fn get_all_usage(vault: &crate::vault::Vault, refresh: bool) -> Result<Vec<ProviderUsage>> {
    let mut ids: Vec<String> = Vec::new();
    if let Ok(ps) = vault.providers() {
        for v in ps {
            if let Some(id) = v["id"].as_str() {
                if get(id).is_some() && !ids.iter().any(|x| x == id) {
                    ids.push(id.to_string());
                }
            }
        }
    }
    for p in all() {
        let id = p.info().id;
        if !ids.iter().any(|x| x == &id) {
            ids.push(id);
        }
    }
    let futs: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = Result<ProviderUsage>> + Send + '_>>> = ids
        .into_iter()
        .map(|id| {
            let fut: std::pin::Pin<Box<dyn std::future::Future<Output = Result<ProviderUsage>> + Send + '_>> =
                Box::pin(async move { get_usage(vault, &id, refresh).await });
            fut
        })
        .collect();
    let results = join_all_pin(futs).await;
    Ok(results.into_iter().flatten().collect())
}

pub fn builtin() -> Vec<Arc<dyn Provider>> {
    vec![
        Arc::new(cursor::Cursor),
        Arc::new(grok::Grok),
        Arc::new(claude_code::ClaudeCode),
        Arc::new(codex::Codex),
        Arc::new(gemini::Gemini),
        Arc::new(hermes::Hermes),
        Arc::new(nous::Nous),
        Arc::new(deepseek::DeepSeek),
        Arc::new(minimax::MiniMax),
        Arc::new(openrouter::OpenRouter),
        Arc::new(zai::Zai),
        Arc::new(kimi::Kimi),
        Arc::new(claude_desktop::ClaudeDesktop),
        Arc::new(opencode::OpenCode),
    ]
}

/// Built-ins first, then manifests from `~/.agentmux/providers/`.
pub fn all() -> Vec<Arc<dyn Provider>> {
    let mut v = builtin();
    for m in manifest::load_all() {
        if !v.iter().any(|p| p.info().id == m.info().id) {
            v.push(m);
        }
    }
    v
}

/// Base family id for any profile (`grok:ops` -> `grok`, `claude:work` -> `claude`).
pub fn family_of(id: &str) -> &str {
    id.split(':').next().unwrap_or(id)
}

/// The provider adapter for an id (`claude:work` -> `claude`, `grok:ops` -> `grok`).
pub fn get(id: &str) -> Option<Arc<dyn Provider>> {
    let base = family_of(id);
    let sub = id.contains(':');
    all().into_iter().find(|p| {
        let pid = p.info().id;
        let c = p.caps();
        pid == id
            || (sub
                && pid == base
                && (c.multi_instance
                    || c.supported_connections
                        .iter()
                        .any(|m| matches!(*m, "oauth" | "isolated_cli" | "webhook" | "api_key"))))
    })
}

pub fn is_known(id: &str) -> bool {
    get(id).is_some_and(|p| p.info().id == id)
}

pub fn display_name(id: &str) -> String {
    get(id).map(|p| p.info().name).unwrap_or_else(|| id.to_string())
}

pub fn multi_instance(id: &str) -> bool {
    get(id).is_some_and(|p| p.caps().multi_instance)
}

pub fn remote_access(id: &str) -> bool {
    get(id).is_some_and(|p| p.caps().remote_access)
}

pub fn family_connection_method(vault: &crate::vault::Vault, family: &str) -> String {
    let base = family_of(family);
    if let Ok(Some(m)) = vault.setting(&format!("provider.{base}.connection_method")) {
        let m = m.trim().to_string();
        if !m.is_empty() {
            return m;
        }
    }
    get(base)
        .map(|p| p.caps().default_connection.to_string())
        .unwrap_or_else(|| "cli".into())
}

pub fn family_supports_additional_profiles(p: &dyn Provider) -> bool {
    let caps = p.caps();
    caps.multi_instance
        || caps
            .supported_connections
            .iter()
            .any(|m| matches!(*m, "oauth" | "isolated_cli" | "webhook" | "api_key"))
}

pub fn supports_multi_profile(vault: &crate::vault::Vault, family: &str) -> bool {
    let base = family_of(family);
    let Some(p) = get(base) else { return false };
    let caps = p.caps();
    if !family_supports_additional_profiles(p.as_ref()) {
        return false;
    }
    match vault.setting(&format!("provider.{base}.multi_profile")).ok().flatten().as_deref() {
        Some("1") | Some("on") | Some("true") => true,
        Some("0") | Some("off") | Some("false") => false,
        _ => caps.multi_instance,
    }
}

pub fn set_family_connection_method(vault: &crate::vault::Vault, family: &str, method: &str) -> Result<()> {
    let base = family_of(family);
    let p = get(base).ok_or_else(|| anyhow::anyhow!("unknown provider '{family}'"))?;
    if !p.caps().supported_connections.contains(&method) {
        bail!(
            "'{}' does not support connection method '{}' (supported: {})",
            base,
            method,
            p.caps().supported_connections.join(", ")
        );
    }
    vault.set_setting(&format!("provider.{base}.connection_method"), method)?;
    vault.set_provider_connection(base, method)?;
    Ok(())
}

pub fn set_family_multi_profile(vault: &crate::vault::Vault, family: &str, on: bool) -> Result<()> {
    let base = family_of(family);
    let p = get(base).ok_or_else(|| anyhow::anyhow!("unknown provider '{family}'"))?;
    if on && !family_supports_additional_profiles(p.as_ref()) {
        bail!("{} does not support multiple profiles (only supports {})", p.info().name, p.caps().supported_connections.join(", "));
    }
    vault.set_setting(&format!("provider.{base}.multi_profile"), if on { "1" } else { "0" })
}

/// UI/CLI view of every provider: info, capabilities and live detection.
pub fn describe(p: &dyn Provider) -> Value {
    let i = p.info();
    let c = p.caps();
    let (installed, detail) = p.detect();
    json!({
        "agent": i.id, "name": i.name, "color": i.color, "hint": i.hint,
        "installed": installed, "detail": detail, "configured": p.configured(),
        "multiInstance": c.multi_instance, "remoteAccess": c.remote_access,
        "wake": c.wake, "contextHook": c.context_hook,
        "defaultConnection": c.default_connection,
        "supportedConnections": c.supported_connections,
        "options": p.options(),
    })
}

/// Static view (no shelling out) used where detection would be too slow.
pub fn catalog() -> Vec<Value> {
    all()
        .iter()
        .map(|p| {
            let i = p.info();
            let c = p.caps();
            json!({"id": i.id, "name": i.name, "color": i.color, "hint": i.hint,
                   "multiInstance": c.multi_instance, "remoteAccess": c.remote_access,
                   "wake": c.wake, "contextHook": c.context_hook,
                   "defaultConnection": c.default_connection,
                   "supportedConnections": c.supported_connections})
        })
        .collect()
}

pub(crate) fn json_merge_server(path: &Path, key_path: &str, entry: Value, what: &str) -> Result<String> {
    use crate::vault::atomic_write;
    use anyhow::Context;
    let mut cfg: Value = if path.exists() {
        let raw = std::fs::read_to_string(path)?;
        let bak = path.with_extension("json.agentmux.bak");
        if !bak.exists() {
            atomic_write(&bak, &raw)?; // 0600; the original may contain tokens
        }
        serde_json::from_str(&raw).with_context(|| format!("{} is not valid JSON; refusing to edit", path.display()))?
    } else {
        std::fs::create_dir_all(path.parent().unwrap())?;
        json!({})
    };
    let mut cur = &mut cfg;
    for k in key_path.split('.') {
        if !cur[k].is_object() {
            cur[k] = json!({});
        }
        cur = &mut cur[k];
    }
    *cur = entry;
    atomic_write(path, &serde_json::to_string_pretty(&cfg)?)?;
    Ok(format!("Added 'agentmux' to {} (backup: *.agentmux.bak). {what}", path.display()))
}

pub(crate) fn json_remove_server(path: &Path, key_path: &str) -> Result<()> {
    let mut cfg: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let mut parts: Vec<&str> = key_path.split('.').collect();
    let last = parts.pop().unwrap_or("agentmux");
    let mut cur = &mut cfg;
    for k in parts {
        cur = &mut cur[k];
    }
    if let Some(m) = cur.as_object_mut() {
        m.remove(last);
    }
    crate::vault::atomic_write(path, &serde_json::to_string_pretty(&cfg)?)
}

fn push_model(list: &mut Vec<Value>, id: &str, label: &str) {
    let id = id.trim();
    if id.is_empty() || list.iter().any(|x| x["id"] == id) {
        return;
    }
    let lbl = if label.trim().is_empty() { id } else { label.trim() };
    list.push(json!({"id": id, "label": lbl}));
}

fn title_case_effort(s: &str) -> String {
    match s.to_lowercase().as_str() {
        "xhigh" => "Extra High".into(),
        "none" => "None".into(),
        "minimal" => "Minimal".into(),
        "low" => "Low".into(),
        "medium" => "Medium".into(),
        "high" => "High".into(),
        "max" => "Max".into(),
        "ultra" => "Ultra".into(),
        other => {
            let mut c = other.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

const CURSOR_EFFORTS: &[(&str, &str)] = &[
    ("-extra-high-fast", "Extra High Fast"),
    ("-extra-high", "Extra High"),
    ("-xhigh-fast", "Extra High Fast"),
    ("-xhigh", "Extra High"),
    ("-high-thinking", "High Thinking"),
    ("-max-thinking", "Max Thinking"),
    ("-high-fast", "High Fast"),
    ("-high", "High"),
    ("-medium-fast", "Medium Fast"),
    ("-medium", "Medium"),
    ("-low-fast", "Low Fast"),
    ("-low", "Low"),
    ("-max-fast", "Max Fast"),
    ("-max", "Max"),
    ("-minimal", "Minimal"),
    ("-none-fast", "None Fast"),
    ("-none", "None"),
    ("-fast", "Fast"),
];

fn split_cursor_effort(id: &str) -> (&str, Option<(&'static str, &'static str)>) {
    for &(sfx, lbl) in CURSOR_EFFORTS {
        if let Some(base) = id.strip_suffix(sfx) {
            if !base.is_empty() {
                return (base, Some((sfx.trim_start_matches('-'), lbl)));
            }
        }
    }
    (id, None)
}

fn clean_cursor_base_label(label: &str, effort_lbl: &str) -> String {
    let mut s = label.trim().to_string();
    for pat in [effort_lbl, "Extra High", "High", "Medium", "Low", "Max", "Minimal", "None", "Fast"] {
        if let Some(rest) = s.strip_suffix(pat) {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                s = trimmed.to_string();
            }
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn group_cursor_models(raw: Vec<Value>) -> Vec<Value> {
    use std::collections::HashMap;
    let mut order: Vec<String> = vec![];
    // base_id -> (first_full_id, first_label, Vec<(effort_id, effort_label, full_id)>)
    let mut groups: HashMap<String, (String, String, Vec<(String, String, String)>)> = HashMap::new();

    for m in raw {
        let id = m["id"].as_str().unwrap_or("").to_string();
        let label = m["label"].as_str().unwrap_or(&id).to_string();
        let (base, eff) = split_cursor_effort(&id);
        let entry = groups.entry(base.to_string()).or_insert_with(|| {
            order.push(base.to_string());
            let clean_lbl = eff.map(|(_, el)| clean_cursor_base_label(&label, el)).unwrap_or_else(|| label.clone());
            (id.clone(), clean_lbl, vec![])
        });
        if let Some((eid, elbl)) = eff {
            if !entry.2.iter().any(|x| x.0 == eid) {
                entry.2.push((eid.to_string(), elbl.to_string(), id));
            }
        } else {
            // Exact base model id exists alongside variants: expose it as "Standard" level if variants exist.
            if !entry.2.iter().any(|x| x.0 == "standard") {
                entry.2.insert(0, ("standard".to_string(), "Standard".to_string(), id));
            }
        }
    }

    let mut out = vec![];
    for base in order {
        let Some((first_id, base_lbl, levels)) = groups.remove(&base) else { continue };
        if levels.len() >= 2 {
            let default_lvl = levels
                .iter()
                .find(|(eid, _, _)| eid == "medium" || eid == "high" || eid == "standard")
                .or_else(|| levels.first())
                .map(|(eid, _, _)| eid.clone());
            let lvl_json: Vec<Value> = levels
                .into_iter()
                .map(|(eid, elbl, full)| json!({"id": eid, "label": elbl, "modelId": full}))
                .collect();
            out.push(json!({
                "id": base,
                "label": base_lbl,
                "defaultReasoningLevel": default_lvl,
                "reasoningLevels": lvl_json,
            }));
        } else if let Some((_, _, full)) = levels.into_iter().next() {
            out.push(json!({"id": full, "label": first_id}));
            let _ = out.pop();
            out.push(json!({"id": full, "label": if base_lbl.is_empty() { full.clone() } else { base_lbl }}));
        } else {
            out.push(json!({"id": first_id, "label": base_lbl}));
        }
    }
    out
}

fn read_cursor_models() -> (Vec<Value>, Option<String>, &'static str, Option<String>) {
    let mut models = vec![];
    let mut default_model: Option<String> = None;
    let mut source = "preset";
    let mut note: Option<String> = None;

    // 1. Live `cursor-agent models` if logged in.
    if let Some(bin) = cursor::binary() {
        if let Ok(out) = std::process::Command::new(&bin)
            .arg("models")
            .env("PATH", crate::wakers::spawn_path())
            .stdin(std::process::Stdio::null())
            .output()
        {
            if out.status.success() {
                let raw = crate::wakers::strip_ansi(&String::from_utf8_lossy(&out.stdout));
                for line in raw.lines() {
                    let l = line.trim();
                    if l.is_empty() || l.starts_with("Available") || l.starts_with("Tip:") || l.starts_with("Loading") {
                        continue;
                    }
                    if let Some((id, label)) = l.split_once(" - ") {
                        let clean_id = id.trim().trim_start_matches(['*', '•', '-', ' ']).trim();
                        let clean_lbl = label.trim().trim_end_matches("(default)").trim_end_matches("(current)").trim();
                        if l.contains("(current)") || l.contains("(default)") {
                            default_model.get_or_insert_with(|| clean_id.to_string());
                        }
                        if !clean_id.is_empty() && !clean_id.contains(' ') {
                            push_model(&mut models, clean_id, clean_lbl);
                        }
                    } else {
                        let tok = l.split_whitespace().next().unwrap_or("");
                        if !tok.is_empty() && tok.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '[' | ']')) {
                            push_model(&mut models, tok, tok);
                        }
                    }
                }
                if !models.is_empty() {
                    source = "live";
                }
            } else {
                let err = crate::wakers::strip_ansi(&String::from_utf8_lossy(&out.stderr));
                if crate::wakers::is_signed_out(&err) || err.to_lowercase().contains("authentication required") {
                    note = Some("Sign in with `cursor-agent login` to fetch all live Cursor models.".into());
                }
            }
        }
    }

    // 2. Merge ~/.cursor/cli-config.json (selectedModel + modelSelectionHistory + modelParameters).
    let cfg_path = dirs::home_dir().unwrap_or_default().join(".cursor/cli-config.json");
    if let Ok(raw) = std::fs::read_to_string(cfg_path) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(id) = v["selectedModel"]["modelId"].as_str().or_else(|| v["model"]["modelId"].as_str()) {
                let lbl = v["model"]["displayName"].as_str().unwrap_or(id);
                default_model.get_or_insert_with(|| id.to_string());
                push_model(&mut models, id, lbl);
                if source == "preset" {
                    source = "cache";
                }
            }
            if let Some(arr) = v["modelSelectionHistory"].as_array() {
                for item in arr {
                    if let Some(id) = item.as_str() {
                        push_model(&mut models, id, id);
                        if source == "preset" {
                            source = "cache";
                        }
                    }
                }
            }
            if let Some(obj) = v["modelParameters"].as_object() {
                for k in obj.keys() {
                    if k != "default" {
                        push_model(&mut models, k, k);
                    }
                }
            }
        }
    }

    // 3. Always ensure curated defaults are available.
    for (id, lbl) in [
        ("auto", "Auto (Cursor default)"),
        ("sonnet-4-thinking", "Claude Sonnet 4 Thinking"),
        ("sonnet-4", "Claude Sonnet 4"),
        ("opus-4", "Claude Opus 4"),
        ("gpt-5", "GPT-5"),
    ] {
        push_model(&mut models, id, lbl);
    }

    (group_cursor_models(models), default_model, source, note)
}

fn read_codex_models() -> (Vec<Value>, Option<String>, &'static str, Option<String>) {
    let mut models = vec![];
    let mut default_model: Option<String> = None;
    let mut default_effort: Option<String> = None;
    let mut source = "preset";

    let home = std::env::var("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|_| dirs::home_dir().unwrap_or_default().join(".codex"));
    if let Ok(cfg) = std::fs::read_to_string(home.join("config.toml")) {
        if let Ok(tbl) = cfg.parse::<toml::Table>() {
            if let Some(m) = tbl.get("model").and_then(|v| v.as_str()) {
                default_model = Some(m.to_string());
            }
            if let Some(e) = tbl.get("model_reasoning_effort").and_then(|v| v.as_str()) {
                default_effort = Some(e.to_string());
            }
        }
    }
    if let Ok(raw) = std::fs::read_to_string(home.join("models_cache.json")) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(arr) = v["models"].as_array() {
                for m in arr {
                    if m["visibility"].as_str() == Some("hide") {
                        continue;
                    }
                    if let Some(slug) = m["slug"].as_str() {
                        let lbl = m["display_name"].as_str().unwrap_or(slug);
                        let def_lvl = m["default_reasoning_level"]
                            .as_str()
                            .map(String::from)
                            .or_else(|| (default_model.as_deref() == Some(slug)).then(|| default_effort.clone()).flatten());
                        let levels: Vec<Value> = m["supported_reasoning_levels"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|r| {
                                let eff = r["effort"].as_str()?.trim();
                                if eff.is_empty() {
                                    return None;
                                }
                                Some(json!({
                                    "id": eff,
                                    "label": title_case_effort(eff),
                                    "description": r["description"].as_str(),
                                    "modelId": format!("{slug}@{eff}"),
                                }))
                            })
                            .collect();
                        let mut item = json!({"id": slug, "label": lbl});
                        if !levels.is_empty() {
                            item["defaultReasoningLevel"] = json!(def_lvl);
                            item["reasoningLevels"] = json!(levels);
                        }
                        if !models.iter().any(|x: &Value| x["id"] == slug) {
                            models.push(item);
                        }
                        source = "cache";
                    }
                }
            }
        }
    }
    if let Some(dm) = &default_model {
        push_model(&mut models, dm, dm);
    }
    for (id, lbl) in [("gpt-5-codex", "GPT-5 Codex"), ("gpt-5", "GPT-5"), ("o3", "o3"), ("o4-mini", "o4-mini")] {
        push_model(&mut models, id, lbl);
    }
    (models, default_model, source, None)
}

fn gemini_thinking_levels(id: &str) -> (Vec<Value>, Option<&'static str>) {
    let low = id.to_lowercase();
    if low.contains("flash-lite") {
        return (vec![], None);
    }
    let mk = |eff: &str, lbl: &str| {
        json!({
            "id": eff,
            "label": lbl,
            "modelId": format!("{id}@{eff}"),
        })
    };
    if low.starts_with("gemini-2.5") {
        let mut lvls = vec![];
        if !low.contains("pro") {
            lvls.push(mk("off", "Off (0)"));
        }
        lvls.push(mk("low", "Low (2k)"));
        lvls.push(mk("medium", "Medium (8k)"));
        lvls.push(mk("high", "High (24k)"));
        lvls.push(mk("dynamic", "Dynamic"));
        return (lvls, Some("dynamic"));
    }
    (
        vec![
            mk("low", "Low"),
            mk("medium", "Medium"),
            mk("high", "High"),
        ],
        Some("high"),
    )
}

fn push_gemini_model(list: &mut Vec<Value>, id: &str, label: &str) {
    let id = id.trim();
    if id.is_empty() || list.iter().any(|x| x["id"] == id) {
        return;
    }
    let lbl = if label.trim().is_empty() { id } else { label.trim() };
    let (levels, def) = gemini_thinking_levels(id);
    let mut item = json!({"id": id, "label": lbl});
    if !levels.is_empty() {
        item["defaultReasoningLevel"] = json!(def);
        item["reasoningLevels"] = json!(levels);
    }
    list.push(item);
}

fn run_cmd_with_timeout(bin: &Path, args: &[&str], timeout: std::time::Duration) -> Option<String> {
    let mut child = std::process::Command::new(bin)
        .args(args)
        .env("PATH", crate::wakers::spawn_path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                if !st.success() {
                    return None;
                }
                let mut out = String::new();
                if let Some(mut stdout) = child.stdout.take() {
                    use std::io::Read;
                    let _ = stdout.read_to_string(&mut out);
                }
                return Some(out);
            }
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(_) => return None,
        }
    }
}

fn read_gemini_models() -> (Vec<Value>, Option<String>, &'static str, Option<String>) {
    static GEMINI_CACHE: std::sync::OnceLock<
        std::sync::Mutex<Option<(std::time::Instant, (Vec<Value>, Option<String>, &'static str, Option<String>))>>,
    > = std::sync::OnceLock::new();
    let cache = GEMINI_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Some((at, val)) = cache.lock().unwrap().as_ref() {
        if at.elapsed() < std::time::Duration::from_secs(300) {
            return val.clone();
        }
    }

    let mut models = vec![];
    let mut default_model: Option<String> = None;
    let mut source = "preset";

    // 1. Live `gemini --list-models` if installed (bounded to 6s so modals never stall).
    if let Some(bin) = crate::wakers::find_bin("gemini") {
        if let Some(stdout_raw) = run_cmd_with_timeout(&bin, &["--list-models"], std::time::Duration::from_secs(6)) {
            let raw = crate::wakers::strip_ansi(&stdout_raw);
            for line in raw.lines() {
                let trimmed = line.trim();
                // Model headers are non-indented lines like `gemini-3.1-pro-preview-customtools (gemini-3.1-pro-preview)`
                if line.starts_with(' ') || line.starts_with('\t') || trimmed.is_empty() || trimmed.starts_with("Available ") {
                    continue;
                }
                let id = trimmed.split_whitespace().next().unwrap_or("");
                if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')) {
                    continue;
                }
                let label = trimmed
                    .strip_prefix(id)
                    .map(str::trim)
                    .and_then(|rest| rest.strip_prefix('(').and_then(|s| s.strip_suffix(')')))
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id);
                push_gemini_model(&mut models, id, label);
                source = "live";
            }
        }
    }

    // 2. Read ~/.gemini/settings.json configured model (`model.name`).
    if let Ok(raw) = std::fs::read_to_string(gemini::settings_path()) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(name) = v["model"]["name"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                default_model = Some(name.to_string());
                push_gemini_model(&mut models, name, name);
                if source == "preset" {
                    source = "cache";
                }
            }
        }
    }

    // 3. Fallback presets if neither live CLI nor config yielded models.
    for (id, lbl) in [
        ("gemini-2.5-pro", "Gemini 2.5 Pro"),
        ("gemini-2.5-flash", "Gemini 2.5 Flash"),
        ("gemini-2.0-flash", "Gemini 2.0 Flash"),
    ] {
        push_gemini_model(&mut models, id, lbl);
    }

    let res = (models, default_model, source, None);
    *cache.lock().unwrap() = Some((std::time::Instant::now(), res.clone()));
    res
}

fn read_hermes_models() -> (Vec<Value>, Option<String>, &'static str, Option<String>) {
    let mut models: Vec<Value> = vec![];
    let mut default_model: Option<String> = None;
    let mut source = "preset";

    let reasoning_levels = |slug: &str| -> Vec<Value> {
        ["low", "medium", "high", "xhigh", "max", "ultra"]
            .iter()
            .map(|eff| {
                json!({
                    "id": eff,
                    "label": title_case_effort(eff),
                    "modelId": format!("{slug}@{eff}"),
                })
            })
            .collect()
    };
    let push_with_effort = |list: &mut Vec<Value>, id: &str, lbl: &str| {
        let id = id.trim();
        if id.is_empty() || list.iter().any(|x| x["id"] == id) {
            return;
        }
        let label = if lbl.trim().is_empty() { id } else { lbl.trim() };
        list.push(json!({
            "id": id,
            "label": label,
            "defaultReasoningLevel": "medium",
            "reasoningLevels": reasoning_levels(id),
        }));
    };

    if let Ok(raw) = std::fs::read_to_string(hermes::config_path()) {
        if let Ok(y) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&raw) {
            if let Some(m) = y
                .as_mapping()
                .and_then(|map| map.get(serde_yaml_ng::Value::String("model".into())))
                .and_then(|mv| mv.as_mapping())
                .and_then(|mm| mm.get(serde_yaml_ng::Value::String("default".into())))
                .and_then(|d| d.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                default_model = Some(m.to_string());
                push_with_effort(&mut models, m, m);
                source = "cache";
            }
        }
    }

    let cache_path = hermes::hermes_home().join("provider_models_cache.json");
    if let Ok(raw) = std::fs::read_to_string(cache_path) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(obj) = v.as_object() {
                for prov in ["nous", "anthropic", "openai-codex", "openrouter", "gemini"] {
                    if let Some(arr) = obj.get(prov).and_then(|p| p["models"].as_array()) {
                        for item in arr.iter().take(10) {
                            if let Some(id) = item["id"].as_str().or_else(|| item.as_str()) {
                                let lbl = item["name"].as_str().unwrap_or(id);
                                push_with_effort(&mut models, id, lbl);
                                source = "cache";
                            }
                        }
                    }
                }
            }
        }
    }

    for (id, lbl) in [
        ("anthropic/claude-sonnet-4.6", "Claude Sonnet 4.6 (Hermes)"),
        ("nousresearch/hermes-4-405b", "Hermes 4 405B"),
        ("openai/gpt-5.4", "GPT-5.4 (Hermes)"),
        ("google/gemini-2.5-pro", "Gemini 2.5 Pro (Hermes)"),
        ("deepseek/deepseek-r1", "DeepSeek R1 (Hermes)"),
    ] {
        push_with_effort(&mut models, id, lbl);
    }

    (models, default_model, source, None)
}

/// Dynamic list of selectable models for `agent` (live CLI / local cache / curated presets).
pub fn list_models(agent: &str) -> Value {
    let base = agent.split(':').next().unwrap_or(agent);
    match base {
        "cursor" => {
            let (models, default_model, source, note) = read_cursor_models();
            json!({"agent": agent, "supportsModel": true, "models": models, "defaultModel": default_model, "source": source, "note": note})
        }
        "chatgpt" => {
            let (models, default_model, source, note) = read_codex_models();
            json!({"agent": agent, "supportsModel": true, "models": models, "defaultModel": default_model, "source": source, "note": note})
        }
        "gemini" => {
            let (models, default_model, source, note) = read_gemini_models();
            json!({"agent": agent, "supportsModel": true, "models": models, "defaultModel": default_model, "source": source, "note": note})
        }
        "hermes" => {
            let (models, default_model, source, note) = read_hermes_models();
            json!({"agent": agent, "supportsModel": true, "models": models, "defaultModel": default_model, "source": source, "note": note})
        }
        "nous" => {
            let (models, default_model, source, note) = read_hermes_models();
            json!({"agent": agent, "supportsModel": true, "models": models, "defaultModel": default_model.or_else(|| Some("anthropic/claude-sonnet-4.6".into())), "source": source, "note": note})
        }
        "deepseek" => {
            let mut models = vec![];
            for (id, lbl) in [
                ("deepseek-chat", "DeepSeek V3 / Chat"),
                ("deepseek-reasoner", "DeepSeek R1 / Reasoner"),
            ] {
                push_model(&mut models, id, lbl);
            }
            json!({"agent": agent, "supportsModel": true, "models": models, "defaultModel": "deepseek-chat", "source": "preset", "note": null})
        }
        "minimax" => {
            let mut models = vec![];
            for (id, lbl) in [
                ("MiniMax-M2.5", "MiniMax M2.5"),
                ("MiniMax-M2.1", "MiniMax M2.1"),
                ("MiniMax-Text-01", "MiniMax Text 01"),
            ] {
                push_model(&mut models, id, lbl);
            }
            json!({"agent": agent, "supportsModel": true, "models": models, "defaultModel": "MiniMax-M2.5", "source": "preset", "note": null})
        }
        "openrouter" => {
            let mut models = vec![];
            for (id, lbl) in [
                ("anthropic/claude-sonnet-4.6", "Claude Sonnet 4.6"),
                ("openai/gpt-5.4", "GPT-5.4"),
                ("google/gemini-2.5-pro", "Gemini 2.5 Pro"),
                ("deepseek/deepseek-r1", "DeepSeek R1"),
                ("qwen/qwen3-coder", "Qwen3 Coder"),
            ] {
                push_model(&mut models, id, lbl);
            }
            json!({"agent": agent, "supportsModel": true, "models": models, "defaultModel": "anthropic/claude-sonnet-4.6", "source": "preset", "note": null})
        }
        "zai" => {
            let mut models = vec![];
            for (id, lbl) in [
                ("glm-5", "GLM-5"),
                ("glm-4.7", "GLM-4.7"),
                ("glm-4.5-air", "GLM-4.5 Air"),
            ] {
                push_model(&mut models, id, lbl);
            }
            json!({"agent": agent, "supportsModel": true, "models": models, "defaultModel": "glm-5", "source": "preset", "note": null})
        }
        "kimi" => {
            let mut models = vec![];
            for (id, lbl) in [
                ("kimi-for-coding", "Kimi For Coding"),
                ("kimi-k2.5", "Kimi K2.5"),
                ("kimi-k2-thinking", "Kimi K2 Thinking"),
                ("moonshot-v1-128k", "Moonshot v1 128k"),
            ] {
                push_model(&mut models, id, lbl);
            }
            json!({"agent": agent, "supportsModel": true, "models": models, "defaultModel": "kimi-for-coding", "source": "preset", "note": null})
        }
        "claude" => {
            let mut models = vec![];
            for (id, lbl) in [
                ("sonnet", "Claude Sonnet (alias)"),
                ("opus", "Claude Opus (alias)"),
                ("haiku", "Claude Haiku (alias)"),
                ("claude-sonnet-4-5", "Claude Sonnet 4.5"),
                ("claude-opus-4-1", "Claude Opus 4.1"),
            ] {
                push_model(&mut models, id, lbl);
            }
            json!({"agent": agent, "supportsModel": true, "models": models, "defaultModel": null, "source": "preset", "note": null})
        }
        _ => json!({
            "agent": agent,
            "supportsModel": false,
            "models": [],
            "defaultModel": null,
            "source": "none",
            "note": "This provider controls its own model inside its external chat/webhook."
        }),
    }
}
