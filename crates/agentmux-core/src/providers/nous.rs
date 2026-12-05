//! Nous Portal (`portal.nousresearch.com`) standalone provider.
//!
//! Supports both Nous Portal subscription OAuth (imported from Keychain or `~/.hermes/auth.json`)
//! and pay-as-you-go Portal Inference API keys (`https://inference-api.nousresearch.com/v1`).

use super::*;

pub struct Nous;

const DEFAULT_INFERENCE_URL: &str = "https://inference-api.nousresearch.com/v1";
const DEFAULT_MODEL: &str = "anthropic/claude-sonnet-4.6";

pub(crate) fn resolve_nous_auth(vault: &crate::vault::Vault, profile_id: &str) -> Option<(String, bool)> {
    let method = family_connection_method(vault, profile_id);
    if method == "api_key" {
        if let Some(k) = crate::auth::load_api_key(profile_id) {
            return Some((k, false));
        }
    }
    if let Some(tok) = crate::auth::load_oauth_token(profile_id) {
        return Some((tok.access_token, true));
    }
    if let Some(k) = crate::auth::load_api_key(profile_id) {
        return Some((k, false));
    }
    if !profile_id.contains(':') {
        if let Ok(k) = std::env::var("NOUS_API_KEY") {
            if !k.trim().is_empty() {
                return Some((k.trim().to_string(), false));
            }
        }
        if let Some(tok) = super::hermes::read_nous_token_from_hermes_auth() {
            return Some((tok, true));
        }
    }
    None
}

impl Provider for Nous {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            id: "nous".into(),
            name: "Nous Portal".into(),
            color: "#6366F1".into(),
            hint: "Nous Portal · OAuth or inference-api.nousresearch.com".into(),
        }
    }

    fn caps(&self) -> Capabilities {
        Capabilities {
            multi_instance: false,
            remote_access: false,
            wake: "api",
            context_hook: false,
            default_connection: "oauth",
            supported_connections: &["oauth", "api_key"],
        }
    }

    fn detect(&self) -> (bool, String) {
        let has_hermes_nous = super::hermes::read_nous_token_from_hermes_auth().is_some();
        let has_key = crate::auth::load_oauth_token("nous").is_some()
            || crate::auth::load_api_key("nous").is_some()
            || std::env::var("NOUS_API_KEY").is_ok_and(|v| !v.trim().is_empty());
        if has_hermes_nous || has_key {
            (true, "Nous Portal credentials ready".into())
        } else {
            (false, "Sign in with Nous Portal OAuth or paste a Portal API key".into())
        }
    }

    fn configured(&self) -> bool {
        self.detect().0
    }

    fn install(&self, _link: &Path) -> Result<String> {
        Ok("Nous Portal runs directly via AgentMux's native API runner — sign in via OAuth or save a Portal API key.".into())
    }

    fn uninstall(&self) -> Result<String> {
        let _ = crate::secrets::delete("oauth-token:nous");
        let _ = crate::secrets::delete("api-key:nous");
        Ok("Cleared Nous Portal credentials from Keychain.".into())
    }

    fn api_spec(
        &self,
        vault: &crate::vault::Vault,
        profile_id: &str,
        model_override: Option<&str>,
    ) -> Option<ApiSpec> {
        let (cred, _is_oauth) = resolve_nous_auth(vault, profile_id)?;
        let default_base = std::env::var("AGENTMUX_NOUS_INFERENCE_URL")
            .unwrap_or_else(|_| DEFAULT_INFERENCE_URL.to_string());
        let base_url = crate::auth::effective_base_url(vault, profile_id, &default_base);
        let raw_model = model_override
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or(DEFAULT_MODEL);
        let (model, effort) = super::hermes::split_model_effort(raw_model);
        Some(ApiSpec {
            protocol: ApiProtocol::OpenAiChat,
            base_url,
            auth: ApiAuth::Bearer(cred),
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
        Box::pin(async move { fetch_nous_usage(vault, &pid).await })
    }

    fn ping<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let pid = profile_id.to_string();
        Box::pin(async move { ping_nous(vault, &pid).await })
    }
}

async fn ping_nous(vault: &crate::vault::Vault, profile_id: &str) -> ProviderHealth {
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
    let Some((cred, is_oauth)) = resolve_nous_auth(vault, profile_id) else {
        return finish(
            "not_configured",
            false,
            "Sign in to Nous Portal via OAuth, `hermes setup --portal`, or paste a Portal API key".into(),
        );
    };
    let Ok(client) = usage_http_client() else {
        return finish("offline", false, "HTTP client unavailable".into());
    };
    if is_oauth {
        let url = std::env::var("AGENTMUX_NOUS_ACCOUNT_URL")
            .unwrap_or_else(|_| "https://portal.nousresearch.com/api/oauth/account".into());
        match client.get(&url).bearer_auth(&cred).send().await {
            Ok(resp) if resp.status().is_success() => {
                let v: Value = resp.json().await.unwrap_or(Value::Null);
                let tier = v["account_tier"]
                    .as_str()
                    .or_else(|| v["subscription"]["tier"].as_str())
                    .unwrap_or("portal");
                let email = v["user"]["email"].as_str().unwrap_or("");
                let msg = if email.is_empty() {
                    format!("Nous Portal OAuth ready ({tier})")
                } else {
                    format!("Nous Portal ({tier}) · {email}")
                };
                finish("online", true, msg)
            }
            Ok(resp) if matches!(resp.status().as_u16(), 401 | 403) => finish(
                "auth_error",
                false,
                "Nous Portal OAuth token expired — re-authenticate or run `hermes portal`".into(),
            ),
            Ok(resp) => finish("offline", false, format!("Nous Portal returned HTTP {}", resp.status())),
            Err(e) => finish("offline", false, format!("Nous Portal unreachable: {e}")),
        }
    } else {
        let default_base = std::env::var("AGENTMUX_NOUS_INFERENCE_URL")
            .unwrap_or_else(|_| DEFAULT_INFERENCE_URL.to_string());
        let base = crate::auth::effective_base_url(vault, profile_id, &default_base);
        let url = format!("{}/models", base.trim_end_matches('/'));
        match client.get(&url).bearer_auth(&cred).send().await {
            Ok(resp) if resp.status().is_success() => {
                finish("online", true, "Nous Inference API key verified".into())
            }
            Ok(resp) if matches!(resp.status().as_u16(), 401 | 403) => {
                finish("auth_error", false, "Invalid Nous Portal API key".into())
            }
            Ok(resp) => finish("offline", false, format!("Nous API returned HTTP {}", resp.status())),
            Err(e) => finish("offline", false, format!("Nous API unreachable: {e}")),
        }
    }
}

async fn fetch_nous_usage(vault: &crate::vault::Vault, profile_id: &str) -> ProviderUsage {
    let local = vault.agent_usage_stats(profile_id).unwrap_or_default();
    if let Some((cred, is_oauth)) = resolve_nous_auth(vault, profile_id) {
        if is_oauth {
            if let Some(u) = super::hermes::fetch_nous_portal_usage(profile_id, "Nous Portal", &cred, local.clone()).await {
                return u;
            }
        }
        return ProviderUsage {
            agent: profile_id.into(),
            provider_name: "Nous Portal".into(),
            plan_type: Some(if is_oauth { "portal" } else { "api_key" }.into()),
            status: if is_oauth { "unavailable" } else { "unsupported" }.into(),
            source: "local_only".into(),
            fetched_at: chrono::Utc::now().to_rfc3339(),
            note: Some(if is_oauth {
                "Could not reach portal.nousresearch.com/api/oauth/account; showing local run telemetry.".into()
            } else {
                "Nous Inference API keys bill pay-as-you-go credits (check portal.nousresearch.com/billing).".into()
            }),
            windows: Vec::new(),
            local,
        };
    }
    ProviderUsage {
        agent: profile_id.into(),
        provider_name: "Nous Portal".into(),
        plan_type: None,
        status: "unavailable".into(),
        source: "local_only".into(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
        note: Some("No Nous Portal OAuth session or API key configured.".into()),
        windows: Vec::new(),
        local,
    }
}
