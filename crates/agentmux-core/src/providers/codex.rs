use super::*;
use crate::wakers::{find_bin, spawn_path};
use std::process::Command;

/// ChatGPT / Codex. The id stays `chatgpt` so existing vaults and configs keep working.
pub struct Codex;

const BUNDLED: &str = "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex";

/// The Codex CLI: `AGENTMUX_CODEX_BIN` (tests, custom installs), else the one bundled with the
/// ChatGPT app, else `codex` on PATH.
pub fn binary() -> Option<PathBuf> {
    if let Some(b) = std::env::var_os("AGENTMUX_CODEX_BIN").map(PathBuf::from).filter(|b| b.is_file()) {
        return Some(b);
    }
    let p = PathBuf::from(BUNDLED);
    if p.is_file() { Some(p) } else { find_bin("codex") }
}

fn run(args: &[&str]) -> Result<String> {
    let bin = binary().ok_or_else(|| anyhow::anyhow!("chatgpt CLI not found"))?;
    let out = Command::new(&bin).args(args).env("PATH", spawn_path()).output()?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        bail!("{} {} failed: {}", bin.display(), args.join(" "), text.trim());
    }
    Ok(text.trim().to_string())
}

pub const AUTO_APPROVE_TOOLS: &[&str] = &[
    "mux_whoami",
    "mux_contacts",
    "mux_ask_peer",
    "mux_get_reply",
    "mux_reply",
    "mux_inbox",
    "mux_updates",
    "mux_brief",
    "mux_search",
    "mux_sessions",
    "mux_read_context",
    "mux_send_note",
    "mux_ask_all",
    "mux_attachment",
    "mux_approve",
    "mux_dispatch_job",
    "mux_rename_room",
    "mux_rename_session",
    "mux_create_room",
    "mux_use_room",
    "mux_list_rooms",
    "mux_post",
    "mux_publish_context",
    "mux_system_status",
    "mux_activity",
    "mux_memory_status",
    "mux_remember",
    "mux_memories",
    "mux_forget",
    "mux_engines_status",
    "mux_engines_configure",
    "mux_models",
    "mux_usage",
    "mux_ping",
    "mux_ui_guide",
    "mux_settings_get",
    "mux_settings_set",
];

pub(crate) fn tool_approval_args() -> Vec<String> {
    let mut out = Vec::with_capacity(AUTO_APPROVE_TOOLS.len() * 2);
    for t in AUTO_APPROVE_TOOLS {
        out.push("-c".to_string());
        out.push(format!("mcp_servers.agentmux.tools.{t}.approval_mode=\"approve\""));
    }
    out
}

pub(crate) fn split_model_effort(raw: &str) -> (&str, Option<&str>) {
    match raw.split_once('@') {
        Some((m, e)) if !m.trim().is_empty() && !e.trim().is_empty() => (m.trim(), Some(e.trim())),
        _ => (raw.trim(), None),
    }
}

impl Provider for Codex {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: "chatgpt".into(), name: "ChatGPT".into(), color: "#10A37F".into(), hint: "MCP stdio · ~/.codex/config.toml".into() }
    }
    fn caps(&self) -> Capabilities {
        Capabilities {
            multi_instance: false,
            remote_access: false,
            wake: "cli",
            context_hook: false,
            default_connection: "cli",
            supported_connections: &["cli", "isolated_cli", "oauth"],
        }
    }
    fn detect(&self) -> (bool, String) {
        match binary() {
            Some(b) => (true, b.display().to_string()),
            None => (false, "chatgpt CLI not found".into()),
        }
    }
    /// Read the config instead of `codex mcp list`, which may launch the servers to check them.
    fn configured(&self) -> bool {
        let home = std::env::var("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|_| dirs::home_dir().unwrap_or_default().join(".codex"));
        std::fs::read_to_string(home.join("config.toml"))
            .ok()
            .and_then(|s| s.parse::<toml::Table>().ok())
            .is_some_and(|t| t.get("mcp_servers").and_then(|m| m.get("agentmux")).is_some())
    }
    fn install(&self, link: &Path) -> Result<String> {
        let l = link.to_string_lossy().to_string();
        let _ = run(&["mcp", "remove", "agentmux"]);
        run(&["mcp", "add", "agentmux", "--", &l, "mcp", "--agent", "chatgpt"])?;
        Ok("Registered 'agentmux' with ChatGPT/Codex (~/.codex/config.toml). Restart the ChatGPT app to load it.".into())
    }
    fn uninstall(&self) -> Result<String> {
        run(&["mcp", "remove", "agentmux"])
    }
    fn wake(&self, r: &WakeRequest) -> Option<WakeSpec> {
        let s = |x: &str| x.to_string();
        let mut args = vec![
            s("exec"),
            s("-s"),
            s(if r.allow_edits { "workspace-write" } else { "read-only" }),
            s("--skip-git-repo-check"),
            s("--ephemeral"),
        ];
        args.extend(tool_approval_args());
        if let Some(raw_m) = r.model.map(str::trim).filter(|m| !m.is_empty()) {
            let (base_m, effort) = split_model_effort(raw_m);
            args.extend([s("-m"), s(base_m)]);
            if let Some(eff) = effort {
                args.extend([s("-c"), format!("model_reasoning_effort=\"{eff}\"")]);
            }
        }
        if !r.workspace.trim().is_empty() {
            args.extend([s("-C"), s(r.workspace)]);
        }
        args.push(s(r.prompt));
        Some(WakeSpec { bin: binary()?, args })
    }
    fn fetch_usage<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderUsage> + Send + 'a>> {
        let pid = profile_id.to_string();
        Box::pin(async move { fetch_codex_usage(vault, &pid).await })
    }
    fn ping<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let pid = profile_id.to_string();
        let configured = self.configured();
        let method = family_connection_method(vault, &pid);
        Box::pin(async move { ping_codex(vault, &pid, configured, &method).await })
    }
}

async fn ping_codex(vault: &crate::vault::Vault, profile_id: &str, configured: bool, method: &str) -> ProviderHealth {
    let t0 = std::time::Instant::now();
    let finish = |status: &str, reachable: bool, detail: String| ProviderHealth {
        agent: profile_id.to_string(),
        status: status.into(),
        reachable,
        detail,
        checked_at: chrono::Utc::now().to_rfc3339(),
        latency_ms: t0.elapsed().as_millis() as u64,
        open_tickets: 0,
        waiting_ticket: None,
        waiting_secs: None,
    };
    if method == "oauth" && crate::auth::load_oauth_token(profile_id).is_some() {
        return finish("online", true, "ChatGPT OAuth token configured".into());
    }
    let Some(bin) = binary() else {
        return finish("not_installed", false, "ChatGPT / codex CLI not found".into());
    };
    let env = crate::auth::profile_env(vault, profile_id);
    match run_ping_cmd(&bin, &["login", "status"], &env).await {
        Ok((true, _, out)) => {
            let lower = out.to_lowercase();
            if lower.contains("not logged in") || lower.contains("logged out") {
                finish("auth_error", false, out)
            } else if method == "cli" && !configured {
                finish("not_configured", true, "Codex CLI ready, but AgentMux MCP is not registered in ~/.codex/config.toml".into())
            } else {
                let line = out.lines().next().unwrap_or("Codex CLI ready").trim().to_string();
                finish("online", true, if line.is_empty() { "Codex CLI ready".into() } else { line })
            }
        }
        Ok((false, _, out)) => {
            let lower = out.to_lowercase();
            let st = if lower.contains("not logged") || lower.contains("auth") || lower.contains("login") {
                "auth_error"
            } else {
                "offline"
            };
            finish(st, false, if out.is_empty() { "codex login status failed".into() } else { out })
        }
        Err(e) => finish("offline", false, e),
    }
}

fn codex_home_for(vault: &crate::vault::Vault, profile_id: &str) -> PathBuf {
    if let Some(dir) = profile_home_dir(vault, profile_id) {
        return dir;
    }
    std::env::var("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| dirs::home_dir().unwrap_or_default().join(".codex"))
}

fn read_codex_credentials(vault: &crate::vault::Vault, profile_id: &str) -> (Option<String>, Option<String>, bool) {
    if let Some(tok) = crate::auth::load_oauth_token(profile_id) {
        return (Some(tok.access_token), None, false);
    }
    let home = codex_home_for(vault, profile_id);
    let auth_path = std::env::var("AGENTMUX_CODEX_AUTH")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home.join("auth.json"));
    if let Ok(raw) = std::fs::read_to_string(auth_path) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            let access = v["tokens"]["access_token"]
                .as_str()
                .or_else(|| v["access_token"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let account = v["tokens"]["account_id"]
                .as_str()
                .or_else(|| v["account_id"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let api_key_mode = access.is_none()
                && (v["OPENAI_API_KEY"].as_str().is_some_and(|s| !s.trim().is_empty())
                    || v["auth_mode"].as_str() == Some("apikey"));
            return (access, account, api_key_mode);
        }
    }
    (None, None, false)
}

fn window_from_wham(id: &str, label: &str, w: &Value) -> Option<UsageWindow> {
    if !w.is_object() {
        return None;
    }
    let used_percent = w["used_percent"].as_f64();
    let secs = w["limit_window_seconds"].as_i64().unwrap_or(0);
    let period = if secs >= 86400 * 5 {
        "weekly"
    } else if secs >= 14400 && secs <= 21600 {
        "5h"
    } else if secs >= 86400 {
        "daily"
    } else if id.contains("secondary") {
        "weekly"
    } else {
        "5h"
    };
    let resets_at = w["reset_at"]
        .as_i64()
        .and_then(unix_secs_to_rfc3339)
        .or_else(|| w["resets_at"].as_str().map(String::from));
    Some(UsageWindow {
        id: id.into(),
        label: label.into(),
        period: period.into(),
        used_percent,
        used_amount: None,
        limit_amount: None,
        unit: Some("%".into()),
        resets_at,
        scope: None,
    })
}

pub(crate) fn parse_wham_usage(agent: &str, v: &Value, local: LocalUsageStats, source: &str) -> ProviderUsage {
    let mut windows = Vec::new();
    let rl = if v["rate_limit"].is_object() { &v["rate_limit"] } else { v };
    if let Some(w) = window_from_wham("primary", "5-hour session", &rl["primary_window"]) {
        windows.push(w);
    }
    if let Some(w) = window_from_wham("secondary", "7-day weekly", &rl["secondary_window"]) {
        windows.push(w);
    }
    if v["code_review_rate_limit"].is_object() {
        if let Some(mut w) = window_from_wham("code_review", "Code review", &v["code_review_rate_limit"]["primary_window"]) {
            w.scope = Some("Code Review".into());
            windows.push(w);
        }
    }
    if let Some(arr) = v["additional_rate_limits"].as_array() {
        for (i, item) in arr.iter().enumerate() {
            let name = item["limit_name"].as_str().unwrap_or("Additional");
            if let Some(mut w) = window_from_wham(&format!("extra_{i}_primary"), name, &item["rate_limit"]["primary_window"]) {
                w.scope = Some(name.to_string());
                windows.push(w);
            }
            if let Some(mut w) = window_from_wham(&format!("extra_{i}_secondary"), &format!("{name} weekly"), &item["rate_limit"]["secondary_window"]) {
                w.scope = Some(name.to_string());
                windows.push(w);
            }
        }
    }
    if v["credits"]["has_credits"].as_bool() == Some(true) {
        if let Some(bal) = v["credits"]["balance"].as_f64().or_else(|| v["credits"]["balance"].as_str().and_then(|s| s.parse().ok())) {
            windows.push(UsageWindow {
                id: "credits".into(),
                label: "Credits balance".into(),
                period: "custom".into(),
                used_percent: None,
                used_amount: Some(bal),
                limit_amount: None,
                unit: Some("USD".into()),
                resets_at: None,
                scope: None,
            });
        }
    }
    ProviderUsage {
        agent: agent.into(),
        provider_name: "ChatGPT".into(),
        plan_type: v["plan_type"].as_str().map(String::from),
        status: if windows.is_empty() { "unavailable" } else { "ok" }.into(),
        source: source.into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: None,
        windows,
        local,
    }
}

fn read_session_rate_limits(home: &Path) -> Option<Value> {
    let sessions = home.join("sessions");
    if !sessions.is_dir() {
        return None;
    }
    let mut stack = vec![sessions];
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|e| e == "jsonl") {
                if let Ok(m) = entry.metadata().and_then(|m| m.modified()) {
                    files.push((m, p));
                }
            }
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in files.into_iter().take(5) {
        let Ok(raw) = std::fs::read_to_string(&path) else { continue };
        for line in raw.lines().rev() {
            if !line.contains("rate_limits") {
                continue;
            }
            if let Ok(ev) = serde_json::from_str::<Value>(line) {
                let rl = if ev["payload"]["rate_limits"].is_object() {
                    &ev["payload"]["rate_limits"]
                } else if ev["rate_limits"].is_object() {
                    &ev["rate_limits"]
                } else {
                    continue;
                };
                return Some(json!({
                    "plan_type": rl["plan_type"],
                    "rate_limit": {
                        "primary_window": rl["primary"],
                        "secondary_window": rl["secondary"],
                    },
                    "credits": rl["credits"],
                }));
            }
        }
    }
    None
}

async fn fetch_codex_usage(vault: &crate::vault::Vault, profile_id: &str) -> ProviderUsage {
    let local = vault.agent_usage_stats(profile_id).unwrap_or_default();
    let home = codex_home_for(vault, profile_id);
    let (token, account_id, api_key_mode) = read_codex_credentials(vault, profile_id);
    if api_key_mode {
        return ProviderUsage {
            agent: profile_id.into(),
            provider_name: "ChatGPT".into(),
            plan_type: Some("api_key".into()),
            status: "unsupported".into(),
            source: "local_only".into(),
            fetched_at: chrono::Utc::now().to_rfc3339(),
            note: Some("Configured with an OpenAI API key; 5-hour and weekly ChatGPT subscription limits only apply to ChatGPT OAuth sessions.".into()),
            windows: Vec::new(),
            local,
        };
    }
    if let Some(tok) = token {
        let url = std::env::var("AGENTMUX_CODEX_USAGE_URL")
            .unwrap_or_else(|_| "https://chatgpt.com/backend-api/wham/usage".into());
        if let Ok(client) = usage_http_client() {
            let mut req = client
                .get(&url)
                .bearer_auth(&tok)
                .header("User-Agent", "codex-cli/1.0");
            if let Some(acct) = account_id.as_deref() {
                req = req.header("ChatGPT-Account-Id", acct);
            }
            if let Ok(resp) = req.send().await {
                if resp.status().is_success() {
                    if let Ok(body) = resp.json::<Value>().await {
                        return parse_wham_usage(profile_id, &body, local, "api");
                    }
                }
            }
        }
    }
    if let Some(session_rl) = read_session_rate_limits(&home) {
        let mut u = parse_wham_usage(profile_id, &session_rl, local, "cli");
        u.note = Some("Showing last rate-limit snapshot from local Codex session logs.".into());
        return u;
    }
    ProviderUsage {
        agent: profile_id.into(),
        provider_name: "ChatGPT".into(),
        plan_type: None,
        status: "unavailable".into(),
        source: "local_only".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: Some("No active ChatGPT/Codex OAuth session or local rate-limit snapshot found; showing AgentMux local run stats.".into()),
        windows: Vec::new(),
        local,
    }
}
