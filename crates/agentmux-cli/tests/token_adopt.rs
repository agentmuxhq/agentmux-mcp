//! Bot tokens across independently launched processes with different environments: only an explicit
//! `bot token <id> --adopt` changes which token a bot accepts; a process holding an older environment
//! can't rebind it just by using the token.

use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_agentmux");

/// Run `agentmux <args>` with its own environment (a separate process, like a daemon started earlier).
fn agentmux(home: &std::path::Path, token_env: Option<&str>, args: &[&str]) -> (bool, String) {
    let mut c = Command::new(BIN);
    c.args(args)
        .env("AGENTMUX_HOME", home)
        .env("AGENTMUX_SECRETS_FILE", home.join("secrets.json"))
        .env("AGENTMUX_SECRET_GROK_MCP_TOKEN", "agmx_unused")
        .env_remove("AGENTMUX_SECRET_GROK_MCP_TOKEN_ENVBOT")
        .stdin(Stdio::null());
    if let Some(t) = token_env {
        c.env("AGENTMUX_SECRET_GROK_MCP_TOKEN_ENVBOT", t);
    }
    let out = c.output().unwrap();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

#[test]
fn only_an_explicit_adopt_changes_a_bots_token() {
    let home = std::env::temp_dir().join(format!("agentmux-token-adopt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let (ok, out) = agentmux(&home, None, &["bot", "add", "Envbot"]);
    assert!(ok, "{out}");

    // A new bot's token set in the environment isn't accepted until it is adopted.
    let (ok, out) = agentmux(&home, Some("agmx_v1"), &["bot", "token", "grok:envbot"]);
    assert!(!ok && out.contains("--adopt"), "{out}");
    let (ok, out) = agentmux(&home, Some("agmx_v1"), &["bot", "token", "grok:envbot", "--adopt"]);
    assert!(ok && out.contains("agmx_v1"), "{out}");

    // Another process, with a newer environment, adopts v2.
    let (ok, out) = agentmux(&home, Some("agmx_v2"), &["bot", "token", "grok:envbot", "--adopt"]);
    assert!(ok && out.contains("agmx_v2"), "{out}");

    // A process still holding v1 can't use it, and using it doesn't rebind: v2 is still the one.
    let (ok, out) = agentmux(&home, Some("agmx_v1"), &["bot", "token", "grok:envbot"]);
    assert!(!ok, "a stale environment is refused: {out}");
    let (ok, out) = agentmux(&home, Some("agmx_v2"), &["bot", "token", "grok:envbot"]);
    assert!(ok && out.contains("agmx_v2"), "the adopted token still stands: {out}");

    // Rotating an environment token is refused; the bound one is unchanged.
    let (ok, out) = agentmux(&home, Some("agmx_v2"), &["bot", "token", "grok:envbot", "--rotate"]);
    assert!(!ok && out.contains("environment"), "{out}");
    let (ok, out) = agentmux(&home, Some("agmx_v2"), &["bot", "token", "grok:envbot"]);
    assert!(ok && out.contains("agmx_v2"), "{out}");
}
