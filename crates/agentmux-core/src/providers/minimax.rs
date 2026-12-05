//! MiniMax API & Token/Coding Plan provider (`https://api.minimax.io/anthropic`).

use super::*;

pub struct MiniMax;

const DEFAULT_BASE: &str = "https://api.minimax.io/anthropic";
const DEFAULT_MODEL: &str = "MiniMax-M2.5";

pub(crate) fn resolve_key(profile_id: &str) -> Option<String> {
    if let Some(k) = crate::auth::load_api_key(profile_id) {
        return Some(k);
    }
    if let Some(t) = crate::auth::load_oauth_token(profile_id) {
        return Some(t.access_token);
    }
    if !profile_id.contains(':') {
        if let Ok(k) = std::env::var("MINIMAX_API_KEY") {
            if !k.trim().is_empty() {
                return Some(k.trim().to_string());
            }
        }
    }
    None
}

impl Provider for MiniMax {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            id: "minimax".into(),
            name: "MiniMax".into(),
            color: "#F43F5E".into(),
            hint: "MiniMax Coding Plan · api.minimax.io/anthropic".into(),
        }
    }

    fn caps(&self) -> Capabilities {
        Capabilities {
            multi_instance: false,
            remote_access: false,
            wake: "api",
            context_hook: false,
            default_connection: "api_key",
            supported_connections: &["api_key", "oauth"],
        }
    }

    fn detect(&self) -> (bool, String) {
        if resolve_key("minimax").is_some() {
            (true, "MINIMAX_API_KEY / Keychain ready".into())
        } else {
            (false, "Save a MiniMax API key in Settings".into())
        }
    }

    fn configured(&self) -> bool {
        resolve_key("minimax").is_some()
    }

    fn install(&self, _link: &Path) -> Result<String> {
        Ok("MiniMax runs directly via AgentMux's native API runner — paste your API key.".into())
    }

    fn uninstall(&self) -> Result<String> {
        let _ = crate::secrets::delete("api-key:minimax");
        let _ = crate::secrets::delete("oauth-token:minimax");
        Ok("Cleared MiniMax credentials from Keychain.".into())
    }

    fn api_spec(
        &self,
        vault: &crate::vault::Vault,
        profile_id: &str,
        model_override: Option<&str>,
    ) -> Option<ApiSpec> {
        let key = resolve_key(profile_id)?;
        let default_base = std::env::var("AGENTMUX_MINIMAX_BASE_URL").unwrap_or_else(|_| DEFAULT_BASE.into());
        let base_url = crate::auth::effective_base_url(vault, profile_id, &default_base);
        let raw_model = model_override
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or(DEFAULT_MODEL);
        let (model, effort) = super::hermes::split_model_effort(raw_model);
        Some(ApiSpec {
            protocol: ApiProtocol::AnthropicMessages,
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
        Box::pin(async move { fetch_minimax_usage(vault, &pid).await })
    }

    fn ping<'a>(
        &'a self,
        _vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let pid = profile_id.to_string();
        Box::pin(async move { ping_minimax(&pid).await })
    }
}

pub(crate) fn parse_minimax_remains(agent: &str, v: &Value, local: LocalUsageStats) -> ProviderUsage {
    let mut windows = Vec::new();
    if let Some(arr) = v["model_remains"].as_array() {
        for (i, item) in arr.iter().enumerate() {
            let model_name = item["model_name"].as_str().unwrap_or("general");
            let int_used_pct = item["current_interval_remaining_percent"]
                .as_f64()
                .map(|rem| (100.0 - rem).clamp(0.0, 100.0))
                .or_else(|| {
                    match (
                        item["current_interval_usage_count"].as_f64(),
                        item["current_interval_total_count"].as_f64(),
                    ) {
                        (Some(u), Some(t)) if t > 0.0 => Some((u / t) * 100.0),
                        _ => None,
                    }
                });
            if int_used_pct.is_some() {
                windows.push(UsageWindow {
                    id: format!("minimax_5h_{i}"),
                    label: format!("5-hour ({model_name})"),
                    period: "5h".into(),
                    used_percent: int_used_pct,
                    used_amount: item["current_interval_usage_count"].as_f64(),
                    limit_amount: item["current_interval_total_count"].as_f64(),
                    unit: Some("prompts".into()),
                    resets_at: item["end_time"].as_i64().and_then(unix_ms_to_rfc3339),
                    scope: Some(model_name.to_string()),
                });
            }
            let wk_used_pct = item["current_weekly_remaining_percent"]
                .as_f64()
                .map(|rem| (100.0 - rem).clamp(0.0, 100.0))
                .or_else(|| {
                    match (
                        item["current_weekly_usage_count"].as_f64(),
                        item["current_weekly_total_count"].as_f64(),
                    ) {
                        (Some(u), Some(t)) if t > 0.0 => Some((u / t) * 100.0),
                        _ => None,
                    }
                });
            if wk_used_pct.is_some() {
                windows.push(UsageWindow {
                    id: format!("minimax_weekly_{i}"),
                    label: format!("Weekly ({model_name})"),
                    period: "weekly".into(),
                    used_percent: wk_used_pct,
                    used_amount: item["current_weekly_usage_count"].as_f64(),
                    limit_amount: item["current_weekly_total_count"].as_f64(),
                    unit: Some("prompts".into()),
                    resets_at: item["weekly_end_time"].as_i64().and_then(unix_ms_to_rfc3339),
                    scope: Some(model_name.to_string()),
                });
            }
        }
    }
    ProviderUsage {
        agent: agent.into(),
        provider_name: "MiniMax".into(),
        plan_type: Some("token_plan".into()),
        status: if windows.is_empty() { "unavailable" } else { "ok" }.into(),
        source: "api".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: None,
        windows,
        local,
    }
}

async fn ping_minimax(profile_id: &str) -> ProviderHealth {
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
        return finish("not_configured", false, "Save a MiniMax API key in Settings".into());
    };
    let url = std::env::var("AGENTMUX_MINIMAX_USAGE_URL")
        .unwrap_or_else(|_| "https://www.minimax.io/v1/token_plan/remains".into());
    let Ok(client) = usage_http_client() else {
        return finish("offline", false, "HTTP client unavailable".into());
    };
    match client.get(&url).bearer_auth(&key).send().await {
        Ok(resp) if resp.status().is_success() => {
            finish("online", true, "MiniMax Token Plan API key ready".into())
        }
        Ok(resp) if matches!(resp.status().as_u16(), 401 | 403) => {
            finish("auth_error", false, "Invalid MiniMax API key".into())
        }
        Ok(resp) => finish("offline", false, format!("MiniMax returned HTTP {}", resp.status())),
        Err(e) => finish("offline", false, format!("MiniMax unreachable: {e}")),
    }
}

async fn fetch_minimax_usage(vault: &crate::vault::Vault, profile_id: &str) -> ProviderUsage {
    let local = vault.agent_usage_stats(profile_id).unwrap_or_default();
    if let Some(key) = resolve_key(profile_id) {
        let url = std::env::var("AGENTMUX_MINIMAX_USAGE_URL")
            .unwrap_or_else(|_| "https://www.minimax.io/v1/token_plan/remains".into());
        if let Ok(client) = usage_http_client() {
            if let Ok(resp) = client.get(&url).bearer_auth(&key).send().await {
                if resp.status().is_success() {
                    if let Ok(v) = resp.json::<Value>().await {
                        return parse_minimax_remains(profile_id, &v, local);
                    }
                }
            }
        }
    }
    ProviderUsage {
        agent: profile_id.into(),
        provider_name: "MiniMax".into(),
        plan_type: None,
        status: "unavailable".into(),
        source: "local_only".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: Some("Configure a MiniMax API key to view 5h/weekly Token Plan quotas.".into()),
        windows: Vec::new(),
        local,
    }
}
