//! Z.ai / Zhipu GLM Coding Plan provider (`https://api.z.ai/api/coding/paas/v4`).

use super::*;

pub struct Zai;

const DEFAULT_BASE: &str = "https://api.z.ai/api/coding/paas/v4";
const DEFAULT_MODEL: &str = "glm-5";

pub(crate) fn resolve_key(profile_id: &str) -> Option<String> {
    if let Some(k) = crate::auth::load_api_key(profile_id) {
        return Some(k);
    }
    if let Some(t) = crate::auth::load_oauth_token(profile_id) {
        return Some(t.access_token);
    }
    if !profile_id.contains(':') {
        for var in ["ZAI_API_KEY", "GLM_API_KEY"] {
            if let Ok(k) = std::env::var(var) {
                if !k.trim().is_empty() {
                    return Some(k.trim().to_string());
                }
            }
        }
    }
    None
}

impl Provider for Zai {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            id: "zai".into(),
            name: "Z.ai (GLM)".into(),
            color: "#0EA5E9".into(),
            hint: "Z.ai GLM Coding Plan · api.z.ai/api/coding/paas/v4".into(),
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
        if resolve_key("zai").is_some() {
            (true, "ZAI_API_KEY / Keychain ready".into())
        } else {
            (false, "Save a Z.ai API key in Settings".into())
        }
    }

    fn configured(&self) -> bool {
        resolve_key("zai").is_some()
    }

    fn install(&self, _link: &Path) -> Result<String> {
        Ok("Z.ai runs directly via AgentMux's native API runner — paste your API key.".into())
    }

    fn uninstall(&self) -> Result<String> {
        let _ = crate::secrets::delete("api-key:zai");
        Ok("Cleared Z.ai API key from Keychain.".into())
    }

    fn api_spec(
        &self,
        vault: &crate::vault::Vault,
        profile_id: &str,
        model_override: Option<&str>,
    ) -> Option<ApiSpec> {
        let key = resolve_key(profile_id)?;
        let default_base = std::env::var("AGENTMUX_ZAI_BASE_URL")
            .or_else(|_| std::env::var("GLM_BASE_URL"))
            .unwrap_or_else(|_| DEFAULT_BASE.into());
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
        Box::pin(async move { fetch_zai_usage(vault, &pid).await })
    }

    fn ping<'a>(
        &'a self,
        _vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let pid = profile_id.to_string();
        Box::pin(async move { ping_zai(&pid).await })
    }
}

pub(crate) fn parse_zai_quota(agent: &str, v: &Value, local: LocalUsageStats) -> ProviderUsage {
    let mut windows = Vec::new();
    let data = &v["data"];
    if let Some(limits) = data["limits"].as_array() {
        for (i, item) in limits.iter().enumerate() {
            let ltype = item["type"].as_str().unwrap_or("TOKENS_LIMIT");
            let unit_num = item["unit"].as_i64().unwrap_or(0);
            let number = item["number"].as_i64().unwrap_or(0);
            let (label, period) = if ltype == "TIME_LIMIT" {
                ("MCP tools (1 month)".to_string(), "monthly")
            } else if unit_num == 3 || number == 5 {
                ("5-hour token pool".to_string(), "5h")
            } else if unit_num == 6 || number == 7 {
                ("Weekly token pool".to_string(), "weekly")
            } else {
                (format!("Limit {i}"), "custom")
            };
            let pct = item["percentage"].as_f64().or_else(|| {
                match (item["currentValue"].as_f64(), item["usage"].as_f64()) {
                    (Some(u), Some(tot)) if tot > 0.0 => Some((u / tot) * 100.0),
                    _ => None,
                }
            });
            windows.push(UsageWindow {
                id: format!("zai_{ltype}_{i}"),
                label,
                period: period.into(),
                used_percent: pct,
                used_amount: item["currentValue"].as_f64(),
                limit_amount: item["usage"].as_f64(),
                unit: Some(if ltype == "TIME_LIMIT" { "calls" } else { "tokens" }.into()),
                resets_at: item["nextResetTime"].as_i64().and_then(unix_ms_to_rfc3339),
                scope: None,
            });
        }
    }
    ProviderUsage {
        agent: agent.into(),
        provider_name: "Z.ai (GLM)".into(),
        plan_type: data["level"].as_str().map(String::from),
        status: if windows.is_empty() { "unavailable" } else { "ok" }.into(),
        source: "api".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: None,
        windows,
        local,
    }
}

async fn ping_zai(profile_id: &str) -> ProviderHealth {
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
        return finish("not_configured", false, "Save a Z.ai API key in Settings".into());
    };
    let url = std::env::var("AGENTMUX_ZAI_QUOTA_URL")
        .unwrap_or_else(|_| "https://api.z.ai/api/monitor/usage/quota/limit".into());
    let Ok(client) = usage_http_client() else {
        return finish("offline", false, "HTTP client unavailable".into());
    };
    // Z.ai quota endpoint accepts raw API key in Authorization header.
    match client.get(&url).header("Authorization", &key).send().await {
        Ok(resp) if resp.status().is_success() => {
            let v: Value = resp.json().await.unwrap_or(Value::Null);
            let tier = v["data"]["level"].as_str().unwrap_or("coding_plan");
            finish("online", true, format!("Z.ai GLM ready ({tier})"))
        }
        Ok(resp) if matches!(resp.status().as_u16(), 401 | 403) => {
            finish("auth_error", false, "Invalid Z.ai API key".into())
        }
        Ok(resp) => finish("offline", false, format!("Z.ai returned HTTP {}", resp.status())),
        Err(e) => finish("offline", false, format!("Z.ai unreachable: {e}")),
    }
}

async fn fetch_zai_usage(vault: &crate::vault::Vault, profile_id: &str) -> ProviderUsage {
    let local = vault.agent_usage_stats(profile_id).unwrap_or_default();
    if let Some(key) = resolve_key(profile_id) {
        let url = std::env::var("AGENTMUX_ZAI_QUOTA_URL")
            .unwrap_or_else(|_| "https://api.z.ai/api/monitor/usage/quota/limit".into());
        if let Ok(client) = usage_http_client() {
            if let Ok(resp) = client.get(&url).header("Authorization", &key).send().await {
                if resp.status().is_success() {
                    if let Ok(v) = resp.json::<Value>().await {
                        return parse_zai_quota(profile_id, &v, local);
                    }
                }
            }
        }
    }
    ProviderUsage {
        agent: profile_id.into(),
        provider_name: "Z.ai (GLM)".into(),
        plan_type: None,
        status: "unavailable".into(),
        source: "local_only".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: Some("Configure a Z.ai API key to view 5h/weekly GLM Coding Plan quotas.".into()),
        windows: Vec::new(),
        local,
    }
}
