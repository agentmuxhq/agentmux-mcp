use super::*;
use crate::wakers::{find_bin, spawn_path};
use std::process::Command;

/// ChatGPT / Codex. The id stays `chatgpt` so existing vaults and configs keep working.
pub struct Codex;

const BUNDLED: &str = "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex";

/// The Codex CLI: `AGENTMUX_CODEX_BIN` (tests, custom installs), else the one bundled with the
/// ChatGPT app, else `codex` on PATH.
pub fn binary() -> Option<PathBuf> {
    if let Some(b) = std::env::var_os("AGENTMUX_CODEX_BIN").map(PathBuf::from).filter(|b| b.is_file()) {
        return Some(b);
    }
    let p = PathBuf::from(BUNDLED);
    if p.is_file() { Some(p) } else { find_bin("codex") }
}

fn run(args: &[&str]) -> Result<String> {
    let bin = binary().ok_or_else(|| anyhow::anyhow!("chatgpt CLI not found"))?;
    let out = Command::new(&bin).args(args).env("PATH", spawn_path()).output()?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        bail!("{} {} failed: {}", bin.display(), args.join(" "), text.trim());
    }
    Ok(text.trim().to_string())
}

impl Provider for Codex {
    fn info(&self) -> ProviderInfo {
        ProviderInfo { id: "chatgpt".into(), name: "ChatGPT".into(), color: "#10A37F".into(), hint: "MCP stdio · ~/.codex/config.toml".into() }
    }
    fn caps(&self) -> Capabilities {
        Capabilities { multi_instance: false, remote_access: false, wake: "cli", context_hook: false }
    }
    fn detect(&self) -> (bool, String) {
        match binary() {
            Some(b) => (true, b.display().to_string()),
            None => (false, "chatgpt CLI not found".into()),
        }
    }
    /// Read the config instead of `codex mcp list`, which may launch the servers to check them.
    fn configured(&self) -> bool {
        let home = std::env::var("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|_| dirs::home_dir().unwrap_or_default().join(".codex"));
        std::fs::read_to_string(home.join("config.toml"))
            .ok()
            .and_then(|s| s.parse::<toml::Table>().ok())
            .is_some_and(|t| t.get("mcp_servers").and_then(|m| m.get("agentmux")).is_some())
    }
    fn install(&self, link: &Path) -> Result<String> {
        let l = link.to_string_lossy().to_string();
        let _ = run(&["mcp", "remove", "agentmux"]);
        run(&["mcp", "add", "agentmux", "--", &l, "mcp", "--agent", "chatgpt"])?;
        Ok("Registered 'agentmux' with ChatGPT/Codex (~/.codex/config.toml). Restart the ChatGPT app to load it.".into())
    }
    fn uninstall(&self) -> Result<String> {
        run(&["mcp", "remove", "agentmux"])
    }
    fn wake(&self, r: &WakeRequest) -> Option<WakeSpec> {
        let s = |x: &str| x.to_string();
        Some(WakeSpec {
            bin: binary()?,
            args: vec![
                s("exec"), s("-s"), s(if r.allow_edits { "workspace-write" } else { "read-only" }),
                s("--skip-git-repo-check"), s("--ephemeral"), s("-C"), s(r.workspace), s(r.prompt),
            ],
        })
    }
}
