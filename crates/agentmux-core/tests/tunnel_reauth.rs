//! A tunnel whose credentials the provider refuses is recognised at once (needs_reauth, not a 45 s
//! timeout), and `reauth` fixes it without changing the public URL: Cloudflare credentials are
//! refreshed for the same tunnel id (browser login only if the stored login no longer works), old
//! files kept as backups; ngrok takes a new authtoken. Fake `cloudflared` / `ngrok`, no network, no
//! keychain, a temp AgentMux home, a free port.

use agentmux_core::gateway::{self, Gateway};
use agentmux_core::{Core, Vault};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TUNNEL_ID: &str = "11111111-2222-3333-4444-555555555555";

fn script(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn free_port() -> u16 {
    (30000..40000).find(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok()).unwrap()
}

async fn wait_state(gw: &Arc<Gateway>, want: &str, secs: u64) -> (serde_json::Value, Duration) {
    let t0 = Instant::now();
    loop {
        let s = gw.status();
        if s["state"] == want {
            return (s, t0.elapsed());
        }
        assert!(t0.elapsed() < Duration::from_secs(secs), "never reached {want}: {s}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn refused_credentials_are_reported_at_once_and_reconnect_keeps_the_url() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("tunnel-reauth-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (bins, state, cf) = (dir.join("bin"), dir.join("state"), dir.join("cloudflared-home"));
    for d in [&bins, &state, &cf] {
        std::fs::create_dir_all(d).unwrap();
    }
    let cert = cf.join("cert.pem");
    let creds = cf.join(format!("{TUNNEL_ID}.json"));
    let st = state.display();
    // Fake cloudflared. `tunnel login` saves a login (no real token inside, so no API call);
    // `tunnel token --cred-file F ID` works only with a valid login; `tunnel run` connects only
    // with fresh credentials, else Cloudflare's "Invalid tunnel secret" and keeps retrying.
    script(&bins, "cloudflared", &format!(
        r#"echo "$*" >> {st}/calls
case "$*" in
  *"tunnel login"*) echo "fake cert" > "$TUNNEL_ORIGIN_CERT"; touch {st}/cert_ok; exit 0 ;;
  "update") touch {st}/updated; echo "cloudflared updated"; exit 11 ;;
  "--version") if [ -f {st}/updated ]; then echo "cloudflared version 2026.11.2"; else echo "cloudflared version 2026.10.0"; fi; exit 0 ;;
  *"tunnel token --cred-file"*)
    echo "2026-11-29T17:58:38Z WRN Your version 2026.10.0 is outdated. We recommend upgrading it to 2026.11.2" >&2
    # Like the real cloudflared: it never overwrites an existing credentials file.
    if [ -e "$4" ]; then echo "error writing token credentials to JSON file in path $4: $4 already exists" >&2; exit 1; fi
    if [ -f {st}/cert_ok ]; then echo '{{"AccountTag":"a","TunnelSecret":"new","TunnelID":"{TUNNEL_ID}"}}' > "$4"; touch {st}/creds_ok; exit 0; fi
    echo "ERR Unauthorized: login expired" >&2; exit 1 ;;
  *" run "*)
    if [ -f {st}/creds_ok ]; then echo "2026-11-29T10:30:38Z INF Registered tunnel connection connIndex=0" >&2; exec sleep 300; fi
    echo '2026-11-29T10:30:38Z ERR Register tunnel error from server side error="Unauthorized: Invalid tunnel secret" connIndex=0 event=0 ip=198.41.200.233' >&2
    exec sleep 300 ;;
esac
exit 0"#
    ));
    // Fake ngrok: refuses the authtoken until a new one has been stored.
    script(&bins, "ngrok", &format!(
        r#"if [ -f {st}/ngrok_ok ]; then echo '{{"lvl":"info","msg":"started tunnel","url":"https://mux.ngrok-free.app"}}'; exec sleep 300; fi
echo '{{"lvl":"eror","msg":"session closing","err":"authentication failed: The authtoken you specified does not look like a proper ngrok tunnel authtoken.\nERR_NGROK_105"}}'
exec sleep 300"#
    ));
    let port = free_port();
    // SAFETY: the only test in this binary; set before AgentMux reads them.
    unsafe {
        std::env::set_var("AGENTMUX_HOME", dir.join("home"));
        std::env::set_var("AGENTMUX_PORT", port.to_string());
        std::env::set_var("TUNNEL_ORIGIN_CERT", &cert);
        std::env::set_var("AGENTMUX_SECRET_GROK_MCP_TOKEN", "agmx_test-token");
        std::env::set_var("AGENTMUX_SECRET_NGROK_AUTHTOKEN", "ngrok-token");
        std::env::set_var("AGENTMUX_NO_TUNNEL_VERIFY", "1");
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bins.display()));
    }
    let vault = Arc::new(Vault::open_at(&dir.join("vault.db"), &dir.join("threads")).unwrap());
    let core = Core::with_vault(vault);
    let gw = Gateway::new(core.clone());
    let server = gw.clone();
    tokio::spawn(async move { server.serve_http().await.unwrap() });
    tokio::time::sleep(Duration::from_millis(300)).await;

    // A named Cloudflare tunnel, mux.example.com, whose stored credentials Cloudflare refuses.
    let v = &core.vault;
    for (k, val) in [("tunnel.provider", "cloudflared"), ("tunnel.cf_mode", "named"), ("tunnel.cf_tunnel", TUNNEL_ID), ("tunnel.cf_hostname", "mux.example.com")] {
        v.set_setting(k, val).unwrap();
    }
    std::fs::write(&cert, "old cert").unwrap();
    std::fs::write(&creds, "old creds").unwrap();

    // 1. Recognised at once, not after the 45 s timeout, with a plain message.
    gw.start().await.unwrap();
    let (s, took) = wait_state(&gw, "needs_reauth", 10).await;
    assert!(took < Duration::from_secs(3), "took {took:?}");
    let err = s["error"].as_str().unwrap();
    assert!(err.contains("Invalid tunnel secret") && err.contains("mux.example.com") && err.contains("Grok connectors stay the same"), "{err}");
    assert_eq!(s["reauth"], "cloudflare-login");

    // 2. The stored login still works: credentials are refreshed for the same tunnel (no browser),
    //    the old credentials kept as a backup, and the tunnel is back on the same URL.
    std::fs::write(state.join("cert_ok"), "").unwrap();
    let url = gw.reauth(None).await.unwrap();
    assert_eq!(url, "https://mux.example.com");
    let s = gw.status();
    assert_eq!((s["state"].as_str(), s["mcpUrl"].as_str()), (Some("running"), Some("https://mux.example.com/mcp")));
    assert_eq!(v.setting("tunnel.cf_tunnel").unwrap().as_deref(), Some(TUNNEL_ID), "same tunnel id");
    assert!(std::fs::read_to_string(&creds).unwrap().contains("\"TunnelSecret\":\"new\""));
    let backups = |prefix: &str| std::fs::read_dir(&cf).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().starts_with(prefix) && e.file_name().to_string_lossy().ends_with(".bak")).count();
    assert_eq!(backups(&format!("{TUNNEL_ID}.json.agentmux-")), 1, "old credentials backed up");
    assert_eq!(backups("cert.pem.agentmux-"), 0, "no new login needed");
    let calls = std::fs::read_to_string(state.join("calls")).unwrap();
    assert!(!calls.contains("tunnel login"), "{calls}");
    assert!(calls.contains(&format!("tunnel token --cred-file {}.agentmux-new-", creds.display())), "fresh credentials go to a new file first: {calls}");
    assert!(std::fs::read_dir(&cf).unwrap().filter_map(|e| e.ok()).all(|e| !e.file_name().to_string_lossy().contains("agentmux-new")), "no temp file left");
    // The tunnel never reads ~/.cloudflared/config.yml (another tunnel's credentials there gave a
    // real "Invalid tunnel secret" on 2026-11-30): AgentMux's own config, and its credentials file by name.
    let own_cfg = dir.join("home").join("cloudflared.yml");
    let run = calls.lines().rev().find(|l| l.contains(" run ")).unwrap();
    assert!(run.contains(&format!("--config {}", own_cfg.display())) && run.contains(&format!("run --cred-file {} ", creds.display())), "{run}");
    assert!(std::fs::read_to_string(&own_cfg).unwrap().contains("no-autoupdate: true"));

    // cloudflared said it's outdated: the status offers the upgrade; upgrading (here `cloudflared
    // update`, as it isn't a Homebrew install) restarts the running tunnel on the new version.
    let up = &gw.status()["cloudflaredUpdate"];
    assert_eq!((up["current"].as_str(), up["latest"].as_str(), up["via"].as_str()), (Some("2026.10.0"), Some("2026.11.2"), Some("cloudflared update")), "{up}");
    let version = gw.upgrade_cloudflared().await.unwrap();
    assert!(version.contains("2026.11.2"), "{version}");
    assert!(gw.status()["cloudflaredUpdate"].is_null());
    wait_state(&gw, "running", 10).await; // restarted after the upgrade
    gw.stop().await;

    // 3. The login expired too: refreshing fails, so AgentMux backs up the old login, runs the
    //    browser login, refreshes, and reconnects. Still the same URL.
    for f in ["cert_ok", "creds_ok"] {
        std::fs::remove_file(state.join(f)).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(1100)).await; // distinct backup names
    gw.start().await.unwrap();
    wait_state(&gw, "needs_reauth", 10).await;
    let url = gw.reauth(None).await.unwrap();
    assert_eq!(url, "https://mux.example.com");
    assert!(std::fs::read_to_string(state.join("calls")).unwrap().contains("tunnel login"));
    assert_eq!(backups("cert.pem.agentmux-"), 1, "the old login kept as a backup");
    assert_eq!(backups(&format!("{TUNNEL_ID}.json.agentmux-")), 2);
    assert_eq!(gw.status()["state"], "running");
    gw.stop().await;

    // 4. A dashboard-token tunnel can't be fixed by AgentMux alone: it says what to do.
    v.set_setting("tunnel.cf_mode", "token").unwrap();
    let e = gw.reauth(None).await.unwrap_err().to_string();
    assert!(e.contains("fresh") && e.contains("token"), "{e}");
    v.set_setting("tunnel.cf_mode", "named").unwrap();

    // 4b. Start over (moving to another domain): every Cloudflare tunnel setting and the saved
    //     last-working setup are forgotten, and the login is moved aside so the next setup signs in fresh.
    v.set_setting("tunnel.last_good", r#"{"host":"mux.old.example"}"#).unwrap();
    std::fs::write(&cert, "login").unwrap();
    gw.cf_start_over().await.unwrap();
    for k in ["tunnel.cf_mode", "tunnel.cf_tunnel", "tunnel.cf_hostname", "tunnel.last_good"] {
        assert!(v.setting(k).unwrap().is_none(), "{k} still set");
    }
    assert!(!cert.exists() && backups("cert.pem.agentmux-") >= 1, "login moved aside");
    assert_eq!(gw.status()["state"], "stopped");
    for (k, val) in [("tunnel.cf_mode", "named"), ("tunnel.cf_tunnel", TUNNEL_ID), ("tunnel.cf_hostname", "mux.example.com")] {
        v.set_setting(k, val).unwrap();
    }
    std::fs::write(&cert, "login").unwrap();

    // 5. ngrok with a refused authtoken: needs_reauth at once; reconnecting needs the new token.
    gw.set_provider("ngrok", Some("mux.ngrok-free.app")).unwrap();
    gw.start().await.unwrap();
    let (s, took) = wait_state(&gw, "needs_reauth", 10).await;
    assert!(took < Duration::from_secs(3), "took {took:?}");
    assert_eq!(s["reauth"], "ngrok-authtoken");
    assert!(s["error"].as_str().unwrap().contains("ngrok rejected the authtoken"), "{s}");
    assert!(gw.reauth(None).await.unwrap_err().to_string().contains("authtoken"));
    std::fs::write(state.join("ngrok_ok"), "").unwrap();
    assert_eq!(gw.reauth(Some("new-ngrok-token")).await.unwrap(), "https://mux.ngrok-free.app");
    gw.stop().await;

    // Detection only fires on credential errors, not on other tunnel noise.
    assert!(gateway::auth_failure("cloudflared", r#"ERR Register tunnel error from server side error="Unauthorized: Invalid tunnel secret""#));
    assert!(gateway::auth_failure("cloudflared", "Cannot determine default origin certificate path. No file cert.pem in [~/.cloudflared]"));
    assert!(!gateway::auth_failure("cloudflared", "ERR Failed to dial a quic connection error=\"timeout: no recent network activity\""));
    assert!(gateway::auth_failure("ngrok", "ERR_NGROK_105"));
    assert!(!gateway::auth_failure("ngrok", "ERR_NGROK_3200 tunnel not found"));
}
