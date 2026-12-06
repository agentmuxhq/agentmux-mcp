use super::*;
use crate::wakers::{self, find_bin};
use anyhow::anyhow;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

pub struct Cursor;

fn config_path() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".cursor/mcp.json")
}

pub fn binary() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("AGENTMUX_CURSOR_BIN") {
        let path = PathBuf::from(p);
        if path.is_file() {
            return Some(path);
        }
    }
    find_bin("cursor-agent").or_else(|| find_bin("agent"))
}

impl Cursor {
    /// Start a new empty Cursor chat in `workspace` and return its `chatId`.
    /// Reads the first non-empty stdout line and drops/kills the child immediately so a
    /// `cursor-agent create-chat` version that keeps its event loop open after printing the ID
    /// never hangs AgentMux.
    pub async fn create_chat(workspace: &str) -> Result<String> {
        Self::create_chat_with_env(workspace, &[]).await
    }

    pub async fn create_chat_with_env(workspace: &str, extra_env: &[(String, String)]) -> Result<String> {
        let bin = binary().ok_or_else(|| anyhow!("no cursor-agent CLI found"))?;
        let mut cmd = wakers::base_command(&bin, workspace, extra_env);
        if !workspace.trim().is_empty() {
            cmd.args(["--workspace", workspace]);
        }
        cmd.arg("create-chat");
        let mut child = cmd.spawn().map_err(|e| anyhow!("failed to start {}: {e}", bin.display()))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("cursor-agent create-chat had no stdout"))?;
        let mut stderr = child.stderr.take();
        let mut reader = BufReader::new(stdout).lines();
        let line = tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(Some(l)) = reader.next_line().await {
                let t = l.trim().to_string();
                if !t.is_empty() {
                    return Some(t);
                }
            }
            None
        })
        .await
        .map_err(|_| anyhow!("cursor-agent create-chat timed out"))?;
        if let Some(chat_id) = line {
            let _ = child.kill().await;
            if wakers::is_signed_out(&chat_id) {
                let hint = wakers::login_hint("cursor", &bin.display().to_string(), &chat_id).unwrap_or_default();
                bail!("@cursor create-chat failed: {chat_id}{}", if hint.is_empty() { String::new() } else { format!("\n\n{hint}") });
            }
            return Ok(chat_id);
        }
        let mut err = String::new();
        if let Some(mut s) = stderr.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), s.read_to_string(&mut err)).await;
        }
        let _ = child.kill().await;
        let detail = wakers::strip_ansi(err.trim());
        let hint = wakers::login_hint("cursor", &bin.display().to_string(), &detail).map(|h| format!("\n\n{h}")).unwrap_or_default();
        bail!("@cursor create-chat returned no chatId: {detail}{hint}");
    }
}

pub fn resolve_cli_model(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let (base, effort) = match trimmed.split_once('@') {
        Some((b, e)) => (b.trim(), Some(e.trim())),
        None => (trimmed, None),
    };
    if base.eq_ignore_ascii_case("auto") {
        return "auto".to_string();
    }
    if effort.is_some_and(|e| e.eq_ignore_ascii_case("standard")) {
        return base.to_string();
    }

    // Look up exact `modelId` from Cursor's grouped model catalog (e.g. `grok-4.7` + `high` -> `grok-4.7-high`).
    let catalog = crate::providers::list_models("cursor");
    if let Some(models) = catalog["models"].as_array() {
        if let Some(entry) = models
            .iter()
            .find(|m| m["id"].as_str().is_some_and(|id| id.eq_ignore_ascii_case(base)))
        {
            if let Some(levels) = entry["reasoningLevels"].as_array() {
                if let Some(eff) = effort {
                    if let Some(found) = levels.iter().find(|l| {
                        l["id"].as_str().is_some_and(|id| id.eq_ignore_ascii_case(eff))
                    }) {
                        if let Some(mid) = found["modelId"].as_str() {
                            return mid.to_string();
                        }
                    }
                } else {
                    // Bare grouped base id (like `grok-4.7` when only `grok-4.7-low/medium/high` exist):
                    // pick its defaultReasoningLevel's real CLI modelId if "standard" doesn't exist.
                    let has_std = levels.iter().any(|l| l["id"].as_str() == Some("standard"));
                    if !has_std {
                        let def_lvl = entry["defaultReasoningLevel"].as_str();
                        let picked = def_lvl
                            .and_then(|dl| levels.iter().find(|l| l["id"].as_str() == Some(dl)))
                            .or_else(|| levels.first());
                        if let Some(mid) = picked.and_then(|l| l["modelId"].as_str()) {
                            return mid.to_string();
                        }
                    }
                }
            }
        }
    }

    match effort {
        Some(e) if !e.is_empty() => format!("{base}-{e}"),
        _ => base.to_string(),
    }
}

impl Provider for Cursor {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: "cursor".into(), name: "Cursor".into(), color: "#1C1C1C".into(), hint: "MCP stdio · ~/.cursor/mcp.json".into() }
    }
    fn caps(&self) -> Capabilities {
        Capabilities {
            multi_instance: false,
            remote_access: false,
            wake: "cli",
            context_hook: false,
            default_connection: "cli",
            supported_connections: &["cli", "oauth"],
        }
    }
    fn detect(&self) -> (bool, String) {
        let bin = binary();
        let app = config_path().parent().map(|p| p.exists()).unwrap_or(false);
        (app || bin.is_some(), bin.map(|b| b.display().to_string()).unwrap_or_else(|| "Cursor app found; cursor-agent CLI missing (needed to wake it)".into()))
    }
    fn configured(&self) -> bool {
        std::fs::read_to_string(config_path())
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .map(|v| v["mcpServers"]["agentmux"].is_object())
            .unwrap_or(false)
    }
    fn install(&self, link: &Path) -> Result<String> {
        let entry = json!({"command": link.to_string_lossy(), "args": ["mcp", "--agent", "cursor"]});
        json_merge_server(&config_path(), "mcpServers.agentmux", entry, "Restart Cursor to load it.")
    }
    fn uninstall(&self) -> Result<String> {
        json_remove_server(&config_path(), "mcpServers.agentmux")?;
        Ok("Removed 'agentmux' from ~/.cursor/mcp.json".into())
    }
    fn wake(&self, r: &WakeRequest) -> Option<WakeSpec> {
        let s = |x: &str| x.to_string();
        let mut args = vec![
            s("-p"),
            s(r.prompt),
            s("--trust"),
            s("--approve-mcps"),
        ];
        if !r.workspace.trim().is_empty() {
            args.extend([s("--workspace"), s(r.workspace)]);
        }
        args.extend([s("--output-format"), s("json")]);
        if r.allow_edits {
            args.push(s("--force"));
        } else {
            args.push(s("--plan"));
        }
        if let Some(m) = r.model.map(str::trim).filter(|m| !m.is_empty()) {
            let resolved = resolve_cli_model(m);
            if !resolved.is_empty() {
                args.extend([s("--model"), resolved]);
            }
        }
        if !r.session.is_empty() {
            args.extend([s("--resume"), s(r.session)]);
        }
        Some(WakeSpec { bin: binary()?, args })
    }
    fn fetch_usage<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderUsage> + Send + 'a>> {
        let pid = profile_id.to_string();
        Box::pin(async move { fetch_cursor_usage(vault, &pid).await })
    }
    fn ping<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let pid = profile_id.to_string();
        let configured = self.configured();
        let method = family_connection_method(vault, &pid);
        Box::pin(async move { ping_cursor(vault, &pid, configured, &method).await })
    }
}

async fn ping_cursor(vault: &crate::vault::Vault, profile_id: &str, configured: bool, method: &str) -> ProviderHealth {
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
        return finish("online", true, "Cursor OAuth connected".into());
    }
    let Some(bin) = binary() else {
        return finish("not_installed", false, "cursor-agent CLI not found".into());
    };
    let env = crate::auth::profile_env(vault, profile_id);
    match run_ping_cmd(&bin, &["status"], &env).await {
        Ok((true, _, out)) => {
            let lower = out.to_lowercase();
            if lower.contains("not logged in") || lower.contains("sign in") || lower.contains("expired") {
                finish("auth_error", false, format!("{out} — run `cursor-agent login`"))
            } else if method == "cli" && !configured {
                finish("not_configured", true, "Cursor CLI ready, but AgentMux MCP is not registered in ~/.cursor/mcp.json".into())
            } else {
                let line = out.lines().next().unwrap_or("Cursor CLI ready").trim().to_string();
                finish("online", true, if line.is_empty() { "Cursor CLI ready".into() } else { line })
            }
        }
        Ok((false, _, out)) => {
            let lower = out.to_lowercase();
            let st = if lower.contains("not logged") || lower.contains("auth") || lower.contains("login") {
                "auth_error"
            } else {
                "offline"
            };
            finish(st, false, if out.is_empty() { "cursor-agent status failed — run `cursor-agent login`".into() } else { out })
        }
        Err(e) => finish("offline", false, e),
    }
}

fn cursor_vscdb_path() -> PathBuf {
    if let Ok(p) = std::env::var("AGENTMUX_CURSOR_VSCDB") {
        return PathBuf::from(p);
    }
    #[cfg(target_os = "macos")]
    {
        dirs::home_dir()
            .unwrap_or_default()
            .join("Library/Application Support/Cursor/User/globalStorage/state.vscdb")
    }
    #[cfg(not(target_os = "macos"))]
    {
        dirs::config_dir()
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".config"))
            .join("Cursor/User/globalStorage/state.vscdb")
    }
}

fn read_cursor_candidates(vault: &crate::vault::Vault, profile_id: &str) -> (Vec<String>, Option<String>) {
    let mut tokens = Vec::new();
    let mut plan: Option<String> = None;
    let mut push_tok = |t: Option<String>| {
        if let Some(s) = t.map(|x| x.trim().to_string()).filter(|x| !x.is_empty()) {
            if !tokens.contains(&s) {
                tokens.push(s);
            }
        }
    };

    if let Some(tok) = crate::auth::load_oauth_token(profile_id) {
        push_tok(Some(tok.access_token));
        plan = tok.account_label;
    }

    let home_auth = profile_home_dir(vault, profile_id)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".cursor"))
        .join("auth.json");
    let auth_path = std::env::var("AGENTMUX_CURSOR_AUTH")
        .map(PathBuf::from)
        .unwrap_or(home_auth);
    if let Ok(raw) = std::fs::read_to_string(&auth_path) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            push_tok(
                v["accessToken"]
                    .as_str()
                    .or_else(|| v["access_token"].as_str())
                    .map(String::from),
            );
            if plan.is_none() {
                plan = v["membershipType"].as_str().map(String::from);
            }
        }
    }

    #[cfg(target_os = "macos")]
    if !skip_keychain()
        && !profile_id.contains(':')
        && std::env::var_os("AGENTMUX_CURSOR_AUTH").is_none()
        && std::env::var_os("AGENTMUX_CURSOR_VSCDB").is_none()
    {
        if let Ok(out) = std::process::Command::new("security")
            .args(["find-generic-password", "-s", "cursor-access-token", "-w"])
            .output()
        {
            if out.status.success() {
                push_tok(Some(String::from_utf8_lossy(&out.stdout).to_string()));
            }
        }
    }

    if !profile_id.contains(':') || std::env::var_os("AGENTMUX_CURSOR_VSCDB").is_some() {
        let db = cursor_vscdb_path();
        if db.is_file() {
            if let Ok(conn) = rusqlite::Connection::open_with_flags(
                &db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            ) {
                let tok: Option<String> = conn
                    .query_row(
                        "SELECT value FROM ItemTable WHERE key = 'cursorAuth/accessToken'",
                        [],
                        |r| r.get(0),
                    )
                    .ok();
                let db_plan: Option<String> = conn
                    .query_row(
                        "SELECT value FROM ItemTable WHERE key = 'cursorAuth/stripeMembershipType'",
                        [],
                        |r| r.get(0),
                    )
                    .ok();
                push_tok(tok);
                if plan.is_none() {
                    plan = db_plan;
                }
            }
        }
    }

    (tokens, plan)
}

fn parse_cycle_end(v: &Value) -> Option<String> {
    v.as_i64()
        .and_then(unix_ms_to_rfc3339)
        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()).and_then(unix_ms_to_rfc3339))
        .or_else(|| v.as_str().map(String::from))
}

pub(crate) fn parse_cursor_usage(
    agent: &str,
    v: &Value,
    plan_hint: Option<String>,
    local: LocalUsageStats,
) -> ProviderUsage {
    let mut windows = Vec::new();
    let resets_at = parse_cycle_end(&v["billingCycleEnd"]);

    // Format A: Connect RPC `GetCurrentPeriodUsage` (`planUsage`, `spendLimitUsage`).
    if v["planUsage"].is_object() {
        let pu = &v["planUsage"];
        let used_cents = pu["includedSpend"].as_f64();
        let limit_cents = pu["limit"].as_f64();
        let total_pct = pu["totalPercentUsed"]
            .as_f64()
            .or_else(|| match (used_cents, limit_cents) {
                (Some(u), Some(l)) if l > 0.0 => Some((u / l) * 100.0),
                _ => None,
            });
        windows.push(UsageWindow {
            id: "plan_total".into(),
            label: "Monthly plan pool".into(),
            period: "monthly".into(),
            used_percent: total_pct,
            used_amount: used_cents.map(|c| c / 100.0),
            limit_amount: limit_cents.map(|c| c / 100.0),
            unit: Some("USD".into()),
            resets_at: resets_at.clone(),
            scope: None,
        });
        if let Some(auto_pct) = pu["autoPercentUsed"].as_f64() {
            windows.push(UsageWindow {
                id: "plan_auto".into(),
                label: "Auto / Composer pool".into(),
                period: "monthly".into(),
                used_percent: Some(auto_pct),
                used_amount: None,
                limit_amount: None,
                unit: Some("%".into()),
                resets_at: resets_at.clone(),
                scope: Some("Auto".into()),
            });
        }
        if let Some(api_pct) = pu["apiPercentUsed"].as_f64() {
            windows.push(UsageWindow {
                id: "plan_api".into(),
                label: "API / Named models".into(),
                period: "monthly".into(),
                used_percent: Some(api_pct),
                used_amount: None,
                limit_amount: None,
                unit: Some("%".into()),
                resets_at: resets_at.clone(),
                scope: Some("API".into()),
            });
        }
    }
    if v["spendLimitUsage"].is_object() {
        let su = &v["spendLimitUsage"];
        let used_cents = su["individualUsed"].as_f64().or_else(|| su["pooledUsed"].as_f64());
        let limit_cents = su["individualLimit"].as_f64().or_else(|| su["pooledLimit"].as_f64());
        if used_cents.is_some() || limit_cents.is_some() {
            let pct = match (used_cents, limit_cents) {
                (Some(u), Some(l)) if l > 0.0 => Some((u / l) * 100.0),
                _ => None,
            };
            windows.push(UsageWindow {
                id: "on_demand".into(),
                label: "On-demand spend".into(),
                period: "monthly".into(),
                used_percent: pct,
                used_amount: used_cents.map(|c| c / 100.0),
                limit_amount: limit_cents.map(|c| c / 100.0),
                unit: Some("USD".into()),
                resets_at: resets_at.clone(),
                scope: None,
            });
        }
    }

    // Format B: `/api/usage-summary` (`individualUsage.plan`, `individualUsage.onDemand`, `membershipType`).
    if windows.is_empty() && v["individualUsage"].is_object() {
        let ind = &v["individualUsage"];
        if ind["plan"].is_object() {
            let p = &ind["plan"];
            let used_cents = p["used"].as_f64();
            let limit_cents = p["limit"].as_f64();
            let pct = p["totalPercentUsed"]
                .as_f64()
                .or_else(|| match (used_cents, limit_cents) {
                    (Some(u), Some(l)) if l > 0.0 => Some((u / l) * 100.0),
                    _ => None,
                });
            windows.push(UsageWindow {
                id: "plan_total".into(),
                label: "Monthly plan pool".into(),
                period: "monthly".into(),
                used_percent: pct,
                used_amount: used_cents.map(|c| c / 100.0),
                limit_amount: limit_cents.map(|c| c / 100.0),
                unit: Some("USD".into()),
                resets_at: resets_at.clone(),
                scope: None,
            });
        }
        if ind["onDemand"].is_object() && ind["onDemand"]["enabled"].as_bool() == Some(true) {
            let od = &ind["onDemand"];
            let used_cents = od["used"].as_f64();
            let limit_cents = od["limit"].as_f64();
            let pct = match (used_cents, limit_cents) {
                (Some(u), Some(l)) if l > 0.0 => Some((u / l) * 100.0),
                _ => None,
            };
            windows.push(UsageWindow {
                id: "on_demand".into(),
                label: "On-demand spend".into(),
                period: "monthly".into(),
                used_percent: pct,
                used_amount: used_cents.map(|c| c / 100.0),
                limit_amount: limit_cents.map(|c| c / 100.0),
                unit: Some("USD".into()),
                resets_at,
                scope: None,
            });
        }
    }

    let plan_type = v["membershipType"]
        .as_str()
        .map(String::from)
        .or(plan_hint);
    let note = v["displayMessage"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    ProviderUsage {
        agent: agent.into(),
        provider_name: "Cursor".into(),
        plan_type,
        status: if windows.is_empty() { "unavailable" } else { "ok" }.into(),
        source: "api".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note,
        windows,
        local,
    }
}

async fn fetch_cursor_usage(vault: &crate::vault::Vault, profile_id: &str) -> ProviderUsage {
    let local = vault.agent_usage_stats(profile_id).unwrap_or_default();
    let (tokens, plan_hint) = read_cursor_candidates(vault, profile_id);
    if !tokens.is_empty() {
        if let Ok(client) = usage_http_client() {
            let url = std::env::var("AGENTMUX_CURSOR_USAGE_URL").unwrap_or_else(|_| {
                "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage".into()
            });
            for tok in tokens {
                let res = if url.contains("usage-summary") {
                    client
                        .get(&url)
                        .header("Cookie", format!("WorkosCursorSessionToken={tok}"))
                        .header("User-Agent", "cursor-agent/1.0")
                        .send()
                        .await
                } else {
                    client
                        .post(&url)
                        .bearer_auth(&tok)
                        .header("Connect-Protocol-Version", "1")
                        .json(&json!({}))
                        .send()
                        .await
                };
                if let Ok(resp) = res {
                    if resp.status().is_success() {
                        if let Ok(body) = resp.json::<Value>().await {
                            let parsed = parse_cursor_usage(profile_id, &body, plan_hint.clone(), local.clone());
                            if !parsed.windows.is_empty() {
                                return parsed;
                            }
                        }
                    }
                }
            }
        }
    }
    ProviderUsage {
        agent: profile_id.into(),
        provider_name: "Cursor".into(),
        plan_type: plan_hint,
        status: "unavailable".into(),
        source: "local_only".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: Some("Could not fetch Cursor period usage (check Cursor login or network); showing AgentMux local run stats.".into()),
        windows: Vec::new(),
        local,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_cli_model_maps_at_effort_to_cursor_hyphenated_model_id() {
        assert_eq!(resolve_cli_model("grok-4.7@high"), "grok-4.7-high");
        assert_eq!(resolve_cli_model("auto@high"), "auto");
        assert_eq!(resolve_cli_model("claude-opus-4-8@standard"), "claude-opus-4-8");
    }
}
