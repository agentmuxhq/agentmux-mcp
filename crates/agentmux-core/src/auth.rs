//! Per-profile authentication: OAuth 2.0 PKCE loopback, Keychain token store, and isolated CLI
//! environment injection.
//!
//! Tokens live strictly in the OS keychain (`oauth-token:<profile_id>` via [`crate::secrets`]) and
//! are never written to SQLite or markdown exports.

use crate::core::Core;
use crate::{providers, secrets, vault::Vault};
use anyhow::{anyhow, bail, Result};
use axum::extract::Query;
use axum::response::Html;
use axum::routing::get;
use axum::Router;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;

fn token_secret_name(profile_id: &str) -> String {
    format!("oauth-token:{profile_id}")
}

fn api_key_secret_name(profile_id: &str) -> String {
    format!("api-key:{profile_id}")
}

pub fn save_api_key(
    vault: &Vault,
    profile_id: &str,
    api_key: &str,
    base_url: Option<&str>,
) -> Result<Value> {
    if !vault.is_agent(profile_id) {
        bail!("unknown profile '{profile_id}'");
    }
    let key = api_key.trim();
    if key.is_empty() {
        bail!("api_key is empty");
    }
    secrets::set(&api_key_secret_name(profile_id), key)?;
    if let Some(u) = base_url.map(str::trim) {
        if u.is_empty() {
            let _ = vault.del_setting(&format!("provider.{profile_id}.base_url"));
        } else {
            let valid = validate_endpoint(u, "base_url")?;
            vault.set_setting(&format!("provider.{profile_id}.base_url"), &valid)?;
        }
    }
    let fam = providers::family_of(profile_id);
    vault.set_provider_auth_status(profile_id, Some("authenticated"), Some(fam))?;
    vault.mark_connected(profile_id)?;
    auth_status(vault, profile_id)
}

pub fn load_api_key(profile_id: &str) -> Option<String> {
    secrets::get(&api_key_secret_name(profile_id))
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn effective_base_url(vault: &Vault, profile_id: &str, default: &str) -> String {
    let fam = providers::family_of(profile_id);
    vault
        .setting(&format!("provider.{profile_id}.base_url"))
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            vault
                .setting(&format!("provider.{fam}.base_url"))
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| default.to_string())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OAuthTokenRecord {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub account_label: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OAuthClientConfig {
    pub auth_url: String,
    pub token_url: String,
    pub client_id: String,
    pub scopes: String,
}

pub fn default_oauth_template(family: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match providers::family_of(family) {
        "claude" => Some((
            "https://claude.ai/oauth/authorize",
            "https://console.anthropic.com/v1/oauth/token",
            "org:create_api_key user:profile user:inference",
        )),
        "chatgpt" => Some((
            "https://auth.openai.com/oauth/authorize",
            "https://auth.openai.com/oauth/token",
            "openid profile email offline_access",
        )),
        "gemini" => Some((
            "https://accounts.google.com/o/oauth2/v2/auth",
            "https://oauth2.googleapis.com/token",
            "openid email profile https://www.googleapis.com/auth/cloud-platform",
        )),
        "hermes" | "nous" => Some((
            "https://portal.nousresearch.com/oauth/authorize",
            "https://portal.nousresearch.com/api/oauth/token",
            "openid profile email offline_access",
        )),
        "openrouter" => Some((
            "https://openrouter.ai/auth",
            "https://openrouter.ai/api/v1/auth/keys",
            "",
        )),
        _ => None,
    }
}

pub fn oauth_client_config(vault: &Vault, family: &str) -> Option<OAuthClientConfig> {
    let fam = providers::family_of(family);
    let tpl = default_oauth_template(fam);
    let auth_url = vault
        .setting(&format!("oauth.{fam}.auth_url"))
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| tpl.map(|t| t.0.to_string()))?;
    let token_url = vault
        .setting(&format!("oauth.{fam}.token_url"))
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| tpl.map(|t| t.1.to_string()))?;
    let client_id = vault
        .setting(&format!("oauth.{fam}.client_id"))
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())?;
    let scopes = vault
        .setting(&format!("oauth.{fam}.scopes"))
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| tpl.map(|t| t.2.to_string()))
        .unwrap_or_default();
    Some(OAuthClientConfig {
        auth_url,
        token_url,
        client_id,
        scopes,
    })
}

fn validate_endpoint(raw: &str, label: &str) -> Result<String> {
    let trimmed = raw.trim();
    let u = reqwest::Url::parse(trimmed).map_err(|e| anyhow!("{label} is not a valid URL: {e}"))?;
    let loopback = matches!(u.host_str(), Some("127.0.0.1") | Some("localhost") | Some("[::1]"));
    match u.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => bail!("{label} must use https (http allowed only on loopback for local tests)"),
    }
    Ok(trimmed.to_string())
}

pub fn configure_oauth_client(
    vault: &Vault,
    family: &str,
    auth_url: Option<&str>,
    token_url: Option<&str>,
    client_id: &str,
    scopes: Option<&str>,
) -> Result<Value> {
    let fam = providers::family_of(family);
    if providers::get(fam).is_none() {
        bail!("unknown provider family '{family}'");
    }
    let cid = client_id.trim();
    if cid.is_empty() {
        bail!("client_id is required");
    }
    if let Some(a) = auth_url.map(str::trim).filter(|s| !s.is_empty()) {
        let valid = validate_endpoint(a, "auth_url")?;
        vault.set_setting(&format!("oauth.{fam}.auth_url"), &valid)?;
    }
    if let Some(t) = token_url.map(str::trim).filter(|s| !s.is_empty()) {
        let valid = validate_endpoint(t, "token_url")?;
        vault.set_setting(&format!("oauth.{fam}.token_url"), &valid)?;
    }
    vault.set_setting(&format!("oauth.{fam}.client_id"), cid)?;
    if let Some(sc) = scopes {
        vault.set_setting(&format!("oauth.{fam}.scopes"), sc.trim())?;
    }
    let cfg = oauth_client_config(vault, fam);
    Ok(json!({
        "family": fam,
        "configured": cfg.is_some(),
        "authUrl": cfg.as_ref().map(|c| c.auth_url.clone()),
        "tokenUrl": cfg.as_ref().map(|c| c.token_url.clone()),
        "clientId": cfg.as_ref().map(|c| c.client_id.clone()),
        "scopes": cfg.as_ref().map(|c| c.scopes.clone()),
    }))
}

pub fn save_oauth_token(
    vault: &Vault,
    profile_id: &str,
    access_token: &str,
    refresh_token: Option<&str>,
    expires_at: Option<&str>,
    account_label: Option<&str>,
) -> Result<Value> {
    if !vault.is_agent(profile_id) {
        bail!("unknown profile '{profile_id}'");
    }
    let tok = access_token.trim();
    if tok.is_empty() {
        bail!("access_token is empty");
    }
    let rec = OAuthTokenRecord {
        access_token: tok.to_string(),
        refresh_token: refresh_token.map(str::trim).filter(|s| !s.is_empty()).map(String::from),
        expires_at: expires_at.map(str::trim).filter(|s| !s.is_empty()).map(String::from),
        scope: None,
        account_label: account_label.map(str::trim).filter(|s| !s.is_empty()).map(String::from),
    };
    let json_str = serde_json::to_string(&rec)?;
    secrets::set(&token_secret_name(profile_id), &json_str)?;
    let fam = providers::family_of(profile_id);
    vault.set_provider_auth_status(profile_id, Some("authenticated"), Some(fam))?;
    vault.mark_connected(profile_id)?;
    auth_status(vault, profile_id)
}

pub fn load_oauth_token(profile_id: &str) -> Option<OAuthTokenRecord> {
    let raw = secrets::get(&token_secret_name(profile_id)).ok().flatten()?;
    if let Ok(rec) = serde_json::from_str::<OAuthTokenRecord>(&raw) {
        if !rec.access_token.trim().is_empty() {
            return Some(rec);
        }
    }
    (!raw.trim().is_empty()).then(|| OAuthTokenRecord {
        access_token: raw.trim().to_string(),
        refresh_token: None,
        expires_at: None,
        scope: None,
        account_label: None,
    })
}

pub fn clear_profile_auth(vault: &Vault, profile_id: &str) -> Result<Value> {
    let _ = secrets::delete(&token_secret_name(profile_id));
    let _ = secrets::delete(&api_key_secret_name(profile_id));
    vault.set_provider_auth_status(profile_id, Some("signed_out"), None)?;
    auth_status(vault, profile_id)
}

pub fn auth_status(vault: &Vault, profile_id: &str) -> Result<Value> {
    let row = vault
        .providers()?
        .into_iter()
        .find(|p| p["id"] == profile_id)
        .ok_or_else(|| anyhow!("unknown profile '{profile_id}'"))?;
    let fam = row["family"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| providers::family_of(profile_id))
        .to_string();
    let method = row["connectionMethod"]
        .as_str()
        .map(String::from)
        .unwrap_or_else(|| providers::family_connection_method(vault, &fam));
    let tok = load_oauth_token(profile_id);
    let api_key = load_api_key(profile_id);
    let base_url = vault
        .setting(&format!("provider.{profile_id}.base_url"))
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());
    let cfg = oauth_client_config(vault, &fam);
    let tpl = default_oauth_template(&fam);
    Ok(json!({
        "profileId": profile_id,
        "family": fam,
        "connectionMethod": method,
        "authenticated": tok.is_some() || api_key.is_some() || row["authStatus"].as_str() == Some("authenticated"),
        "hasApiKey": api_key.is_some(),
        "baseUrl": base_url,
        "accountLabel": tok.as_ref().and_then(|t| t.account_label.clone()),
        "expiresAt": tok.as_ref().and_then(|t| t.expires_at.clone()),
        "isolatedDir": row["profileDir"],
        "hasClientConfig": cfg.is_some(),
        "oauthConfig": {
            "authUrl": cfg.as_ref().map(|c| c.auth_url.clone()).or_else(|| tpl.map(|t| t.0.to_string())),
            "tokenUrl": cfg.as_ref().map(|c| c.token_url.clone()).or_else(|| tpl.map(|t| t.1.to_string())),
            "clientId": cfg.as_ref().map(|c| c.client_id.clone()),
            "scopes": cfg.as_ref().map(|c| c.scopes.clone()).or_else(|| tpl.map(|t| t.2.to_string())),
        }
    }))
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

/// Start an RFC 7636 PKCE OAuth 2.0 loopback flow for `profile_id`.
/// Binds a temporary `127.0.0.1:0` HTTP callback server, returns the authorization URL, and
/// exchanges the callback code at `token_url` in the background, persisting the resulting token
/// into the macOS Keychain (`oauth-token:<profile_id>`).
pub async fn start_pkce_flow(core: &Arc<Core>, profile_id: &str, open_browser: bool) -> Result<Value> {
    if !core.vault.is_agent(profile_id) {
        bail!("unknown profile '{profile_id}'");
    }
    let fam = providers::family_of(profile_id);
    let cfg = oauth_client_config(&core.vault, fam).ok_or_else(|| {
        anyhow!("OAuth client_id is not configured for '{fam}'. Configure OAuth Client settings first (or paste a token directly).")
    })?;

    let verifier = format!(
        "{}{}",
        URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes()),
        URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes())
    );
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let expected_state = URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/oauth/callback");

    let mut auth_u = reqwest::Url::parse(&cfg.auth_url)?;
    {
        let mut qp = auth_u.query_pairs_mut();
        qp.append_pair("response_type", "code");
        qp.append_pair("client_id", &cfg.client_id);
        qp.append_pair("redirect_uri", &redirect_uri);
        if !cfg.scopes.trim().is_empty() {
            qp.append_pair("scope", &cfg.scopes);
        }
        qp.append_pair("state", &expected_state);
        qp.append_pair("code_challenge", &challenge);
        qp.append_pair("code_challenge_method", "S256");
    }
    let authorize_url = auth_u.to_string();

    if open_browser {
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("open").arg(&authorize_url).spawn();
        #[cfg(target_os = "linux")]
        let _ = std::process::Command::new("xdg-open").arg(&authorize_url).spawn();
    }

    let core_bg = core.clone();
    let pid = profile_id.to_string();
    let ruri = redirect_uri.clone();
    let state_chk = expected_state.clone();
    tokio::spawn(async move {
        let (tx, mut rx) = oneshot::channel::<(String, String)>();
        let tx = Arc::new(std::sync::Mutex::new(Some(tx)));
        let st_expect = state_chk.clone();
        let app = Router::new().route(
            "/oauth/callback",
            get(move |Query(q): Query<CallbackQuery>| {
                let tx = tx.clone();
                let st_expect = st_expect.clone();
                async move {
                    if let Some(err) = q.error {
                        let desc = q.error_description.unwrap_or(err);
                        return Html(format!("<h3>OAuth failed</h3><p>{desc}</p>"));
                    }
                    let (Some(code), Some(state)) = (q.code, q.state) else {
                        return Html("<h3>OAuth failed</h3><p>Missing code or state.</p>".into());
                    };
                    if state != st_expect {
                        return Html("<h3>OAuth failed</h3><p>Invalid state parameter.</p>".into());
                    }
                    if let Some(sender) = tx.lock().unwrap().take() {
                        let _ = sender.send((code, state));
                    }
                    Html("<h3>AgentMux connected</h3><p>Authentication succeeded. You can close this tab and return to AgentMux.</p>".into())
                }
            }),
        );

        let server = axum::serve(listener, app).with_graceful_shutdown(async move {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(300)) => {}
                res = &mut rx => {
                    if let Ok((code, _)) = res {
                        let mut dummy = reqwest::Url::parse("http://localhost/").unwrap();
                        {
                            let mut qp = dummy.query_pairs_mut();
                            for (k, v) in [
                                ("grant_type", "authorization_code"),
                                ("code", code.as_str()),
                                ("redirect_uri", ruri.as_str()),
                                ("client_id", cfg.client_id.as_str()),
                                ("code_verifier", verifier.as_str()),
                            ] {
                                qp.append_pair(k, v);
                            }
                        }
                        let encoded = dummy.query().unwrap_or("").to_string();
                        if let Ok(http) = reqwest::Client::builder().timeout(Duration::from_secs(20)).build() {
                            if let Ok(resp) = http
                                .post(&cfg.token_url)
                                .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                                .body(encoded)
                                .send()
                                .await
                            {
                                if resp.status().is_success() {
                                    if let Ok(tok) = resp.json::<Value>().await {
                                        if let Some(at) = tok["access_token"].as_str() {
                                            let rt = tok["refresh_token"].as_str();
                                            let exp = tok["expires_in"].as_i64().map(|secs| {
                                                (chrono::Utc::now() + chrono::Duration::seconds(secs)).to_rfc3339()
                                            });
                                            let label = tok["email"].as_str().or_else(|| tok["account"].as_str());
                                            if save_oauth_token(&core_bg.vault, &pid, at, rt, exp.as_deref(), label).is_ok() {
                                                core_bg.emit("provider_connected", json!({"id": pid}));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });
        let _ = server.await;
    });

    Ok(json!({
        "profileId": profile_id,
        "authorizeUrl": authorize_url,
        "redirectUri": redirect_uri,
        "state": expected_state,
    }))
}

/// Process-scoped environment variables injected into a woken or resumed CLI run for `profile_id`
/// (isolated config dir and/or per-profile OAuth access token from macOS Keychain).
pub fn profile_env(vault: &Vault, profile_id: &str) -> Vec<(String, String)> {
    let mut env = vec![];
    let Some(row) = vault.providers().ok().and_then(|ps| ps.into_iter().find(|p| p["id"] == profile_id)) else {
        return env;
    };
    let fam = row["family"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| providers::family_of(profile_id));
    let method = row["connectionMethod"].as_str().unwrap_or("");
    env.push(("AGENTMUX_PROFILE".into(), profile_id.to_string()));

    if let Some(dir) = row["profileDir"].as_str().filter(|s| !s.trim().is_empty()) {
        let _ = std::fs::create_dir_all(dir);
        env.push(("AGENTMUX_PROFILE_DIR".into(), dir.to_string()));
        match fam {
            "claude" => env.push(("CLAUDE_CONFIG_DIR".into(), dir.to_string())),
            "chatgpt" => env.push(("CODEX_HOME".into(), dir.to_string())),
            "gemini" => env.push(("GEMINI_CLI_HOME".into(), dir.to_string())),
            "hermes" => env.push(("HERMES_HOME".into(), dir.to_string())),
            "cursor" => env.push(("CURSOR_CONFIG_DIR".into(), dir.to_string())),
            "opencode" => {
                env.push(("XDG_CONFIG_HOME".into(), dir.to_string()));
                env.push(("XDG_DATA_HOME".into(), dir.to_string()));
            }
            _ => {}
        }
    }

    if method == "oauth" {
        if let Some(tok) = load_oauth_token(profile_id) {
            env.push(("AGENTMUX_OAUTH_TOKEN".into(), tok.access_token.clone()));
            match fam {
                "claude" => env.push(("ANTHROPIC_AUTH_TOKEN".into(), tok.access_token)),
                "chatgpt" => env.push(("OPENAI_API_KEY".into(), tok.access_token)),
                "cursor" => env.push(("CURSOR_AUTH_TOKEN".into(), tok.access_token)),
                "gemini" => env.push(("GOOGLE_OAUTH_ACCESS_TOKEN".into(), tok.access_token)),
                _ => {}
            }
        }
    }
    env
}
