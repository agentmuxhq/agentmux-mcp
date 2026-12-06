use super::*;
use crate::wakers::find_bin;

/// Gemini CLI. MCP servers live in `~/.gemini/settings.json` (`mcpServers`); a headless run is
/// `gemini -p`, read-only in plan mode. Like Claude Code it has chat hooks (`BeforeAgent` on each
/// message, `SessionStart`), so late replies reach the same chat and each chat keeps its thread.
pub struct Gemini;

/// Gemini CLI's hook wiring (same settings file as its MCP servers).
pub const HOOK: chat_hook::HookSpec = chat_hook::HookSpec {
    agent: "gemini",
    events: &["BeforeAgent", "SessionStart"],
    start_event: "SessionStart",
    mark: "hook gemini",
    named: true,
};

/// `~/.gemini/settings.json`; `GEMINI_CLI_HOME`-style override via `AGENTMUX_GEMINI_SETTINGS` (tests).
pub fn settings_path() -> PathBuf {
    if let Ok(p) = std::env::var("AGENTMUX_GEMINI_SETTINGS") {
        return PathBuf::from(p);
    }
    dirs::home_dir().unwrap_or_default().join(".gemini/settings.json")
}

pub fn split_model_thinking(raw: &str) -> (&str, Option<&str>) {
    match raw.split_once('@') {
        Some((m, e)) if !e.trim().is_empty() => (m.trim(), Some(e.trim())),
        _ => (raw.trim(), None),
    }
}

/// Write an isolated Gemini CLI system-settings override JSON file inside `~/.agentmux/run/`
/// (0700 dir so Gemini CLI's security check accepts it without warning) configuring
/// `modelConfigs.customOverrides` with `thinkingLevel` (Gemini 3+/4) or `thinkingBudget` (2.5).
pub fn write_thinking_system_settings(base_model: Option<&str>, effort: &str, tag: &str) -> Result<PathBuf> {
    let eff = effort.trim().to_lowercase();
    let bm = base_model.map(str::trim).filter(|s| !s.is_empty());
    let is_25 = bm.is_some_and(|m| m.to_lowercase().starts_with("gemini-2.5"));
    let is_25_pro = bm.is_some_and(|m| m.to_lowercase().starts_with("gemini-2.5-pro"));

    let thinking_cfg = if is_25 {
        let budget: i64 = match eff.as_str() {
            "off" | "0" => if is_25_pro { 128 } else { 0 },
            "low" => 2048,
            "medium" => 8192,
            "high" | "xhigh" | "max" => 24576,
            _ => -1, // dynamic
        };
        json!({
            "includeThoughts": budget != 0,
            "thinkingBudget": budget,
        })
    } else {
        let level = match eff.as_str() {
            "low" | "off" | "minimal" => "LOW",
            "medium" => "MEDIUM",
            _ => "HIGH",
        };
        json!({
            "includeThoughts": true,
            "thinkingLevel": level,
        })
    };

    let mut overrides = vec![
        json!({
            "match": { "model": "chat-base" },
            "modelConfig": { "generateContentConfig": { "thinkingConfig": thinking_cfg } }
        }),
        json!({
            "match": { "model": "chat-base-3" },
            "modelConfig": { "generateContentConfig": { "thinkingConfig": thinking_cfg } }
        }),
        json!({
            "match": { "model": "chat-base-2.5" },
            "modelConfig": { "generateContentConfig": { "thinkingConfig": thinking_cfg } }
        }),
    ];
    if let Some(m) = bm {
        overrides.push(json!({
            "match": { "model": m },
            "modelConfig": { "generateContentConfig": { "thinkingConfig": thinking_cfg } }
        }));
    }

    let dir = crate::config::run_dir();
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let safe_tag: String = tag.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
    let path = dir.join(format!("gemini-thinking-{safe_tag}.json"));

    let mut doc = if Path::new("/Library/Application Support/GeminiCli/settings.json").is_file() {
        std::fs::read_to_string("/Library/Application Support/GeminiCli/settings.json")
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .filter(|v| v.is_object())
            .unwrap_or_else(|| json!({}))
    } else {
        json!({})
    };
    let mut existing_custom = doc["modelConfigs"]["customOverrides"].as_array().cloned().unwrap_or_default();
    existing_custom.extend(overrides);
    if !doc["modelConfigs"].is_object() {
        doc["modelConfigs"] = json!({});
    }
    doc["modelConfigs"]["customOverrides"] = Value::Array(existing_custom);

    crate::vault::atomic_write(&path, &serde_json::to_string_pretty(&doc)?)?;
    Ok(path)
}

/// Policy TOML passed via `--policy` so headless Gemini CLI keeps AgentMux MCP tools
/// enabled even during read-only runs (Gemini's built-in `plan` mode strips MCP tools from the
/// active toolset, whereas `--approval-mode default` + this policy blocks `write_file`, `replace`,
/// and `run_shell_command` mechanically while allowing `mcpName = "agentmux"`).
pub(crate) fn policy_args(allow_edits: bool) -> Vec<String> {
    let dir = crate::config::home().join("policies");
    let _ = std::fs::create_dir_all(&dir);
    let (file, body) = if allow_edits {
        (
            dir.join("gemini-edit.toml"),
            "[[rule]]\ntoolName = [\"write_file\", \"replace\", \"run_shell_command\"]\ndecision = \"allow\"\npriority = 600\n\n[[rule]]\ntoolName = \"*\"\nmcpName = \"agentmux\"\ndecision = \"allow\"\npriority = 600\n",
        )
    } else {
        (
            dir.join("gemini-readonly.toml"),
            "[[rule]]\ntoolName = [\"write_file\", \"replace\", \"run_shell_command\"]\ndecision = \"deny\"\npriority = 900\ndenyMessage = \"AgentMux read-only run: file edits and shell execution are disabled.\"\n\n[[rule]]\ntoolName = \"*\"\nmcpName = \"agentmux\"\ndecision = \"allow\"\npriority = 600\n",
        )
    };
    let _ = std::fs::write(&file, body);
    vec![
        "--approval-mode".into(),
        if allow_edits { "auto_edit" } else { "default" }.into(),
        "--policy".into(),
        file.to_string_lossy().to_string(),
        "--allowed-mcp-server-names".into(),
        "agentmux".into(),
    ]
}

impl Provider for Gemini {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: "gemini".into(), name: "Gemini CLI".into(), color: "#1A73E8".into(), hint: "MCP stdio · ~/.gemini/settings.json".into() }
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
        match find_bin("gemini") {
            Some(b) => (true, b.display().to_string()),
            None => (false, "gemini CLI not found (npm install -g @google/gemini-cli)".into()),
        }
    }
    fn configured(&self) -> bool {
        std::fs::read_to_string(settings_path())
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .is_some_and(|v| v["mcpServers"]["agentmux"].is_object())
    }
    fn install(&self, link: &Path) -> Result<String> {
        let entry = json!({"command": link.to_string_lossy(), "args": ["mcp", "--agent", "gemini"]});
        let msg = json_merge_server(&settings_path(), "mcpServers.agentmux", entry, "New Gemini CLI sessions will see it.")?;
        let hook = match chat_hook::edit_hooks(&HOOK, &settings_path(), Some(link)) {
            Ok(()) => " The chat hook is on: Gemini is told what's new each time you send a message.",
            Err(_) => " (Could not add the chat hook.)",
        };
        Ok(format!("{msg}{hook}"))
    }
    fn uninstall(&self) -> Result<String> {
        let _ = chat_hook::edit_hooks(&HOOK, &settings_path(), None);
        json_remove_server(&settings_path(), "mcpServers.agentmux")?;
        Ok("Removed 'agentmux' and its chat hook from ~/.gemini/settings.json".into())
    }
    fn set_option(&self, name: &str, on: bool) -> Result<String> {
        if name != "hook" {
            bail!("Gemini CLI has no option '{name}'");
        }
        if on {
            chat_hook::edit_hooks(&HOOK, &settings_path(), Some(&crate::config::bin_link()))?;
            Ok("Gemini CLI will be told what's new each time you send a message.".into())
        } else {
            chat_hook::edit_hooks(&HOOK, &settings_path(), None)?;
            Ok("Chat hook removed from ~/.gemini/settings.json.".into())
        }
    }
    fn options(&self) -> Value {
        json!({"hook": chat_hook::hook_enabled(&HOOK, &settings_path())})
    }
    fn wake(&self, r: &WakeRequest) -> Option<WakeSpec> {
        let s = |x: &str| x.to_string();
        let mut args = vec![s("-p"), s(r.prompt), s("--skip-trust")];
        args.extend(policy_args(r.allow_edits));
        args.extend([
            s("--output-format"),
            s("text"),
            s("--session-id"),
            if r.session.is_empty() { chat_hook::wake_session_id() } else { s(r.session) },
        ]);
        if let Some(m) = r.model.map(str::trim).filter(|m| !m.is_empty()) {
            let (base_m, _) = split_model_thinking(m);
            if !base_m.is_empty() {
                args.extend([s("-m"), s(base_m)]);
            }
        }
        Some(WakeSpec {
            bin: find_bin("gemini")?,
            args,
        })
    }
    fn fetch_usage<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderUsage> + Send + 'a>> {
        let pid = profile_id.to_string();
        Box::pin(async move { fetch_gemini_usage(vault, &pid).await })
    }
    fn ping<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let pid = profile_id.to_string();
        let configured = self.configured();
        let method = family_connection_method(vault, &pid);
        Box::pin(async move { ping_gemini(vault, &pid, configured, &method).await })
    }
}

async fn ping_gemini(vault: &crate::vault::Vault, profile_id: &str, configured: bool, method: &str) -> ProviderHealth {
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
        return finish("online", true, "Gemini OAuth token configured".into());
    }
    let Some(bin) = find_bin("gemini") else {
        return finish("not_installed", false, "gemini CLI not found".into());
    };
    let env = crate::auth::profile_env(vault, profile_id);
    match run_ping_cmd(&bin, &["--version"], &env).await {
        Ok((true, _, ver)) => {
            if method == "cli" && !configured {
                return finish("not_configured", true, "Gemini CLI ready, but MCP not registered in ~/.gemini/settings.json".into());
            }
            let (tok, is_api_key) = read_gemini_auth(vault, profile_id);
            let mode_note = if is_api_key {
                "api-key"
            } else if tok.is_some() {
                "oauth"
            } else {
                "cli"
            };
            let vline = ver.lines().next().unwrap_or("").trim();
            let msg = if vline.is_empty() {
                format!("Gemini CLI ready ({mode_note})")
            } else {
                format!("Gemini CLI {vline} ({mode_note})")
            };
            finish("online", true, msg)
        }
        Ok((false, code, out)) => finish(
            "offline",
            false,
            format!("gemini CLI failed ({}): {}", code.map(|c| c.to_string()).unwrap_or_else(|| "signal".into()), out),
        ),
        Err(e) => finish("offline", false, e),
    }
}

fn gemini_home_for(vault: &crate::vault::Vault, profile_id: &str) -> PathBuf {
    if let Some(dir) = profile_home_dir(vault, profile_id) {
        return dir;
    }
    dirs::home_dir().unwrap_or_default().join(".gemini")
}

fn read_gemini_auth(vault: &crate::vault::Vault, profile_id: &str) -> (Option<String>, bool) {
    if let Some(tok) = crate::auth::load_oauth_token(profile_id) {
        return (Some(tok.access_token), false);
    }
    let home = gemini_home_for(vault, profile_id);
    let settings = if profile_id.contains(':') {
        home.join("settings.json")
    } else {
        settings_path()
    };
    let is_api_key = std::fs::read_to_string(&settings)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .is_some_and(|v| v["security"]["auth"]["selectedType"].as_str() == Some("gemini-api-key"));
    if is_api_key {
        return (None, true);
    }
    let oauth_path = std::env::var("AGENTMUX_GEMINI_OAUTH")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home.join("oauth_creds.json"));
    let tok = std::fs::read_to_string(oauth_path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| {
            v["access_token"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        });
    (tok, false)
}

pub(crate) fn parse_gemini_quota(
    agent: &str,
    v: &Value,
    tier_hint: Option<String>,
    local: LocalUsageStats,
) -> ProviderUsage {
    let mut windows = Vec::new();
    if let Some(buckets) = v["buckets"].as_array() {
        for (i, b) in buckets.iter().enumerate() {
            let model = b["modelId"].as_str().unwrap_or("gemini").to_string();
            let used_pct = b["remainingFraction"]
                .as_f64()
                .map(|rem| ((1.0 - rem).clamp(0.0, 1.0)) * 100.0);
            windows.push(UsageWindow {
                id: format!("bucket_{i}_{model}"),
                label: format!("Daily · {model}"),
                period: "daily".into(),
                used_percent: used_pct,
                used_amount: None,
                limit_amount: None,
                unit: Some("%".into()),
                resets_at: b["resetTime"].as_str().map(String::from),
                scope: Some(model),
            });
        }
    }
    ProviderUsage {
        agent: agent.into(),
        provider_name: "Gemini CLI".into(),
        plan_type: tier_hint,
        status: if windows.is_empty() { "unavailable" } else { "ok" }.into(),
        source: "api".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: None,
        windows,
        local,
    }
}

async fn fetch_gemini_usage(vault: &crate::vault::Vault, profile_id: &str) -> ProviderUsage {
    let local = vault.agent_usage_stats(profile_id).unwrap_or_default();
    let (token, is_api_key) = read_gemini_auth(vault, profile_id);
    if is_api_key {
        return ProviderUsage {
            agent: profile_id.into(),
            provider_name: "Gemini CLI".into(),
            plan_type: Some("api_key".into()),
            status: "unsupported".into(),
            source: "local_only".into(),
            fetched_at: chrono::Utc::now().to_rfc3339(),
            note: Some("Gemini CLI is configured with an API key (Google AI Studio pay-per-token); subscription quota buckets apply only to Code Assist Google OAuth accounts.".into()),
            windows: Vec::new(),
            local,
        };
    }
    if let Some(tok) = token {
        if let Ok(client) = usage_http_client() {
            let load_url = std::env::var("AGENTMUX_GEMINI_LOAD_URL")
                .unwrap_or_else(|_| "https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist".into());
            let mut project_id: Option<String> = None;
            let mut tier_hint: Option<String> = None;
            if let Ok(resp) = client
                .post(&load_url)
                .bearer_auth(&tok)
                .json(&json!({"metadata": {"ideType": "IDE_UNSPECIFIED", "platform": "PLATFORM_UNSPECIFIED", "pluginType": "GEMINI"}}))
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(v) = resp.json::<Value>().await {
                        project_id = v["cloudaicompanionProject"].as_str().map(String::from);
                        tier_hint = v["currentTier"]["id"]
                            .as_str()
                            .or_else(|| v["paidTier"]["id"].as_str())
                            .map(String::from);
                    }
                }
            }
            let quota_url = std::env::var("AGENTMUX_GEMINI_QUOTA_URL")
                .unwrap_or_else(|_| "https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota".into());
            let body = if let Some(pid) = project_id {
                json!({"project": pid})
            } else {
                json!({})
            };
            if let Ok(resp) = client
                .post(&quota_url)
                .bearer_auth(&tok)
                .json(&body)
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(v) = resp.json::<Value>().await {
                        let parsed = parse_gemini_quota(profile_id, &v, tier_hint.clone(), local.clone());
                        if !parsed.windows.is_empty() {
                            return parsed;
                        }
                    }
                }
            }
            return ProviderUsage {
                agent: profile_id.into(),
                provider_name: "Gemini CLI".into(),
                plan_type: tier_hint,
                status: "unsupported".into(),
                source: "local_only".into(),
                fetched_at: chrono::Utc::now().to_rfc3339(),
                note: Some("Google Code Assist quota buckets are unavailable for this personal Google account; showing AgentMux local run stats.".into()),
                windows: Vec::new(),
                local,
            };
        }
    }
    ProviderUsage {
        agent: profile_id.into(),
        provider_name: "Gemini CLI".into(),
        plan_type: None,
        status: "unavailable".into(),
        source: "local_only".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: Some("No Gemini OAuth session found; showing AgentMux local run stats.".into()),
        windows: Vec::new(),
        local,
    }
}
