use super::*;
use crate::wakers::{find_bin, spawn_path};
use std::process::Command;

/// Claude Code. Besides the MCP server it installs a context hook (see `hook.rs` in the CLI) that
/// tells Claude, each time the user sends a message, what other agents have answered meanwhile.
pub struct ClaudeCode;

fn binary() -> Option<PathBuf> {
    find_bin("claude")
}

fn run(args: &[&str]) -> Result<String> {
    let bin = binary().ok_or_else(|| anyhow::anyhow!("claude CLI not found"))?;
    let out = Command::new(&bin).args(args).env("PATH", spawn_path()).output()?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        bail!("{} {} failed: {}", bin.display(), args.join(" "), text.trim());
    }
    Ok(text.trim().to_string())
}

/// `~/.claude/settings.json`; `AGENTMUX_CLAUDE_SETTINGS` overrides it (tests).
pub fn settings_path() -> PathBuf {
    if let Ok(p) = std::env::var("AGENTMUX_CLAUDE_SETTINGS") {
        return PathBuf::from(p);
    }
    dirs::home_dir().unwrap_or_default().join(".claude/settings.json")
}

const EVENTS: &[&str] = &["UserPromptSubmit", "SessionStart"];

/// Claude Code's hook wiring.
pub const HOOK: chat_hook::HookSpec = chat_hook::HookSpec { agent: "claude", events: EVENTS, start_event: "SessionStart", mark: "hook claude-code", named: false };

pub use chat_hook::HookEvent;

/// Add (or, with `link = None`, remove) our entries in Claude Code's settings.
pub fn edit_hooks(path: &Path, link: Option<&Path>) -> Result<()> {
    chat_hook::edit_hooks(&HOOK, path, link)
}

pub fn hook_enabled() -> bool {
    chat_hook::hook_enabled(&HOOK, &settings_path())
}

/// Run by `agentmux hook claude-code`: remember the chat, return what to add to it.
pub fn on_hook(vault: &crate::Vault, ev: &HookEvent) -> Result<Option<String>> {
    chat_hook::on_hook(&HOOK, vault, ev)
}

/// What's new for Claude, as text for its chat.
pub fn hook_context(vault: &crate::Vault) -> Result<Option<String>> {
    chat_hook::updates_text(vault, "claude")
}

impl Provider for ClaudeCode {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: "claude".into(), name: "Claude Code".into(), color: "#D97757".into(), hint: "MCP stdio · claude mcp add".into() }
    }
    fn caps(&self) -> Capabilities {
        Capabilities {
            multi_instance: false,
            remote_access: false,
            wake: "cli",
            context_hook: true,
            default_connection: "cli",
            supported_connections: &["cli", "isolated_cli", "oauth"],
        }
    }
    fn detect(&self) -> (bool, String) {
        match binary() {
            Some(b) => (true, b.display().to_string()),
            None => (false, "claude CLI not found".into()),
        }
    }
    /// Read `~/.claude.json` instead of `claude mcp list`: that command health-checks every MCP
    /// server by launching it, which is slow and would start AgentMux shims as a side effect.
    fn configured(&self) -> bool {
        let path = std::env::var("AGENTMUX_CLAUDE_JSON").map(PathBuf::from).unwrap_or_else(|_| dirs::home_dir().unwrap_or_default().join(".claude.json"));
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .is_some_and(|v| v["mcpServers"]["agentmux"].is_object())
    }
    fn install(&self, link: &Path) -> Result<String> {
        let l = link.to_string_lossy().to_string();
        let _ = run(&["mcp", "remove", "agentmux", "--scope", "user"]);
        run(&["mcp", "add", "--scope", "user", "agentmux", "--", &l, "mcp", "--agent", "claude"])?;
        let hook = match edit_hooks(&settings_path(), Some(link)) {
            Ok(()) => " The context hook is on: Claude is told what's new each time you send a message.",
            Err(_) => " (Could not add the context hook to ~/.claude/settings.json.)",
        };
        Ok(format!("Registered 'agentmux' with Claude Code (user scope). New Claude sessions will see it.{hook}"))
    }
    fn uninstall(&self) -> Result<String> {
        let _ = edit_hooks(&settings_path(), None);
        run(&["mcp", "remove", "agentmux", "--scope", "user"])
    }
    fn wake(&self, r: &WakeRequest) -> Option<WakeSpec> {
        let s = |x: &str| x.to_string();
        let mut args = vec![s("-p"), s(r.prompt), s("--permission-mode"), s(if r.allow_edits { "acceptEdits" } else { "plan" })];
        if let Some(m) = r.model.map(str::trim).filter(|m| !m.is_empty()) {
            let (base_m, eff) = crate::providers::gemini::split_model_thinking(m);
            if !base_m.is_empty() {
                args.extend([s("--model"), s(base_m)]);
            }
            if let Some(e) = eff {
                args.extend([s("--effort"), s(e)]);
            }
        }
        Some(WakeSpec {
            bin: binary()?,
            args,
        })
    }
    fn set_option(&self, name: &str, on: bool) -> Result<String> {
        if name != "hook" {
            bail!("Claude Code has no option '{name}'");
        }
        if on {
            edit_hooks(&settings_path(), Some(&crate::config::bin_link()))?;
            Ok("Claude Code will be told what's new each time you send a message.".into())
        } else {
            edit_hooks(&settings_path(), None)?;
            Ok("Context hook removed from ~/.claude/settings.json.".into())
        }
    }
    fn options(&self) -> Value {
        json!({"hook": hook_enabled()})
    }
    fn fetch_usage<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderUsage> + Send + 'a>> {
        let pid = profile_id.to_string();
        Box::pin(async move { fetch_claude_usage(vault, &pid).await })
    }
    fn ping<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let pid = profile_id.to_string();
        let configured = self.configured();
        let method = family_connection_method(vault, &pid);
        Box::pin(async move { ping_claude(vault, &pid, configured, &method).await })
    }
}

async fn ping_claude(vault: &crate::vault::Vault, profile_id: &str, configured: bool, method: &str) -> ProviderHealth {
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
        return finish("online", true, "Claude OAuth token configured".into());
    }
    let Some(bin) = binary() else {
        return finish("not_installed", false, "claude CLI not found".into());
    };
    let env = crate::auth::profile_env(vault, profile_id);
    match run_ping_cmd(&bin, &["auth", "status"], &env).await {
        Ok((ok, _, out)) => {
            if let Ok(v) = serde_json::from_str::<Value>(&out) {
                if v["loggedIn"].as_bool() == Some(false) {
                    return finish(
                        "auth_error",
                        false,
                        "Claude Code is not logged in / subscription removed — run `claude auth login`".into(),
                    );
                }
                if v["loggedIn"].as_bool() == Some(true) {
                    let kind = v["authMethod"].as_str().unwrap_or("oauth");
                    if method == "cli" && !configured {
                        return finish("not_configured", true, format!("Claude Code logged in ({kind}), but MCP not registered in ~/.claude.json"));
                    }
                    return finish("online", true, format!("Claude Code logged in ({kind})"));
                }
            }
            let lower = out.to_lowercase();
            if lower.contains("failed to authenticate")
                || lower.contains("oauth session expired")
                || lower.contains("not logged in")
            {
                finish("auth_error", false, out)
            } else if ok {
                if method == "cli" && !configured {
                    finish("not_configured", true, "Claude Code CLI ready, but MCP not registered in ~/.claude.json".into())
                } else {
                    finish("online", true, "Claude Code CLI ready".into())
                }
            } else {
                finish("offline", false, if out.is_empty() { "claude auth status failed".into() } else { out })
            }
        }
        Err(e) => finish("offline", false, e),
    }
}

fn claude_home_for(vault: &crate::vault::Vault, profile_id: &str) -> PathBuf {
    if let Some(dir) = profile_home_dir(vault, profile_id) {
        return dir;
    }
    std::env::var("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| dirs::home_dir().unwrap_or_default().join(".claude"))
}

fn read_claude_credentials(vault: &crate::vault::Vault, profile_id: &str) -> (Option<String>, Option<String>) {
    if let Some(tok) = crate::auth::load_oauth_token(profile_id) {
        return (Some(tok.access_token), None);
    }
    let home = claude_home_for(vault, profile_id);
    let cred_path = std::env::var("AGENTMUX_CLAUDE_CREDENTIALS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home.join(".credentials.json"));
    let parse_blob = |raw: &str| -> (Option<String>, Option<String>) {
        if let Ok(v) = serde_json::from_str::<Value>(raw) {
            let oauth = if v["claudeAiOauth"].is_object() { &v["claudeAiOauth"] } else { &v };
            let tok = oauth["accessToken"]
                .as_str()
                .or_else(|| oauth["access_token"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let sub = oauth["subscriptionType"]
                .as_str()
                .or_else(|| oauth["rateLimitTier"].as_str())
                .map(String::from);
            return (tok, sub);
        }
        (None, None)
    };
    if let Ok(raw) = std::fs::read_to_string(&cred_path) {
        let parsed = parse_blob(&raw);
        if parsed.0.is_some() {
            return parsed;
        }
    }
    #[cfg(target_os = "macos")]
    if !skip_keychain() && !profile_id.contains(':') && std::env::var_os("AGENTMUX_CLAUDE_CREDENTIALS").is_none() {
        if let Ok(out) = Command::new("security")
            .args(["find-generic-password", "-s", "Claude Code-credentials", "-w"])
            .output()
        {
            if out.status.success() {
                let raw = String::from_utf8_lossy(&out.stdout);
                let parsed = parse_blob(raw.trim());
                if parsed.0.is_some() {
                    return parsed;
                }
            }
        }
    }
    (None, None)
}

pub(crate) fn parse_claude_usage(
    agent: &str,
    v: &Value,
    plan_hint: Option<String>,
    local: LocalUsageStats,
) -> ProviderUsage {
    let mut windows = Vec::new();
    let push_win = |windows: &mut Vec<UsageWindow>, id: &str, label: &str, period: &str, obj: &Value, scope: Option<String>| {
        if let Some(util) = obj["utilization"].as_f64() {
            windows.push(UsageWindow {
                id: id.into(),
                label: label.into(),
                period: period.into(),
                used_percent: Some(util),
                used_amount: None,
                limit_amount: None,
                unit: Some("%".into()),
                resets_at: obj["resets_at"].as_str().map(String::from),
                scope,
            });
        }
    };
    push_win(&mut windows, "five_hour", "5-hour session", "5h", &v["five_hour"], None);
    push_win(&mut windows, "seven_day", "7-day weekly (all models)", "weekly", &v["seven_day"], None);
    push_win(&mut windows, "seven_day_sonnet", "Weekly · Sonnet", "weekly", &v["seven_day_sonnet"], Some("Sonnet".into()));
    push_win(&mut windows, "seven_day_opus", "Weekly · Opus", "weekly", &v["seven_day_opus"], Some("Opus".into()));
    if let Some(arr) = v["limits"].as_array() {
        for (i, item) in arr.iter().enumerate() {
            let scope_name = item["scope"]["model"]["display_name"]
                .as_str()
                .or_else(|| item["scope"]["model"]["id"].as_str())
                .or_else(|| item["name"].as_str())
                .unwrap_or("Model")
                .to_string();
            let period_raw = item["window"].as_str().unwrap_or("weekly");
            let period = if period_raw.contains("5") { "5h" } else { "weekly" };
            let id = format!("limit_{i}");
            push_win(
                &mut windows,
                &id,
                &format!("Weekly · {scope_name}"),
                period,
                item,
                Some(scope_name),
            );
        }
    }
    if v["extra_usage"]["is_enabled"].as_bool() == Some(true) {
        let used = v["extra_usage"]["used_credits"].as_f64();
        let limit = v["extra_usage"]["monthly_limit"].as_f64();
        let util = v["extra_usage"]["utilization"].as_f64().or_else(|| {
            match (used, limit) {
                (Some(u), Some(l)) if l > 0.0 => Some((u / l) * 100.0),
                _ => None,
            }
        });
        windows.push(UsageWindow {
            id: "extra_usage".into(),
            label: "Extra overage (monthly)".into(),
            period: "monthly".into(),
            used_percent: util,
            used_amount: used.map(|c| c / 100.0),
            limit_amount: limit.map(|c| c / 100.0),
            unit: Some("USD".into()),
            resets_at: v["extra_usage"]["resets_at"].as_str().map(String::from),
            scope: None,
        });
    }
    ProviderUsage {
        agent: agent.into(),
        provider_name: "Claude Code".into(),
        plan_type: plan_hint,
        status: if windows.is_empty() { "unavailable" } else { "ok" }.into(),
        source: "api".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: None,
        windows,
        local,
    }
}

fn read_claude_stats_cache(home: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(home.join("stats-cache.json")).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let sessions = v["totalSessions"].as_i64().unwrap_or(0);
    let msgs = v["totalMessages"].as_i64().unwrap_or(0);
    if sessions == 0 && msgs == 0 {
        return None;
    }
    Some(format!(
        "Claude OAuth token not active; local stats-cache.json shows {sessions} sessions and {msgs} messages."
    ))
}

async fn fetch_claude_usage(vault: &crate::vault::Vault, profile_id: &str) -> ProviderUsage {
    let local = vault.agent_usage_stats(profile_id).unwrap_or_default();
    let home = claude_home_for(vault, profile_id);
    let (token, plan_hint) = read_claude_credentials(vault, profile_id);
    if let Some(tok) = token {
        let url = std::env::var("AGENTMUX_CLAUDE_USAGE_URL")
            .unwrap_or_else(|_| "https://api.anthropic.com/api/oauth/usage".into());
        if let Ok(client) = usage_http_client() {
            if let Ok(resp) = client
                .get(&url)
                .bearer_auth(&tok)
                .header("anthropic-beta", "oauth-2025-04-20")
                .header("User-Agent", "claude-code/2.1.0")
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(body) = resp.json::<Value>().await {
                        return parse_claude_usage(profile_id, &body, plan_hint, local);
                    }
                }
            }
        }
    }
    let note = read_claude_stats_cache(&home).unwrap_or_else(|| {
        "No active Claude Code OAuth credential found; sign in with `claude` or OAuth PKCE to see 5h/weekly quotas.".into()
    });
    ProviderUsage {
        agent: profile_id.into(),
        provider_name: "Claude Code".into(),
        plan_type: plan_hint,
        status: "unavailable".into(),
        source: "local_only".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: Some(note),
        windows: Vec::new(),
        local,
    }
}

