use std::path::PathBuf;

/// Root of the local vault. `AGENTMUX_HOME` overrides it (used by tests).
pub fn home() -> PathBuf {
    if let Ok(p) = std::env::var("AGENTMUX_HOME") {
        return PathBuf::from(p);
    }
    dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".agentmux")
}

pub fn db_path() -> PathBuf {
    home().join("vault.db")
}

pub fn threads_dir() -> PathBuf {
    home().join("threads")
}

pub fn run_dir() -> PathBuf {
    home().join("run")
}

/// Present while the user has turned AgentMux off from the menu bar. The shim and the headless
/// daemon both respect it, so nothing restarts the daemon behind the user's back.
pub fn paused_marker() -> PathBuf {
    run_dir().join("paused")
}

pub fn is_paused() -> bool {
    paused_marker().exists()
}

pub fn socket_path() -> PathBuf {
    run_dir().join("agentmux.sock")
}

pub fn backups_dir() -> PathBuf {
    home().join("backups")
}

pub fn bin_dir() -> PathBuf {
    home().join("bin")
}

/// Stable path client configs point at; a symlink to the real binary.
pub fn bin_link() -> PathBuf {
    bin_dir().join("agentmux")
}

pub const MAX_HOPS: i64 = 3;
/// Questions one agent can leave waiting in an inbox-only agent's inbox.
pub const MAX_QUEUED: i64 = 10;
const DEFAULT_WAKE_TIMEOUT_SECS: u64 = 300;

pub const UI_SETTINGS: &[&str] = &[
    "media.max_mb",
    "rooms.wake_on_change",
    "engine.guard.threshold",
    "resume.enabled",
    "resume.codex_desktop",
    "resume.claude_code",
    "resume.gemini_cli",
    "resume.agent_sessions",
    "resume.owned_max_age_hours",
    "worktree.default_enabled",
    "worktree.run_project_check",
    "brief.context_max_bytes",
    "brief.delta_max_bytes",
    "memory.inject_agent_memory",
    "memory.extract_facts",
    "router.learned_rule_min_count",
    "router.route_threshold",
    "router.room_naming_rules",
    "engine.route.idle_secs",
    "engine.route.top_k",
    "updates.auto",
];

pub fn profiles_dir() -> PathBuf {
    home().join("profiles")
}

/// True when `key` is a non-secret AgentMux setting that UI or local agents may read and update.
pub fn is_mutable_setting(key: &str) -> bool {
    if UI_SETTINGS.contains(&key) {
        return true;
    }
    if let Some(rest) = key.strip_prefix("model.") {
        if let Some((agent, kind)) = rest.rsplit_once('.') {
            return matches!(kind, "plan" | "execute")
                && !agent.is_empty()
                && agent
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'));
        }
    }
    if let Some(rest) = key.strip_prefix("provider.") {
        if let Some((fam, field)) = rest.rsplit_once('.') {
            return matches!(field, "connection_method" | "multi_profile")
                && !fam.is_empty()
                && fam.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
        }
    }
    false
}

/// How long a woken agent has to answer. `AGENTMUX_WAKE_TIMEOUT_SECS` overrides it (tests).
pub fn wake_timeout_secs() -> u64 {
    std::env::var("AGENTMUX_WAKE_TIMEOUT_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_WAKE_TIMEOUT_SECS)
}

/// Webhook-woken bots run a full agent turn (often with research), so they get longer.
pub fn webhook_timeout_secs() -> u64 {
    std::env::var("AGENTMUX_WAKE_TIMEOUT_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(900)
}


/// Fixed (non-bot) agents: every registered provider's id. See `providers::all`.
pub fn agent_ids() -> Vec<String> {
    crate::providers::all().iter().map(|p| p.info().id).collect()
}

pub fn is_known_agent(id: &str) -> bool {
    crate::providers::is_known(id)
}

pub fn agent_name(id: &str) -> String {
    crate::providers::display_name(id)
}

/// An instance of a multi-instance provider: `grok` itself or `grok:<slug>`.
pub fn is_grok_family(id: &str) -> bool {
    crate::providers::multi_instance(id)
}

/// Lowercase a-z/0-9/- slug, at most 40 chars; empty if nothing usable is left.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().to_lowercase().chars() {
        let c = if c.is_ascii_alphanumeric() { c } else { '-' };
        if c == '-' && (out.is_empty() || out.ends_with('-')) {
            continue;
        }
        out.push(c);
    }
    out.truncate(40);
    out.trim_end_matches('-').to_string()
}
