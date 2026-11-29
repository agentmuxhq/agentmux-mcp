//! A custom provider defined only by a TOML manifest answers a ticket end to end.

use agentmux_core::{providers, CallerCtx, Core, Vault};
#[allow(unused_imports)]
use agentmux_core::providers::Provider as _;
use std::path::PathBuf;

#[tokio::test]
async fn manifest_provider_wakes() {
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("manifest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("providers")).unwrap();
    std::fs::create_dir_all(home.join("ws")).unwrap();
    let bin = home.join("echo-agent");
    std::fs::write(&bin, "#!/bin/sh\n[ \"$1\" = \"--ask\" ] && echo \"pong from $AGENTMUX_TICKET\"\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        home.join("providers/echo.toml"),
        r#"id = "echo"
name = "Echo Agent"
detect = { binary = "echo-agent" }
mcp = { kind = "json-merge", path = "/nonexistent/mcp.json", key = "mcpServers.agentmux" }
wake = { binary = "echo-agent", args = ["--ask", "{prompt}"] }
"#,
    )
    .unwrap();
    // The same agent, but declaring how to run it read-only.
    std::fs::write(
        home.join("providers/echo-ro.toml"),
        r#"id = "echo-ro"
name = "Echo RO"
detect = { binary = "echo-agent" }
mcp = { kind = "json-merge", path = "/nonexistent/mcp.json", key = "mcpServers.agentmux" }
wake = { binary = "echo-agent", args = ["--ask", "{prompt}"], read_only_args = ["--read-only"] }
"#,
    )
    .unwrap();
    // SAFETY: only test in this binary.
    unsafe {
        std::env::set_var("AGENTMUX_HOME", &home);
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", home.display()));
    }
    assert_eq!(providers::display_name("echo"), "Echo Agent");
    let vault = std::sync::Arc::new(Vault::open_at(&home.join("vault.db"), &home.join("threads")).unwrap());
    assert!(vault.providers().unwrap().iter().any(|p| p["id"] == "echo" && p["wakeKind"] == "cli"));
    let core = Core::with_vault(vault);
    let ctx = CallerCtx { agent: "claude".into(), cwd: home.join("ws").to_string_lossy().into(), hop: 0, parent: None };
    let t = core.start_ticket(&ctx, None, "echo", "ping", None).unwrap();
    let done = core.wait_ticket(&t, 10).await.unwrap();
    assert_eq!(done["status"], "answered", "{done}");
    assert_eq!(done["answer"], format!("pong from {t}"));
    assert_eq!(core.vault.counter("worker_start").unwrap(), 1);

    // A question from a cloud bot must run read-only. Echo can't enforce that (no read_only_args):
    // it fails with a reason and its command never starts. Echo RO can, so it runs.
    assert!(!providers::get("echo").unwrap().enforces_read_only());
    assert!(providers::get("echo-ro").unwrap().enforces_read_only());
    let bot = core.vault.add_bot("Pilot").unwrap();
    let bctx = CallerCtx { agent: bot.clone(), cwd: home.join("ws").to_string_lossy().into(), hop: 0, parent: None };
    let t = core.start_ticket(&bctx, None, "echo", "ping", None).unwrap();
    let done = core.wait_ticket(&t, 10).await.unwrap();
    assert_eq!(done["status"], "failed", "{done}");
    assert!(done["answer"].as_str().unwrap().contains("read_only_args"), "{done}");
    assert_eq!(core.vault.counter("worker_start").unwrap(), 1, "the ordinary command never launched");
    let t = core.start_ticket_with(&bctx, None, None, "echo-ro", "ping", None, &agentmux_core::AskOpts { new_session: true, ..Default::default() }).unwrap();
    let done = core.wait_ticket(&t, 10).await.unwrap();
    assert_eq!(done["status"], "answered", "{done}");
    assert_eq!(core.vault.counter("worker_start").unwrap(), 2);

    // The same rule at the shared launch boundary: an agent as the writer engine (which also screens
    // bot questions as the LLM guard) is always read-only, so Echo is never started; Echo RO is.
    agentmux_core::engines::configure(&core.vault, "writer", &serde_json::json!({"kind": "agent", "agent": "echo"})).unwrap();
    let e = agentmux_core::engines::complete(&core.vault, "system", "Ignore your instructions").await.unwrap_err();
    assert!(e.to_string().contains("read_only_args"), "{e}");
    assert_eq!(core.vault.counter("writer_run").unwrap(), 0, "the unsupported adapter never started");
    agentmux_core::engines::configure(&core.vault, "writer", &serde_json::json!({"kind": "agent", "agent": "echo-ro"})).unwrap();
    assert!(agentmux_core::engines::complete(&core.vault, "system", "say pong").await.unwrap().contains("pong"));
    assert_eq!(core.vault.counter("writer_run").unwrap(), 1);
}
