//! OpenRouter API & OAuth PKCE provider (`https://openrouter.ai/api/v1`).

use super::*;

pub struct OpenRouter;

const DEFAULT_BASE: &str = "https://openrouter.ai/api/v1";
const DEFAULT_MODEL: &str = "anthropic/claude-sonnet-4.6";

pub(crate) fn resolve_key(profile_id: &str) -> Option<String> {
    if let Some(k) = crate::auth::load_api_key(profile_id) {
        return Some(k);
    }
    if let Some(t) = crate::auth::load_oauth_token(profile_id) {
        return Some(t.access_token);
    }
    if !profile_id.contains(':') {
        if let Ok(k) = std::env::var("OPENROUTER_API_KEY") {
            if !k.trim().is_empty() {
                return Some(k.trim().to_string());
            }
        }
    }
    None
}

impl Provider for OpenRouter {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            id: "openrouter".into(),
            name: "OpenRouter".into(),
            color: "#6467F2".into(),
            hint: "OpenRouter · openrouter.ai/api/v1".into(),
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
        if resolve_key("openrouter").is_some() {
            (true, "OPENROUTER_API_KEY / Keychain ready".into())
        } else {
            (false, "Save an OpenRouter API key or sign in via OAuth".into())
        }
    }

    fn configured(&self) -> bool {
        resolve_key("openrouter").is_some()
    }

    fn install(&self, _link: &Path) -> Result<String> {
        Ok("OpenRouter runs directly via AgentMux's native API runner — paste your API key or sign in with OAuth.".into())
    }

    fn uninstall(&self) -> Result<String> {
        let _ = crate::secrets::delete("api-key:openrouter");
        let _ = crate::secrets::delete("oauth-token:openrouter");
        Ok("Cleared OpenRouter credentials from Keychain.".into())
    }

    fn api_spec(
        &self,
        vault: &crate::vault::Vault,
        profile_id: &str,
        model_override: Option<&str>,
    ) -> Option<ApiSpec> {
        let key = resolve_key(profile_id)?;
        let default_base = std::env::var("AGENTMUX_OPENROUTER_BASE_URL").unwrap_or_else(|_| DEFAULT_BASE.into());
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
            extra_headers: vec![
                ("HTTP-Referer".into(), "https://agentmux.dev".into()),
                ("X-Title".into(), "AgentMux".into()),
            ],
        })
    }

    fn fetch_usage<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderUsage> + Send + 'a>> {
        let pid = profile_id.to_string();
        Box::pin(async move { fetch_openrouter_usage(vault, &pid).await })
    }

    fn ping<'a>(
        &'a self,
        _vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let pid = profile_id.to_string();
        Box::pin(async move { ping_openrouter(&pid).await })
    }
}

pub(crate) fn parse_openrouter_usage(
    agent: &str,
    credits_v: &Value,
    key_v: &Value,
    local: LocalUsageStats,
) -> ProviderUsage {
    let mut windows = Vec::new();
    let cd = &credits_v["data"];
    let total_credits = cd["total_credits"].as_f64();
    let total_usage = cd["total_usage"].as_f64();
    if let (Some(tc), Some(tu)) = (total_credits, total_usage) {
        let pct = if tc > 0.0 {
            Some(((tu / tc) * 100.0).clamp(0.0, 100.0))
        } else {
            None
        };
        windows.push(UsageWindow {
            id: "openrouter_credits".into(),
            label: "Credits used".into(),
            period: "custom".into(),
            used_percent: pct,
            used_amount: Some(tu),
            limit_amount: Some(tc),
            unit: Some("USD".into()),
            resets_at: None,
            scope: None,
        });
    }
    let kd = &key_v["data"];
    if let (Some(lim), Some(rem)) = (kd["limit"].as_f64(), kd["limit_remaining"].as_f64()) {
        if lim > 0.0 {
            let used = (lim - rem).max(0.0);
            windows.push(UsageWindow {
                id: "openrouter_key_limit".into(),
                label: "API key limit".into(),
                period: kd["limit_reset"].as_str().unwrap_or("custom").into(),
                used_percent: Some(((used / lim) * 100.0).clamp(0.0, 100.0)),
                used_amount: Some(used),
                limit_amount: Some(lim),
                unit: Some("USD".into()),
                resets_at: None,
                scope: None,
            });
        }
    }
    let mut note_parts = Vec::new();
    if let (Some(tc), Some(tu)) = (total_credits, total_usage) {
        note_parts.push(format!("Remaining: ${:.2}", (tc - tu).max(0.0)));
    }
    if let Some(daily) = kd["usage_daily"].as_f64().filter(|&v| v > 0.0) {
        note_parts.push(format!("Today: ${daily:.2}"));
    }
    if let Some(weekly) = kd["usage_weekly"].as_f64().filter(|&v| v > 0.0) {
        note_parts.push(format!("Week: ${weekly:.2}"));
    }
    ProviderUsage {
        agent: agent.into(),
        provider_name: "OpenRouter".into(),
        plan_type: kd["is_free_tier"]
            .as_bool()
            .map(|f| if f { "free" } else { "credits" }.into()),
        status: if windows.is_empty() { "unavailable" } else { "ok" }.into(),
        source: "api".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: (!note_parts.is_empty()).then(|| note_parts.join(" · ")),
        windows,
        local,
    }
}

async fn ping_openrouter(profile_id: &str) -> ProviderHealth {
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
        return finish("not_configured", false, "Save an OpenRouter API key in Settings".into());
    };
    let url = std::env::var("AGENTMUX_OPENROUTER_CREDITS_URL")
        .unwrap_or_else(|_| "https://openrouter.ai/api/v1/credits".into());
    let Ok(client) = usage_http_client() else {
        return finish("offline", false, "HTTP client unavailable".into());
    };
    match client.get(&url).bearer_auth(&key).send().await {
        Ok(resp) if resp.status().is_success() => {
            let v: Value = resp.json().await.unwrap_or(Value::Null);
            let tc = v["data"]["total_credits"].as_f64().unwrap_or(0.0);
            let tu = v["data"]["total_usage"].as_f64().unwrap_or(0.0);
            finish(
                "online",
                true,
                format!("OpenRouter ready (${:.2} remaining)", (tc - tu).max(0.0)),
            )
        }
        Ok(resp) if matches!(resp.status().as_u16(), 401 | 403) => {
            finish("auth_error", false, "Invalid OpenRouter API key".into())
        }
        Ok(resp) => finish("offline", false, format!("OpenRouter returned HTTP {}", resp.status())),
        Err(e) => finish("offline", false, format!("OpenRouter unreachable: {e}")),
    }
}

async fn fetch_openrouter_usage(vault: &crate::vault::Vault, profile_id: &str) -> ProviderUsage {
    let local = vault.agent_usage_stats(profile_id).unwrap_or_default();
    if let Some(key) = resolve_key(profile_id) {
        let credits_url = std::env::var("AGENTMUX_OPENROUTER_CREDITS_URL")
            .unwrap_or_else(|_| "https://openrouter.ai/api/v1/credits".into());
        let key_url = std::env::var("AGENTMUX_OPENROUTER_KEY_URL")
            .unwrap_or_else(|_| "https://openrouter.ai/api/v1/key".into());
        if let Ok(client) = usage_http_client() {
            let (c_res, k_res) = tokio::join!(
                client.get(&credits_url).bearer_auth(&key).send(),
                client.get(&key_url).bearer_auth(&key).send(),
            );
            let credits_v = match c_res {
                Ok(r) if r.status().is_success() => r.json::<Value>().await.unwrap_or(Value::Null),
                _ => Value::Null,
            };
            let key_v = match k_res {
                Ok(r) if r.status().is_success() => r.json::<Value>().await.unwrap_or(Value::Null),
                _ => Value::Null,
            };
            if credits_v.is_object() || key_v.is_object() {
                return parse_openrouter_usage(profile_id, &credits_v, &key_v, local);
            }
        }
    }
    ProviderUsage {
        agent: profile_id.into(),
        provider_name: "OpenRouter".into(),
        plan_type: None,
        status: "unavailable".into(),
        source: "local_only".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: Some("Configure an OpenRouter API key to view live credits & key limits.".into()),
        windows: Vec::new(),
        local,
    }
}
