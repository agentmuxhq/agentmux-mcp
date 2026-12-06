use crate::config;
use anyhow::{anyhow, bail, Result};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

fn detect_heavy_limit() -> usize {
    for var in ["MESHBOT_HEAVY_CONCURRENCY", "MESHBOT_CLI_CONCURRENCY"] {
        if let Ok(v) = std::env::var(var) {
            if let Ok(n) = v.trim().parse::<usize>() {
                return n.clamp(1, 16);
            }
        }
    }
    // Auto-scale from host RAM (<= 2.5 GB -> 1 heavy worker; >= 3.5 GB -> 3 heavy workers)
    #[cfg(target_os = "linux")]
    let mem_mb: f64 = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("MemTotal:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse::<f64>().ok())
        })
        .map(|kb| kb / 1024.0)
        .unwrap_or(4096.0);
    #[cfg(not(target_os = "linux"))]
    let mem_mb: f64 = 8192.0;

    if mem_mb <= 2600.0 {
        1
    } else if mem_mb <= 5000.0 {
        3
    } else {
        4
    }
}

fn detect_api_limit() -> usize {
    std::env::var("MESHBOT_API_CONCURRENCY")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map(|n| n.clamp(1, 100))
        .unwrap_or(25)
}

static HEAVY_LIMIT: OnceLock<usize> = OnceLock::new();
static API_LIMIT: OnceLock<usize> = OnceLock::new();
static HEAVY_SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
static API_SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
static ACTIVE_HEAVY: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_API: AtomicUsize = AtomicUsize::new(0);

pub struct HeavyPermit(#[allow(dead_code)] OwnedSemaphorePermit);
impl Drop for HeavyPermit {
    fn drop(&mut self) {
        ACTIVE_HEAVY.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct ApiPermit(#[allow(dead_code)] OwnedSemaphorePermit);
impl Drop for ApiPermit {
    fn drop(&mut self) {
        ACTIVE_API.fetch_sub(1, Ordering::SeqCst);
    }
}

pub async fn acquire_heavy_permit() -> HeavyPermit {
    let lim = *HEAVY_LIMIT.get_or_init(detect_heavy_limit);
    let sem = HEAVY_SEM.get_or_init(|| Arc::new(Semaphore::new(lim))).clone();
    let permit = sem.acquire_owned().await.expect("heavy semaphore open");
    ACTIVE_HEAVY.fetch_add(1, Ordering::SeqCst);
    HeavyPermit(permit)
}

pub async fn acquire_api_permit() -> ApiPermit {
    let lim = *API_LIMIT.get_or_init(detect_api_limit);
    let sem = API_SEM.get_or_init(|| Arc::new(Semaphore::new(lim))).clone();
    let permit = sem.acquire_owned().await.expect("api semaphore open");
    ACTIVE_API.fetch_add(1, Ordering::SeqCst);
    ApiPermit(permit)
}

pub fn worker_slot_stats() -> (usize, usize, usize, usize) {
    let max_api = *API_LIMIT.get_or_init(detect_api_limit);
    let max_heavy = *HEAVY_LIMIT.get_or_init(detect_heavy_limit);
    (
        ACTIVE_API.load(Ordering::SeqCst),
        max_api,
        ACTIVE_HEAVY.load(Ordering::SeqCst),
        max_heavy,
    )
}

fn extra_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(h) = dirs::home_dir() {
        v.push(h.join(".local/bin"));
        v.push(h.join(".claude/local"));
        v.push(h.join(".cargo/bin"));
        v.push(h.join(".opencode/bin")); // OpenCode's install script
        // Global npm installs (gemini, codex, claude…) live wherever the user's Node manager puts
        // them; an app or login service doesn't inherit the shell's PATH, so look in each.
        for versions in [".nvm/versions/node", ".local/share/mise/installs/node", ".asdf/installs/nodejs", ".local/share/fnm/node-versions", "Library/Application Support/fnm/node-versions"] {
            if let Ok(rd) = std::fs::read_dir(h.join(versions)) {
                let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                dirs.sort();
                dirs.reverse(); // newest version first
                for d in dirs {
                    v.push(d.join("bin"));
                    v.push(d.join("installation/bin")); // fnm layout
                }
            }
        }
        for d in [".local/share/mise/shims", ".asdf/shims", ".volta/bin", ".npm-global/bin", ".bun/bin", "Library/pnpm", ".yarn/bin"] {
            v.push(h.join(d));
        }
    }
    v.push("/opt/homebrew/bin".into());
    v.push("/usr/local/bin".into());
    v.push("/usr/bin".into());
    v.push("/bin".into());
    v
}

/// PATH for spawned CLIs. A GUI-launched app has a minimal PATH, so extend it.
pub fn spawn_path() -> String {
    let mut parts: Vec<String> = std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    for d in extra_dirs() {
        let s = d.to_string_lossy().to_string();
        if !parts.contains(&s) {
            parts.push(s);
        }
    }
    parts.join(":")
}

pub fn find_bin(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    dirs.extend(extra_dirs());
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

const ENV_ALLOW: &[&str] = &[
    "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "TMPDIR", "TERM", "AGENTMUX_HOME",
    "CURSOR_API_KEY", "ANTHROPIC_API_KEY", "OPENAI_API_KEY", "CODEX_HOME", "HERMES_HOME",
    "HERMES_INFERENCE_MODEL", "DEEPSEEK_API_KEY", "MINIMAX_API_KEY", "OPENROUTER_API_KEY",
    "ZAI_API_KEY", "GLM_BASE_URL", "KIMI_API_KEY", "MOONSHOT_API_KEY",
    "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME",
    // Not GEMINI_API_KEY / GOOGLE_*: Gemini CLI keeps its own login, and a stale key exported in a
    // shell profile would override it (and an app started from that shell would pass it on).
];

/// Run the agent's CLI headlessly and return its final stdout as the reply. `count` names a run
/// counter (`Vault::bump`) incremented only once the process has actually started.
///
/// `restricted`: the run must not be able to edit (a question descending from a cloud bot, or an
/// engine run, whose input may carry a bot's text). This is the one launch boundary every CLI run
/// goes through, so it is enforced here: edits are off, and an adapter that can't enforce read-only
/// with a CLI flag (a custom manifest without `read_only_args`) is never started.
pub async fn run_wake(
    agent: &str,
    prompt: &str,
    workspace: &str,
    allow_edits: bool,
    restricted: bool,
    extra_env: &[(String, String)],
    count: Option<(&crate::vault::Vault, &str)>,
) -> Result<String> {
    run_wake_with_model(agent, prompt, workspace, allow_edits, restricted, None, extra_env, count).await
}

#[allow(clippy::too_many_arguments)]
pub async fn run_wake_with_model(
    agent: &str,
    prompt: &str,
    workspace: &str,
    allow_edits: bool,
    restricted: bool,
    model: Option<&str>,
    extra_env: &[(String, String)],
    count: Option<(&crate::vault::Vault, &str)>,
) -> Result<String> {
    let ticket = extra_env.iter().find(|(k, _)| k == "AGENTMUX_TICKET").map(|(_, v)| v.as_str()).unwrap_or("");
    let session = extra_env.iter().find(|(k, _)| k == "AGENTMUX_WAKE_SESSION").map(|(_, v)| v.as_str()).unwrap_or("");
    let provider = crate::providers::get(agent).ok_or_else(|| anyhow!("unknown agent @{agent}"))?;
    let allow_edits = allow_edits && !restricted;
    if restricted && !provider.enforces_read_only() {
        bail!("@{agent} can't be started for this: the run must be read-only, and @{agent}'s adapter has no read_only_args to enforce that. Add read_only_args to its manifest.");
    }
    let spec = provider
        .wake(&crate::providers::WakeRequest { prompt, workspace, allow_edits, ticket, session, model })
        .ok_or_else(|| anyhow!("no CLI found to wake @{agent}"))?;
    run_spec(agent, spec, workspace, extra_env, count).await
}

/// Start a prepared command (a fresh wake, or a resumed session: `resume.rs`) the same safe way:
/// a cleared environment plus the allow-list, the wake timeout, counted only once it started, and
/// a sign-in hint when it fails because the CLI is signed out.
pub(crate) fn base_command(bin: &std::path::Path, workspace: &str, extra_env: &[(String, String)]) -> Command {
    let mut cmd = Command::new(bin);
    cmd.current_dir(if std::path::Path::new(workspace).is_dir() { workspace } else { "." })
        .env_clear()
        .env("PATH", spawn_path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for k in ENV_ALLOW {
        if let Ok(v) = std::env::var(k) {
            cmd.env(k, v);
        }
    }
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd
}

pub async fn run_spec(
    agent: &str,
    spec: crate::providers::WakeSpec,
    workspace: &str,
    extra_env: &[(String, String)],
    count: Option<(&crate::vault::Vault, &str)>,
) -> Result<String> {
    let _heavy = acquire_heavy_permit().await;
    let bin = spec.bin;
    let mut cmd = base_command(&bin, workspace, extra_env);
    cmd.args(&spec.args);
    let child = cmd.spawn().map_err(|e| anyhow!("failed to start {}: {e}", bin.display()))?;
    if let Some((vault, name)) = count {
        vault.bump(name);
    }
    let out = tokio::time::timeout(Duration::from_secs(config::wake_timeout_secs()), child.wait_with_output())
        .await
        .map_err(|_| anyhow!("@{agent} did not answer within {}s", config::wake_timeout_secs()))??;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() || stdout.is_empty() {
        let detail = strip_ansi(if !stdout.is_empty() { &stdout } else { &stderr });
        let tail: String = detail.chars().rev().take(500).collect::<Vec<_>>().into_iter().rev().collect();
        let hint = login_hint(agent, &bin.display().to_string(), &tail).map(|h| format!("\n\n{h}")).unwrap_or_default();
        return Err(anyhow!("@{agent} wake failed ({}): {}{hint}", out.status, tail));
    }
    Ok(stdout)
}

/// How to sign a CLI back in: (arguments to run it with, what the user does next). Keyed by the
/// binary's file name; None when AgentMux doesn't know that CLI.
fn login_steps(cli: &str) -> Option<(Vec<&'static str>, &'static str)> {
    Some(match cli {
        "claude" => (vec!["auth", "login"], "finish signing in in your browser"),
        "codex" => (vec!["login"], "finish signing in in your browser"),
        "gemini" => (vec![], "pick a sign-in method when it asks, and finish in your browser"),
        "cursor-agent" | "agent" => (vec!["login"], "finish signing in in your browser"),
        "hermes" => (vec!["portal"], "sign in to Nous Portal in your browser"),
        "opencode" => (vec!["auth", "login"], "pick your model provider and sign in"),
        _ => return None,
    })
}

fn cli_name(bin: &str) -> String {
    std::path::Path::new(bin).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default()
}

/// Does this wake output mean the agent's CLI is signed out?
pub fn is_signed_out(output: &str) -> bool {
    let o = output.to_lowercase();
    [
        "failed to authenticate",
        "oauth",
        "not logged in",
        "please log in",
        "please login",
        "/login",
        "agent login",
        "cursor-agent login",
        "cursor_api_key",
        "invalid api key",
        "unauthenticated",
        "authentication required",
        "login required",
        "401",
    ]
    .iter()
    .any(|k| o.contains(k))
}

/// Pre-flight auth check for CLIs that expose a fast `status` command (currently `cursor-agent`).
/// Returns `Ok(())` if authenticated (or if `CURSOR_API_KEY` is set); returns an error with login
/// instructions if the CLI reports `"Not logged in"`.
pub async fn preflight_auth(agent: &str) -> Result<()> {
    preflight_auth_with_env(agent, &[]).await
}

pub async fn preflight_auth_with_env(agent: &str, extra_env: &[(String, String)]) -> Result<()> {
    if crate::providers::family_of(agent) != "cursor" {
        return Ok(());
    }
    if std::env::var("CURSOR_API_KEY").is_ok_and(|v| !v.trim().is_empty())
        || extra_env
            .iter()
            .any(|(k, v)| matches!(k.as_str(), "CURSOR_API_KEY" | "CURSOR_AUTH_TOKEN") && !v.trim().is_empty())
    {
        return Ok(());
    }
    let Some(bin) = crate::providers::cursor::binary() else {
        return Ok(());
    };
    let mut cmd = base_command(&bin, "/", extra_env);
    cmd.arg("status");
    let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(5), cmd.output()).await else {
        return Ok(());
    };
    let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if is_signed_out(&combined) {
        let hint = login_hint(agent, &bin.display().to_string(), &combined).unwrap_or_default();
        bail!("@cursor CLI is not authenticated: {}{}", combined.trim(), if hint.is_empty() { String::new() } else { format!("\n\n{hint}") });
    }
    Ok(())
}

/// A wake that failed because the agent's CLI is signed out: say how to sign back in, since only
/// the user can (it needs their browser). None for other failures.
pub fn login_hint(agent: &str, bin: &str, output: &str) -> Option<String> {
    if !is_signed_out(output) {
        return None;
    }
    let cli = cli_name(bin);
    let how = match login_steps(&cli) {
        Some((args, next)) if matches!(cli.as_str(), "cursor-agent" | "agent") => format!(
            "open Terminal, run `{}`, then {next} (or set CURSOR_API_KEY)",
            std::iter::once(cli.as_str()).chain(args).collect::<Vec<_>>().join(" ")
        ),
        Some((args, next)) => format!("open Terminal, run `{}`, then {next}", std::iter::once(cli.as_str()).chain(args).collect::<Vec<_>>().join(" ")),
        None => format!("sign in to `{cli}` again in Terminal"),
    };
    Some(format!("@{agent}'s command-line login has expired, so AgentMux can't wake it. To fix: {how}. Then send the test ping again. (In the app: Edit {agent} → Sign in.)"))
}

/// The command that signs `agent`'s CLI back in, for the app's "Sign in" button: (binary, args,
/// what the user does next in the Terminal window it opens).
pub fn login_command(agent: &str) -> Option<(std::path::PathBuf, Vec<String>, String)> {
    let p = crate::providers::get(agent)?;
    let spec = p.wake(&crate::providers::WakeRequest { prompt: "", workspace: "/", allow_edits: false, ticket: "", session: "", model: None })?;
    let (args, next) = login_steps(&cli_name(&spec.bin.to_string_lossy()))?;
    Some((spec.bin, args.into_iter().map(String::from).collect(), next.to_string()))
}

/// Terminal colour codes (ESC [ … letter) out of a CLI's output, so errors read cleanly in the app.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}
