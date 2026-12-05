//! DeepSeek API provider (`https://api.deepseek.com/v1`).

use super::*;

pub struct DeepSeek;

const DEFAULT_BASE: &str = "https://api.deepseek.com/v1";
const DEFAULT_MODEL: &str = "deepseek-chat";

pub(crate) fn resolve_key(profile_id: &str) -> Option<String> {
    if let Some(k) = crate::auth::load_api_key(profile_id) {
        return Some(k);
    }
    if let Some(t) = crate::auth::load_oauth_token(profile_id) {
        return Some(t.access_token);
    }
    if !profile_id.contains(':') {
        if let Ok(k) = std::env::var("DEEPSEEK_API_KEY") {
            if !k.trim().is_empty() {
                return Some(k.trim().to_string());
            }
        }
    }
    None
}

impl Provider for DeepSeek {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            id: "deepseek".into(),
            name: "DeepSeek".into(),
            color: "#4D6BFE".into(),
            hint: "DeepSeek API · api.deepseek.com".into(),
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
        if resolve_key("deepseek").is_some() {
            (true, "DEEPSEEK_API_KEY / Keychain ready".into())
        } else {
            (false, "Save a DeepSeek API key in Settings".into())
        }
    }

    fn configured(&self) -> bool {
        resolve_key("deepseek").is_some()
    }

    fn install(&self, _link: &Path) -> Result<String> {
        Ok("DeepSeek runs directly via AgentMux's native API runner — paste your API key.".into())
    }

    fn uninstall(&self) -> Result<String> {
        let _ = crate::secrets::delete("api-key:deepseek");
        Ok("Cleared DeepSeek API key from Keychain.".into())
    }

    fn api_spec(
        &self,
        vault: &crate::vault::Vault,
        profile_id: &str,
        model_override: Option<&str>,
    ) -> Option<ApiSpec> {
        let key = resolve_key(profile_id)?;
        let default_base = std::env::var("AGENTMUX_DEEPSEEK_BASE_URL").unwrap_or_else(|_| DEFAULT_BASE.into());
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
        Box::pin(async move { fetch_deepseek_usage(vault, &pid).await })
    }

    fn ping<'a>(
        &'a self,
        _vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let pid = profile_id.to_string();
        Box::pin(async move { ping_deepseek(&pid).await })
    }
}

pub(crate) fn parse_deepseek_balance(agent: &str, v: &Value, local: LocalUsageStats) -> ProviderUsage {
    let mut windows = Vec::new();
    let available = v["is_available"].as_bool().unwrap_or(true);
    if let Some(arr) = v["balance_infos"].as_array() {
        for (i, b) in arr.iter().enumerate() {
            let cur = b["currency"].as_str().unwrap_or("USD");
            let total = b["total_balance"]
                .as_f64()
                .or_else(|| b["total_balance"].as_str().and_then(|s| s.parse().ok()));
            if let Some(bal) = total {
                windows.push(UsageWindow {
                    id: format!("balance_{i}_{cur}"),
                    label: format!("Balance ({cur})"),
                    period: "custom".into(),
                    used_percent: None,
                    used_amount: Some(bal),
                    limit_amount: None,
                    unit: Some(cur.to_string()),
                    resets_at: None,
                    scope: None,
                });
            }
        }
    }
    ProviderUsage {
        agent: agent.into(),
        provider_name: "DeepSeek".into(),
        plan_type: Some(if available { "active" } else { "depleted" }.into()),
        status: if windows.is_empty() { "unavailable" } else { "ok" }.into(),
        source: "api".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: (!available).then(|| "DeepSeek account balance is depleted.".into()),
        windows,
        local,
    }
}

async fn ping_deepseek(profile_id: &str) -> ProviderHealth {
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
        return finish("not_configured", false, "Save a DeepSeek API key in Settings".into());
    };
    let url = std::env::var("AGENTMUX_DEEPSEEK_BALANCE_URL")
        .unwrap_or_else(|_| "https://api.deepseek.com/user/balance".into());
    let Ok(client) = usage_http_client() else {
        return finish("offline", false, "HTTP client unavailable".into());
    };
    match client.get(&url).bearer_auth(&key).send().await {
        Ok(resp) if resp.status().is_success() => {
            let v: Value = resp.json().await.unwrap_or(Value::Null);
            let bal = v["balance_infos"][0]["total_balance"].as_str().unwrap_or("");
            let cur = v["balance_infos"][0]["currency"].as_str().unwrap_or("");
            if v["is_available"].as_bool() == Some(false) {
                finish("auth_error", false, format!("DeepSeek balance depleted ({bal} {cur})"))
            } else {
                let msg = if bal.is_empty() {
                    "DeepSeek API ready".into()
                } else {
                    format!("DeepSeek ready ({bal} {cur})")
                };
                finish("online", true, msg)
            }
        }
        Ok(resp) if matches!(resp.status().as_u16(), 401 | 403) => {
            finish("auth_error", false, "Invalid DeepSeek API key".into())
        }
        Ok(resp) => finish("offline", false, format!("DeepSeek returned HTTP {}", resp.status())),
        Err(e) => finish("offline", false, format!("DeepSeek unreachable: {e}")),
    }
}

async fn fetch_deepseek_usage(vault: &crate::vault::Vault, profile_id: &str) -> ProviderUsage {
    let local = vault.agent_usage_stats(profile_id).unwrap_or_default();
    if let Some(key) = resolve_key(profile_id) {
        let url = std::env::var("AGENTMUX_DEEPSEEK_BALANCE_URL")
            .unwrap_or_else(|_| "https://api.deepseek.com/user/balance".into());
        if let Ok(client) = usage_http_client() {
            if let Ok(resp) = client.get(&url).bearer_auth(&key).send().await {
                if resp.status().is_success() {
                    if let Ok(v) = resp.json::<Value>().await {
                        return parse_deepseek_balance(profile_id, &v, local);
                    }
                }
            }
        }
    }
    ProviderUsage {
        agent: profile_id.into(),
        provider_name: "DeepSeek".into(),
        plan_type: None,
        status: "unavailable".into(),
        source: "local_only".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: Some("Configure a DeepSeek API key to view balance.".into()),
        windows: Vec::new(),
        local,
    }
}
