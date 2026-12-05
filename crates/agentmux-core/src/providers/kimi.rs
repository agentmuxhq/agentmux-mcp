//! Kimi / Moonshot provider (`https://api.kimi.com/coding/v1` + `https://api.moonshot.ai/v1`).

use super::*;

pub struct Kimi;

const DEFAULT_CODING_BASE: &str = "https://api.kimi.com/coding/v1";
const DEFAULT_MODEL: &str = "kimi-for-coding";

fn read_kimi_cli_key() -> Option<String> {
    let cfg_path = dirs::home_dir().unwrap_or_default().join(".kimi/config.toml");
    let raw = std::fs::read_to_string(cfg_path).ok()?;
    let tbl: toml::Table = raw.parse().ok()?;
    if let Some(providers) = tbl.get("providers").and_then(|v| v.as_table()) {
        for (_name, entry) in providers {
            if let Some(k) = entry.get("api_key").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                return Some(k.to_string());
            }
        }
    }
    None
}

pub(crate) fn resolve_key(profile_id: &str) -> Option<String> {
    if let Some(k) = crate::auth::load_api_key(profile_id) {
        return Some(k);
    }
    if let Some(t) = crate::auth::load_oauth_token(profile_id) {
        return Some(t.access_token);
    }
    if !profile_id.contains(':') {
        for var in ["KIMI_API_KEY", "MOONSHOT_API_KEY"] {
            if let Ok(k) = std::env::var(var) {
                if !k.trim().is_empty() {
                    return Some(k.trim().to_string());
                }
            }
        }
        if let Some(k) = read_kimi_cli_key() {
            return Some(k);
        }
    }
    None
}

impl Provider for Kimi {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            id: "kimi".into(),
            name: "Kimi (Moonshot)".into(),
            color: "#111827".into(),
            hint: "Kimi Coding / Moonshot · api.kimi.com/coding/v1".into(),
        }
    }

    fn caps(&self) -> Capabilities {
        Capabilities {
            multi_instance: false,
            remote_access: false,
            wake: "api",
            context_hook: false,
            default_connection: "api_key",
            supported_connections: &["api_key"],
        }
    }

    fn detect(&self) -> (bool, String) {
        if resolve_key("kimi").is_some() {
            (true, "KIMI_API_KEY / ~/.kimi / Keychain ready".into())
        } else {
            (false, "Save a Kimi / Moonshot API key in Settings".into())
        }
    }

    fn configured(&self) -> bool {
        resolve_key("kimi").is_some()
    }

    fn install(&self, _link: &Path) -> Result<String> {
        Ok("Kimi runs directly via AgentMux's native API runner — paste your Kimi Coding or Moonshot API key.".into())
    }

    fn uninstall(&self) -> Result<String> {
        let _ = crate::secrets::delete("api-key:kimi");
        Ok("Cleared Kimi API key from Keychain.".into())
    }

    fn api_spec(
        &self,
        vault: &crate::vault::Vault,
        profile_id: &str,
        model_override: Option<&str>,
    ) -> Option<ApiSpec> {
        let key = resolve_key(profile_id)?;
        let default_base = std::env::var("AGENTMUX_KIMI_BASE_URL").unwrap_or_else(|_| DEFAULT_CODING_BASE.into());
        let base_url = crate::auth::effective_base_url(vault, profile_id, &default_base);
        let raw_model = model_override
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or(DEFAULT_MODEL);
        let (model, effort) = super::hermes::split_model_effort(raw_model);
        Some(ApiSpec {
            protocol: ApiProtocol::OpenAiChat,
            base_url,
            auth: ApiAuth::Bearer(key),
            model: model.to_string(),
            reasoning_effort: effort.map(String::from),
            extra_headers: vec![],
        })
    }

    fn fetch_usage<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderUsage> + Send + 'a>> {
        let pid = profile_id.to_string();
        Box::pin(async move { fetch_kimi_usage(vault, &pid).await })
    }

    fn ping<'a>(
        &'a self,
        _vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let pid = profile_id.to_string();
        Box::pin(async move { ping_kimi(&pid).await })
    }
}

pub(crate) fn parse_kimi_coding_usage(agent: &str, v: &Value, local: LocalUsageStats) -> ProviderUsage {
    let mut windows = Vec::new();
    if let Some(limits) = v["limits"].as_array() {
        for (i, lim) in limits.iter().enumerate() {
            let det = if lim["detail"].is_object() { &lim["detail"] } else { lim };
            let used = det["used"].as_f64();
            let limit = det["limit"].as_f64();
            let pct = match (used, limit) {
                (Some(u), Some(l)) if l > 0.0 => Some(((u / l) * 100.0).clamp(0.0, 100.0)),
                _ => None,
            };
            windows.push(UsageWindow {
                id: format!("kimi_5h_{i}"),
                label: "5-hour window".into(),
                period: "5h".into(),
                used_percent: pct,
                used_amount: used,
                limit_amount: limit,
                unit: Some("requests".into()),
                resets_at: det["resetTime"].as_str().map(String::from),
                scope: None,
            });
        }
    }
    if v["usage"].is_object() {
        let u = &v["usage"];
        let used = u["used"].as_f64();
        let limit = u["limit"].as_f64();
        let pct = match (used, limit) {
            (Some(uv), Some(lv)) if lv > 0.0 => Some(((uv / lv) * 100.0).clamp(0.0, 100.0)),
            _ => None,
        };
        if used.is_some() || limit.is_some() {
            windows.push(UsageWindow {
                id: "kimi_weekly".into(),
                label: "Weekly window".into(),
                period: "weekly".into(),
                used_percent: pct,
                used_amount: used,
                limit_amount: limit,
                unit: Some("requests".into()),
                resets_at: u["resetTime"].as_str().map(String::from),
                scope: None,
            });
        }
    }
    ProviderUsage {
        agent: agent.into(),
        provider_name: "Kimi (Moonshot)".into(),
        plan_type: Some("coding_plan".into()),
        status: if windows.is_empty() { "unavailable" } else { "ok" }.into(),
        source: "api".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: None,
        windows,
        local,
    }
}

pub(crate) fn parse_moonshot_balance(agent: &str, v: &Value, local: LocalUsageStats) -> ProviderUsage {
    let mut windows = Vec::new();
    let bal = v["data"]["available_balance"].as_f64();
    if let Some(b) = bal {
        windows.push(UsageWindow {
            id: "moonshot_balance".into(),
            label: "Available balance".into(),
            period: "custom".into(),
            used_percent: None,
            used_amount: Some(b),
            limit_amount: None,
            unit: Some("CNY".into()),
            resets_at: None,
            scope: None,
        });
    }
    ProviderUsage {
        agent: agent.into(),
        provider_name: "Kimi (Moonshot)".into(),
        plan_type: Some("pay_as_you_go".into()),
        status: if windows.is_empty() { "unavailable" } else { "ok" }.into(),
        source: "api".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: None,
        windows,
        local,
    }
}

async fn ping_kimi(profile_id: &str) -> ProviderHealth {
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
    let Some(key) = resolve_key(profile_id) else {
        return finish("not_configured", false, "Save a Kimi / Moonshot API key in Settings".into());
    };
    let coding_url = std::env::var("AGENTMUX_KIMI_USAGE_URL")
        .unwrap_or_else(|_| "https://api.kimi.com/coding/v1/usages".into());
    let Ok(client) = usage_http_client() else {
        return finish("offline", false, "HTTP client unavailable".into());
    };
    match client.get(&coding_url).bearer_auth(&key).send().await {
        Ok(resp) if resp.status().is_success() => {
            return finish("online", true, "Kimi Coding Plan API ready".into());
        }
        Ok(resp) if matches!(resp.status().as_u16(), 401 | 403) => {}
        Ok(_) | Err(_) => {}
    }
    let bal_url = std::env::var("AGENTMUX_KIMI_BALANCE_URL")
        .unwrap_or_else(|_| "https://api.moonshot.ai/v1/users/me/balance".into());
    match client.get(&bal_url).bearer_auth(&key).send().await {
        Ok(resp) if resp.status().is_success() => finish("online", true, "Moonshot API key ready".into()),
        Ok(resp) if matches!(resp.status().as_u16(), 401 | 403) => {
            finish("auth_error", false, "Invalid Kimi / Moonshot API key".into())
        }
        Ok(resp) => finish("offline", false, format!("Kimi returned HTTP {}", resp.status())),
        Err(e) => finish("offline", false, format!("Kimi unreachable: {e}")),
    }
}

async fn fetch_kimi_usage(vault: &crate::vault::Vault, profile_id: &str) -> ProviderUsage {
    let local = vault.agent_usage_stats(profile_id).unwrap_or_default();
    if let Some(key) = resolve_key(profile_id) {
        if let Ok(client) = usage_http_client() {
            let coding_url = std::env::var("AGENTMUX_KIMI_USAGE_URL")
                .unwrap_or_else(|_| "https://api.kimi.com/coding/v1/usages".into());
            if let Ok(resp) = client.get(&coding_url).bearer_auth(&key).send().await {
                if resp.status().is_success() {
                    if let Ok(v) = resp.json::<Value>().await {
                        let parsed = parse_kimi_coding_usage(profile_id, &v, local.clone());
                        if !parsed.windows.is_empty() {
                            return parsed;
                        }
                    }
                }
            }
            let bal_url = std::env::var("AGENTMUX_KIMI_BALANCE_URL")
                .unwrap_or_else(|_| "https://api.moonshot.ai/v1/users/me/balance".into());
            if let Ok(resp) = client.get(&bal_url).bearer_auth(&key).send().await {
                if resp.status().is_success() {
                    if let Ok(v) = resp.json::<Value>().await {
                        return parse_moonshot_balance(profile_id, &v, local);
                    }
                }
            }
        }
    }
    ProviderUsage {
        agent: profile_id.into(),
        provider_name: "Kimi (Moonshot)".into(),
        plan_type: None,
        status: "unavailable".into(),
        source: "local_only".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: Some("Configure a Kimi Coding or Moonshot API key to view 5h/weekly quotas or balance.".into()),
        windows: Vec::new(),
        local,
    }
}
