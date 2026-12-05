use super::*;

/// Grok Bot: no headless CLI. Each bot (`grok`, `grok:<slug>`) is its own contact with its own
/// token, and is woken by a webhook (`webhook.rs`) or picks questions up through `mux_inbox`.
/// Over the tunnel it gets only the tools in `gateway::REMOTE_TOOLS` (+ `ASK_TOOLS` when allowed).
pub struct Grok;

impl Provider for Grok {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: "grok".into(), name: "Grok Bot".into(), color: "#000000".into(), hint: "MCP stdio · added in Grok Bot settings".into() }
    }
    fn caps(&self) -> Capabilities {
        Capabilities {
            multi_instance: true,
            remote_access: true,
            wake: "webhook",
            context_hook: false,
            default_connection: "webhook",
            supported_connections: &["webhook", "inbox"],
        }
    }
    fn detect(&self) -> (bool, String) {
        (Path::new("/Applications/Grok Bot.app").exists(), "Grok Bot app (add AgentMux in its MCP settings)".into())
    }
    fn configured(&self) -> bool {
        false
    }
    fn install(&self, link: &Path) -> Result<String> {
        Ok(format!(
            "Grok Bot keeps MCP servers in its own settings, so add this by hand:\n  Grok Bot → Settings → MCP → Add server (stdio)\n  Command: {}\n  Args:    mcp --agent grok",
            link.display()
        ))
    }
    fn uninstall(&self) -> Result<String> {
        Ok("Remove the AgentMux server in that app's MCP settings.".into())
    }
    fn fetch_usage<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderUsage> + Send + 'a>> {
        let pid = profile_id.to_string();
        Box::pin(async move {
            let local = vault.agent_usage_stats(&pid).unwrap_or_default();
            let (asks_1h, tickets_7d) = vault.agent_ticket_counts(&pid).unwrap_or((0, 0));
            let max_hourly = crate::gateway::MAX_ASKS_PER_HOUR as f64;
            let pct = ((asks_1h as f64 / max_hourly) * 100.0).min(100.0);
            ProviderUsage {
                agent: pid,
                provider_name: "Grok Bot".into(),
                plan_type: Some("webhook".into()),
                status: "ok".into(),
                source: "local_only".into(),
                fetched_at: chrono::Utc::now().to_rfc3339(),
                note: Some("xAI / Grok Bot does not expose a subscription quota endpoint over MCP; showing AgentMux hourly ask budget and ticket activity.".into()),
                windows: vec![
                    UsageWindow {
                        id: "hourly_asks".into(),
                        label: "Hourly ask budget".into(),
                        period: "hourly".into(),
                        used_percent: Some(pct),
                        used_amount: Some(asks_1h as f64),
                        limit_amount: Some(max_hourly),
                        unit: Some("asks/hr".into()),
                        resets_at: None,
                        scope: None,
                    },
                    UsageWindow {
                        id: "tickets_7d".into(),
                        label: "Tickets handled (7d)".into(),
                        period: "weekly".into(),
                        used_percent: None,
                        used_amount: Some(tickets_7d as f64),
                        limit_amount: None,
                        unit: Some("tickets".into()),
                        resets_at: None,
                        scope: None,
                    },
                ],
                local,
            }
        })
    }
    fn ping<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let t0 = std::time::Instant::now();
        let pid = profile_id.to_string();
        let url_key = crate::webhook::url_setting(&pid);
        let url = vault.setting(&url_key).ok().flatten().filter(|s| !s.trim().is_empty());
        let secret_key = crate::webhook::secret_name(&pid);
        let secret_res = crate::secrets::get(&secret_key);
        let tunnel_host = vault
            .setting("tunnel.verified_host")
            .ok()
            .flatten()
            .or_else(|| vault.setting("tunnel.cf_hostname").ok().flatten())
            .filter(|s| !s.trim().is_empty());
        let wake_kind = vault
            .providers()
            .ok()
            .and_then(|ps| ps.into_iter().find(|p| p["id"].as_str() == Some(pid.as_str())))
            .and_then(|p| p["wakeKind"].as_str().map(String::from))
            .unwrap_or_else(|| "inbox".into());
        let registered = vault
            .providers()
            .ok()
            .and_then(|ps| ps.into_iter().find(|p| p["id"].as_str() == Some(pid.as_str())))
            .and_then(|p| p["registered"].as_bool())
            .unwrap_or(false);

        let (status, reachable, detail) = if let Some(u) = url {
            match secret_res {
                Err(e) => (
                    "auth_error",
                    false,
                    format!("Webhook key unreachable ({e}) — re-save key in Bot settings or run signed AgentMux.app"),
                ),
                Ok(None) => (
                    "not_configured",
                    false,
                    "Webhook URL is saved but webhook key is missing".into(),
                ),
                Ok(Some(_)) => {
                    let is_public = u.starts_with("https://") && !u.contains("127.0.0.1") && !u.contains("localhost");
                    if is_public && tunnel_host.is_none() {
                        ("offline", false, "Webhook ready, but Public Access tunnel is not configured".into())
                    } else {
                        ("online", true, format!("Webhook ready ({wake_kind})"))
                    }
                }
            }
        } else if registered {
            ("inbox_only", true, "No webhook URL — polls AgentMux inbox when active".into())
        } else {
            ("inbox_only", true, "Inbox ready — waiting for Grok Bot's first MCP connection".into())
        };

        Box::pin(async move {
            ProviderHealth {
                agent: pid,
                status: status.into(),
                reachable,
                detail,
                checked_at: chrono::Utc::now().to_rfc3339(),
                latency_ms: t0.elapsed().as_millis() as u64,
                open_tickets: 0,
                waiting_ticket: None,
                waiting_secs: None,
            }
        })
    }
}
