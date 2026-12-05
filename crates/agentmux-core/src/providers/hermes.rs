//! Hermes Agent CLI (`NousResearch/hermes-agent`).
//!
//! Config lives at `~/.hermes/config.yaml` (`mcp_servers.agentmux`), credentials at
//! `~/.hermes/auth.json`, and isolated profiles override `HERMES_HOME`.

use super::*;
use crate::wakers::find_bin;

pub struct Hermes;

pub fn hermes_home() -> PathBuf {
    if let Ok(p) = std::env::var("HERMES_HOME") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    dirs::home_dir().unwrap_or_default().join(".hermes")
}

pub fn config_path() -> PathBuf {
    if let Ok(p) = std::env::var("AGENTMUX_HERMES_CONFIG") {
        return PathBuf::from(p);
    }
    hermes_home().join("config.yaml")
}

pub fn auth_path() -> PathBuf {
    if let Ok(p) = std::env::var("AGENTMUX_HERMES_AUTH") {
        return PathBuf::from(p);
    }
    hermes_home().join("auth.json")
}

pub fn binary() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("AGENTMUX_HERMES_BIN") {
        let b = PathBuf::from(p);
        if b.is_file() {
            return Some(b);
        }
    }
    find_bin("hermes")
}

fn read_yaml(path: &Path) -> Option<serde_yaml_ng::Value> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_yaml_ng::from_str(&raw).ok()
}

fn read_auth() -> Option<Value> {
    let raw = std::fs::read_to_string(auth_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

pub(crate) fn split_model_effort(raw: &str) -> (&str, Option<&str>) {
    match raw.split_once('@') {
        Some((m, e)) if !m.trim().is_empty() && !e.trim().is_empty() => (m.trim(), Some(e.trim())),
        _ => (raw.trim(), None),
    }
}

pub(crate) fn read_nous_token_from_hermes_auth() -> Option<String> {
    let v = read_auth()?;
    let tok = v["providers"]["nous"]["access_token"]
        .as_str()
        .or_else(|| v["providers"]["nous"]["agent_key"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if tok.is_some() {
        return tok;
    }
    if let Some(pool) = v["credential_pool"]["nous"].as_array() {
        for item in pool {
            if let Some(t) = item["access_token"]
                .as_str()
                .or_else(|| item["api_key"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(t.to_string());
            }
        }
    }
    None
}

pub(crate) fn parse_nous_account_usage(
    agent: &str,
    provider_name: &str,
    v: &Value,
    local: LocalUsageStats,
) -> ProviderUsage {
    let mut windows = Vec::new();
    if let Some(gauges) = v["usage_window"]["gauges"].as_array() {
        for (i, g) in gauges.iter().enumerate() {
            let scope = g["scope"].as_str().or_else(|| g["id"].as_str()).unwrap_or("window");
            let label = g["title"]
                .as_str()
                .or_else(|| g["label"].as_str())
                .map(String::from)
                .unwrap_or_else(|| match scope {
                    "day" | "daily" => "Daily allowance".into(),
                    "week" | "weekly" => "Weekly allowance".into(),
                    "month" | "monthly" => "Monthly allowance".into(),
                    "top_tier" | "large_models" => "Monthly large models".into(),
                    other => title_case_effort(other),
                });
            let period = if scope.contains("day") {
                "daily"
            } else if scope.contains("week") {
                "weekly"
            } else if scope.contains("month") || scope == "top_tier" {
                "monthly"
            } else {
                "custom"
            };
            let pct = g["used_bp"]
                .as_f64()
                .map(|bp| (bp / 100.0).clamp(0.0, 100.0))
                .or_else(|| g["used_percent"].as_f64());
            let resets_at = g["resets_at_ms"]
                .as_i64()
                .and_then(unix_ms_to_rfc3339)
                .or_else(|| g["resets_at"].as_str().map(String::from));
            windows.push(UsageWindow {
                id: format!("nous_gauge_{i}_{scope}"),
                label,
                period: period.into(),
                used_percent: pct,
                used_amount: None,
                limit_amount: None,
                unit: Some("%".into()),
                resets_at,
                scope: Some(scope.to_string()),
            });
        }
    }

    let topup = v["paid_service_access_info"]["purchased_credits_remaining"]
        .as_f64()
        .or_else(|| v["paid_service_access"]["purchased_credits_remaining"].as_f64())
        .or_else(|| v["purchased_credits_remaining"].as_f64())
        .or_else(|| v["paid_service_access"]["total_usable_credits"].as_f64());
    if let Some(credits) = topup {
        windows.push(UsageWindow {
            id: "nous_topup_credits".into(),
            label: "Usable credits remaining".into(),
            period: "custom".into(),
            used_percent: None,
            used_amount: Some(credits),
            limit_amount: None,
            unit: Some("USD".into()),
            resets_at: None,
            scope: None,
        });
    }

    let plan = v["account_tier"]
        .as_str()
        .or_else(|| v["subscription"]["plan_name"].as_str())
        .or_else(|| v["subscription"]["tier"].as_str())
        .or_else(|| v["paid_service_access"]["subscription_tier"].as_str())
        .map(String::from)
        .or_else(|| {
            v["paid_service_access"]["has_active_subscription"]
                .as_bool()
                .map(|active| if active { "subscription" } else { "portal_free" }.into())
        });

    let mut notes = Vec::new();
    if let Some(org) = v["organisation"]["name"].as_str().filter(|s| !s.is_empty()) {
        notes.push(org.to_string());
    }
    if let Some(end) = v["subscription"]["current_period_end"].as_str() {
        notes.push(format!("Renews: {end}"));
    }
    if v["paid_service_access"]["allowed"].as_bool() == Some(false) {
        if let Some(reason) = v["paid_service_access"]["reason"].as_str().filter(|s| !s.is_empty()) {
            notes.push(reason.replace('_', " "));
        }
    }
    if v["usage_window"]["paused_reason"].as_str().is_some_and(|s| !s.is_empty()) {
        notes.push(format!(
            "Paused: {}",
            v["usage_window"]["paused_reason"].as_str().unwrap_or("")
        ));
    }

    ProviderUsage {
        agent: agent.into(),
        provider_name: provider_name.into(),
        plan_type: plan,
        status: if windows.is_empty() && v["user"].is_null() { "unavailable" } else { "ok" }.into(),
        source: "api".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: (!notes.is_empty()).then(|| notes.join(" · ")),
        windows,
        local,
    }
}

pub(crate) async fn fetch_nous_portal_usage(
    agent: &str,
    provider_name: &str,
    token: &str,
    local: LocalUsageStats,
) -> Option<ProviderUsage> {
    let url = std::env::var("AGENTMUX_NOUS_ACCOUNT_URL")
        .unwrap_or_else(|_| "https://portal.nousresearch.com/api/oauth/account".into());
    let client = usage_http_client().ok()?;
    let resp = client.get(&url).bearer_auth(token).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.json::<Value>().await.ok()?;
    let parsed = parse_nous_account_usage(agent, provider_name, &body, local);
    (parsed.status == "ok").then_some(parsed)
}

impl Provider for Hermes {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            id: "hermes".into(),
            name: "Hermes Agent".into(),
            color: "#7C3AED".into(),
            hint: "MCP stdio · ~/.hermes/config.yaml".into(),
        }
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
            None => (false, "hermes CLI not found (install from hermes-agent.nousresearch.com)".into()),
        }
    }

    fn configured(&self) -> bool {
        read_yaml(&config_path())
            .and_then(|v| {
                v.as_mapping()?
                    .get(serde_yaml_ng::Value::String("mcp_servers".into()))?
                    .as_mapping()?
                    .get(serde_yaml_ng::Value::String("agentmux".into()))
                    .map(|entry| entry.is_mapping())
            })
            .unwrap_or(false)
    }

    fn install(&self, link: &Path) -> Result<String> {
        use crate::vault::atomic_write;
        let path = config_path();
        let mut root: serde_yaml_ng::Value = if path.exists() {
            let raw = std::fs::read_to_string(&path)?;
            let bak = path.with_extension("yaml.agentmux.bak");
            if !bak.exists() {
                atomic_write(&bak, &raw)?;
            }
            serde_yaml_ng::from_str(&raw)
                .map_err(|e| anyhow::anyhow!("{} is not valid YAML: {e}", path.display()))?
        } else {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            serde_yaml_ng::Value::Mapping(Default::default())
        };

        let map = root
            .as_mapping_mut()
            .ok_or_else(|| anyhow::anyhow!("{} root must be a YAML mapping", path.display()))?;
        let mcp_key = serde_yaml_ng::Value::String("mcp_servers".into());
        if !map.contains_key(&mcp_key) || !map[&mcp_key].is_mapping() {
            map.insert(mcp_key.clone(), serde_yaml_ng::Value::Mapping(Default::default()));
        }
        let servers = map.get_mut(&mcp_key).and_then(|v| v.as_mapping_mut()).unwrap();
        let mut entry = serde_yaml_ng::Mapping::new();
        entry.insert(
            serde_yaml_ng::Value::String("command".into()),
            serde_yaml_ng::Value::String(link.to_string_lossy().to_string()),
        );
        entry.insert(
            serde_yaml_ng::Value::String("args".into()),
            serde_yaml_ng::Value::Sequence(vec![
                serde_yaml_ng::Value::String("mcp".into()),
                serde_yaml_ng::Value::String("--agent".into()),
                serde_yaml_ng::Value::String("hermes".into()),
            ]),
        );
        servers.insert(
            serde_yaml_ng::Value::String("agentmux".into()),
            serde_yaml_ng::Value::Mapping(entry),
        );
        let serialized = serde_yaml_ng::to_string(&root)?;
        atomic_write(&path, &serialized)?;
        Ok(format!(
            "Added 'agentmux' to {} (`mcp_servers.agentmux`). New Hermes runs will load it.",
            path.display()
        ))
    }

    fn uninstall(&self) -> Result<String> {
        let path = config_path();
        if !path.exists() {
            return Ok(format!("{} does not exist", path.display()));
        }
        let raw = std::fs::read_to_string(&path)?;
        let mut root: serde_yaml_ng::Value = serde_yaml_ng::from_str(&raw)?;
        if let Some(map) = root.as_mapping_mut() {
            let mcp_key = serde_yaml_ng::Value::String("mcp_servers".into());
            if let Some(servers) = map.get_mut(&mcp_key).and_then(|v| v.as_mapping_mut()) {
                servers.remove(serde_yaml_ng::Value::String("agentmux".into()));
            }
        }
        crate::vault::atomic_write(&path, &serde_yaml_ng::to_string(&root)?)?;
        Ok(format!("Removed 'agentmux' from {}", path.display()))
    }

    fn wake(&self, r: &WakeRequest) -> Option<WakeSpec> {
        let s = |x: &str| x.to_string();
        let toolsets = if r.allow_edits {
            "hermes-cli,mcp-agentmux"
        } else {
            "safe,mcp-agentmux"
        };
        let mut args = vec![
            s("chat"),
            s("-q"),
            s(r.prompt),
            s("--oneshot"),
            s("-Q"),
            s("--format"),
            s("stream-json"),
            s("-t"),
            s(toolsets),
        ];
        if r.allow_edits {
            args.push(s("--yolo"));
        }
        if !r.workspace.trim().is_empty() {
            args.extend([s("--in"), s(r.workspace)]);
        }
        if let Some(raw_m) = r.model.map(str::trim).filter(|m| !m.is_empty()) {
            let (base_m, effort) = split_model_effort(raw_m);
            args.extend([s("-m"), s(base_m)]);
            if let Some(eff) = effort {
                args.extend([s("--reasoning"), s(eff)]);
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
        Box::pin(async move { fetch_hermes_usage(vault, &pid).await })
    }

    fn ping<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let pid = profile_id.to_string();
        let configured = self.configured();
        let method = family_connection_method(vault, &pid);
        Box::pin(async move { ping_hermes(vault, &pid, configured, &method).await })
    }
}

async fn ping_hermes(
    vault: &crate::vault::Vault,
    profile_id: &str,
    configured: bool,
    method: &str,
) -> ProviderHealth {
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
    let Some(bin) = binary() else {
        return finish("not_installed", false, "hermes CLI not found".into());
    };
    let profile_dir = profile_home_dir(vault, profile_id);
    let auth_file = profile_dir
        .as_ref()
        .map(|d| d.join("auth.json"))
        .unwrap_or_else(auth_path);
    let cfg_file = profile_dir
        .as_ref()
        .map(|d| d.join("config.yaml"))
        .unwrap_or_else(config_path);

    let auth_json: Option<Value> = std::fs::read_to_string(&auth_file)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let has_oauth = crate::auth::load_oauth_token(profile_id).is_some();
    let has_nous = auth_json
        .as_ref()
        .is_some_and(|v| v["providers"]["nous"]["access_token"].as_str().is_some_and(|s| !s.is_empty()));
    let has_pool = auth_json
        .as_ref()
        .and_then(|v| v["credential_pool"].as_object())
        .is_some_and(|m| !m.is_empty());
    let has_providers = auth_json
        .as_ref()
        .and_then(|v| v["providers"].as_object())
        .is_some_and(|m| !m.is_empty());

    if !has_oauth && !has_nous && !has_pool && !has_providers && std::env::var_os("AGENTMUX_HERMES_BIN").is_none() {
        return finish(
            "auth_error",
            false,
            "Hermes has no configured provider credentials — run `hermes setup --portal`".into(),
        );
    }

    let active = auth_json
        .as_ref()
        .and_then(|v| v["active_provider"].as_str())
        .map(String::from)
        .or_else(|| {
            read_yaml(&cfg_file)
                .and_then(|y| y["model"]["provider"].as_str().map(String::from))
        })
        .unwrap_or_else(|| "configured".into());

    if method == "cli" && !configured && std::env::var_os("AGENTMUX_HERMES_BIN").is_none() {
        return finish(
            "not_configured",
            true,
            format!("Hermes ready ({active}), but AgentMux MCP is not registered in {}", cfg_file.display()),
        );
    }

    let _ = bin;
    finish("online", true, format!("Hermes CLI ready (provider: {active})"))
}

async fn fetch_hermes_usage(vault: &crate::vault::Vault, profile_id: &str) -> ProviderUsage {
    let local = vault.agent_usage_stats(profile_id).unwrap_or_default();
    if let Some(tok) = crate::auth::load_oauth_token(profile_id)
        .map(|t| t.access_token)
        .or_else(read_nous_token_from_hermes_auth)
    {
        if let Some(u) = fetch_nous_portal_usage(profile_id, "Hermes Agent", &tok, local.clone()).await {
            return u;
        }
    }

    if let Some(bin) = std::env::var_os("AGENTMUX_HERMES_USAGE_BIN").map(PathBuf::from).filter(|p| p.is_file()).or_else(binary) {
        let env = crate::auth::profile_env(vault, profile_id);
        let mut cmd = tokio::process::Command::new(&bin);
        cmd.args(["usage", "--json"])
            .env("PATH", crate::wakers::spawn_path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in env {
            cmd.env(k, v);
        }
        if let Ok(Ok(out)) = tokio::time::timeout(std::time::Duration::from_secs(6), cmd.output()).await {
            if out.status.success() {
                if let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) {
                    let mut windows = Vec::new();
                    if let Some(arr) = v["windows"].as_array() {
                        for (i, w) in arr.iter().enumerate() {
                            windows.push(UsageWindow {
                                id: format!("hermes_w_{i}"),
                                label: w["label"].as_str().unwrap_or("Window").into(),
                                period: "custom".into(),
                                used_percent: w["used_percent"].as_f64(),
                                used_amount: None,
                                limit_amount: None,
                                unit: Some("%".into()),
                                resets_at: w["resets_at"].as_str().map(String::from),
                                scope: None,
                            });
                        }
                    }
                    let details = v["details"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" · "))
                        .filter(|s| !s.is_empty());
                    return ProviderUsage {
                        agent: profile_id.into(),
                        provider_name: "Hermes Agent".into(),
                        plan_type: v["plan"].as_str().map(String::from),
                        status: if windows.is_empty() { "unavailable" } else { "ok" }.into(),
                        source: "cli".into(),
                        fetched_at: chrono::Utc::now().to_rfc3339(),
                        note: details,
                        windows,
                        local,
                    };
                }
            }
        }
    }

    ProviderUsage {
        agent: profile_id.into(),
        provider_name: "Hermes Agent".into(),
        plan_type: None,
        status: "unavailable".into(),
        source: "local_only".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: Some("Sign in with `hermes setup --portal` or configure a Hermes provider to view live quota windows.".into()),
        windows: Vec::new(),
        local,
    }
}
