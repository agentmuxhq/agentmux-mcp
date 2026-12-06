//! OpenCode (opencode.ai): a terminal coding agent. Connecting adds AgentMux as a local MCP
//! server in its global config; questions wake it headlessly with `opencode run`.

use super::*;
use crate::wakers::find_bin;

pub struct OpenCode;

/// `~/.config/opencode/opencode.json` (`AGENTMUX_OPENCODE_CONFIG` overrides it, for tests).
pub fn config_path() -> PathBuf {
    if let Ok(p) = std::env::var("AGENTMUX_OPENCODE_CONFIG") {
        return PathBuf::from(p);
    }
    dirs::home_dir().unwrap_or_default().join(".config/opencode/opencode.json")
}

fn binary() -> Option<PathBuf> {
    find_bin("opencode")
}

fn read() -> Option<Value> {
    std::fs::read_to_string(config_path()).ok().and_then(|s| serde_json::from_str(&s).ok())
}

/// Where AgentMux's entry goes. Current OpenCode keeps servers under `mcp.servers`; older
/// versions read `mcp.<name>` directly. Follow whichever the user's file already uses.
fn key_path(cfg: &Option<Value>) -> &'static str {
    let mcp = cfg.as_ref().map(|c| &c["mcp"]);
    let legacy = mcp.and_then(|m| m.as_object()).is_some_and(|m| !m.contains_key("servers") && m.values().any(|v| v.get("type").is_some()));
    if legacy { "mcp.agentmux" } else { "mcp.servers.agentmux" }
}

impl Provider for OpenCode {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: "opencode".into(), name: "OpenCode".into(), color: "#211E1E".into(), hint: "MCP stdio · ~/.config/opencode/opencode.json".into() }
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
            None => (config_path().exists(), "opencode CLI not found (install it from opencode.ai; needed to wake it)".into()),
        }
    }
    fn configured(&self) -> bool {
        read().is_some_and(|v| v["mcp"]["servers"]["agentmux"].is_object() || v["mcp"]["agentmux"].is_object())
    }
    fn install(&self, link: &Path) -> Result<String> {
        let cfg = read();
        let path = key_path(&cfg);
        let mut entry = json!({"type": "local", "command": [link.to_string_lossy(), "mcp", "--agent", "opencode"]});
        if path == "mcp.agentmux" {
            entry["enabled"] = json!(true); // the older format's switch
        }
        json_merge_server(&config_path(), path, entry, "Restart OpenCode to load it.")
    }
    fn uninstall(&self) -> Result<String> {
        // Only touch keys that exist, so an older-format file never gains an empty `servers`.
        if let Some(v) = read() {
            if v["mcp"]["servers"]["agentmux"].is_object() {
                json_remove_server(&config_path(), "mcp.servers.agentmux")?;
            }
            if v["mcp"]["agentmux"].is_object() {
                json_remove_server(&config_path(), "mcp.agentmux")?;
            }
        }
        Ok(format!("Removed 'agentmux' from {}", config_path().display()))
    }
    fn wake(&self, r: &WakeRequest) -> Option<WakeSpec> {
        let s = |x: &str| x.to_string();
        // `plan` is OpenCode's read-only agent, `build` can edit. --auto: nobody is there to approve
        // prompts (plan still refuses edits). --archived keeps these runs out of the user's sessions.
        let agent = if r.allow_edits { "build" } else { "plan" };
        let mut args = vec![s("run"), s("--agent"), s(agent), s("--auto"), s("--archived"), s("--title"), format!("AgentMux {}", r.ticket)];
        if let Some(m) = r.model.map(str::trim).filter(|m| !m.is_empty()) {
            let (base_m, _) = crate::providers::gemini::split_model_thinking(m);
            if !base_m.is_empty() {
                args.extend([s("--model"), s(base_m)]);
            }
        }
        args.push(s(r.prompt));
        Some(WakeSpec { bin: binary()?, args })
    }
    fn ping<'a>(
        &'a self,
        vault: &'a crate::vault::Vault,
        profile_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderHealth> + Send + 'a>> {
        let pid = profile_id.to_string();
        let configured = self.configured();
        let method = family_connection_method(vault, &pid);
        Box::pin(async move { ping_opencode(vault, &pid, configured, &method).await })
    }
}

async fn ping_opencode(vault: &crate::vault::Vault, profile_id: &str, configured: bool, method: &str) -> ProviderHealth {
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
        return finish("online", true, "OpenCode OAuth token configured".into());
    }
    let Some(bin) = binary() else {
        return finish("not_installed", false, "opencode CLI not found (install from opencode.ai)".into());
    };
    let env = crate::auth::profile_env(vault, profile_id);
    match run_ping_cmd(&bin, &["--version"], &env).await {
        Ok((true, _, out)) => {
            let cfg = read();
            let has_model = cfg.as_ref().is_some_and(|v| {
                v["model"].as_str().is_some_and(|s| !s.trim().is_empty())
                    || v["provider"].as_object().is_some_and(|m| !m.is_empty())
            });
            let auth_file = dirs::data_local_dir()
                .or_else(|| dirs::home_dir().map(|h| h.join(".local/share")))
                .map(|d| d.join("opencode/auth.json"))
                .is_some_and(|p| p.exists());
            let ver = out.lines().next().unwrap_or("").trim();
            if ver.is_empty() && !has_model && !auth_file {
                return finish("offline", false, "opencode --version produced no output (binary may be broken — reinstall opencode)".into());
            }
            if !has_model && !auth_file {
                return finish(
                    "not_configured",
                    false,
                    format!(
                        "OpenCode {} has no provider/model configured — run `opencode` `/connect` (Go API uses model `opencode-go/<model>`)",
                        if ver.is_empty() { "CLI" } else { ver }
                    ),
                );
            }
            if method == "cli" && !configured {
                return finish("not_configured", true, "OpenCode CLI ready, but AgentMux MCP is not registered in opencode.json".into());
            }
            finish("online", true, if ver.is_empty() { "OpenCode CLI ready".into() } else { format!("OpenCode {ver}") })
        }
        Ok((false, code, out)) => {
            let reason = match code {
                Some(c) => format!("exit {c}"),
                None => "killed by OS signal (e.g. SIGKILL / Gatekeeper)".into(),
            };
            let msg = if out.is_empty() {
                format!("opencode CLI failed ({reason}) — reinstall opencode")
            } else {
                format!("opencode CLI failed ({reason}): {out}")
            };
            finish("offline", false, msg)
        }
        Err(e) => finish("offline", false, e),
    }
}
