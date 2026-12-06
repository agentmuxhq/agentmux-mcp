//! Multi-Bot VPS Load Benchmark Suite (`meshbot bench`) & Real Workflow Acceptance Test.
//!
//! Benchmarks:
//! 1. 50 configured bots (SQLite + SOUL.md/RULES.md/MEMORY.md on disk)
//! 2. Matrix of 1, 2, and 3 simultaneous Heavy Subprocess Workers alongside concurrent API workers
//! 3. Peak process-tree RSS, queue delay (p50 / p95), and Review UI `/api/rpc` latency under load
//! 4. End-to-end Acceptance Workflow: Named Profile -> Take Over -> Hand Back -> Browser -> FFmpeg -> Thread

use crate::gateway::{build_router, Gateway};
use crate::vault::Vault;
use crate::Core;
use anyhow::Result;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

pub async fn run_density_benchmark(
    bot_count: usize,
    heavy_limits: &[usize],
    api_workers: usize,
) -> Result<Value> {
    let dir = std::env::temp_dir().join(format!(
        "meshbot-bench-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir)?;
    unsafe {
        std::env::set_var("AGENTMUX_HOME", dir.join("home"));
        std::env::set_var("AGENTMUX_SECRETS_FILE", dir.join("secrets.json"));
    }

    let vault = Arc::new(Vault::open_at(&dir.join("vault.db"), &dir.join("threads")).unwrap());
    let core = Core::with_vault(vault);
    let gw = Gateway::new(core.clone());

    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws)?;
    let _room = core.vault.ensure_room_only(&ws.to_string_lossy(), "main")?;

    // Seed up to `bot_count` bots with full SOUL/RULES/MEMORY files on disk
    let existing = core.vault.list_bots()?.len();
    for i in existing..bot_count {
        let b = core.vault.create_bot(&json!({
            "name": format!("BenchBot {i:02}"),
            "role": if i % 3 == 0 { "reviewer" } else { "coder" },
            "harness": "native",
            "primaryProvider": "openrouter",
            "dos": ["Keep diffs focused", "Verify tests before replying"],
            "donts": ["Never push directly to main"]
        }))?;
        let _ = crate::bots::ensure_bot_files(&b)?;
    }
    let total_bots = core.vault.list_bots()?.len();

    let app = build_router(gw.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let base = format!("http://{addr}");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let owner_tok = gw.owner_token()?;
    let client = reqwest::Client::new();

    // Baseline idle RSS
    let (idle_daemon_mb, _, _) = crate::sysmon::process_tree_rss_mb(std::process::id());

    let mut matrix_results = Vec::new();
    for &heavy_limit in heavy_limits {
        let heavy_sem = Arc::new(Semaphore::new(heavy_limit.max(1)));
        let api_sem = Arc::new(Semaphore::new(25));
        let mut queue_waits_ms: Vec<f64> = Vec::new();
        let mut rpc_latencies_ms: Vec<f64> = Vec::new();
        let mut peak_rss_mb = idle_daemon_mb;

        let t_start = Instant::now();
        let mut handles = Vec::new();

        // Spawn `api_workers` concurrent lightweight Native API jobs
        for _ in 0..api_workers {
            let sem = api_sem.clone();
            handles.push(tokio::spawn(async move {
                let t0 = Instant::now();
                let _p = sem.acquire_owned().await.unwrap();
                let wait = t0.elapsed().as_secs_f64() * 1000.0;
                tokio::time::sleep(Duration::from_millis(60)).await;
                wait
            }));
        }

        // Spawn 6 queued heavy subprocess jobs (`sh -c 'sleep 0.12'`) competing for `heavy_limit`
        for _ in 0..6 {
            let sem = heavy_sem.clone();
            handles.push(tokio::spawn(async move {
                let t0 = Instant::now();
                let _p = sem.acquire_owned().await.unwrap();
                let wait = t0.elapsed().as_secs_f64() * 1000.0;
                let _ = tokio::process::Command::new("/bin/sh")
                    .args(["-c", "sleep 0.12"])
                    .output()
                    .await;
                wait
            }));
        }

        // Concurrently measure Review UI `/api/rpc` responsiveness while workers are running
        for _ in 0..10 {
            let t0 = Instant::now();
            let res = client
                .post(format!("{base}/api/rpc"))
                .bearer_auth(&owner_tok)
                .json(&json!({"cmd": "get_overview"}))
                .send()
                .await?;
            assert!(res.status().is_success());
            rpc_latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

            let (d, b, w) = crate::sysmon::process_tree_rss_mb(std::process::id());
            peak_rss_mb = peak_rss_mb.max(d + b + w);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        for h in handles {
            queue_waits_ms.push(h.await?);
        }
        queue_waits_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        rpc_latencies_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());

        matrix_results.push(json!({
            "heavyLimit": heavy_limit,
            "apiWorkers": api_workers,
            "elapsedMs": (t_start.elapsed().as_secs_f64() * 1000.0).round(),
            "peakProcessTreeRssMb": (peak_rss_mb * 10.0).round() / 10.0,
            "queueDelayP50Ms": (percentile(&queue_waits_ms, 0.50) * 10.0).round() / 10.0,
            "queueDelayP95Ms": (percentile(&queue_waits_ms, 0.95) * 10.0).round() / 10.0,
            "uiRpcLatencyP50Ms": (percentile(&rpc_latencies_ms, 0.50) * 10.0).round() / 10.0,
            "uiRpcLatencyP95Ms": (percentile(&rpc_latencies_ms, 0.95) * 10.0).round() / 10.0,
        }));
    }

    let _ = std::fs::remove_dir_all(&dir);
    Ok(json!({
        "configuredBots": total_bots,
        "idleDaemonRssMb": (idle_daemon_mb * 10.0).round() / 10.0,
        "matrix": matrix_results,
    }))
}

/// Real Acceptance Test Workflow:
/// 1. Named profile ("Babur TV") + ACL check
/// 2. Phone Take Over -> verify bot input blocks (`human_has_control`) & measure RPC latency
/// 3. Hand Back -> live browser capture (if Chrome present) -> close Chrome -> FFmpeg clip trim (if ffmpeg present) -> post artifact to thread
pub async fn run_acceptance_workflow() -> Result<Value> {
    let dir = std::env::temp_dir().join(format!(
        "meshbot-accept-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir)?;
    unsafe {
        std::env::set_var("AGENTMUX_HOME", dir.join("home"));
        std::env::set_var("AGENTMUX_SECRETS_FILE", dir.join("secrets.json"));
    }

    let vault = Arc::new(Vault::open_at(&dir.join("vault.db"), &dir.join("threads")).unwrap());
    let core = Core::with_vault(vault);
    let gw = Gateway::new(core.clone());

    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws)?;
    let room_id = core.vault.ensure_room_only(&ws.to_string_lossy(), "main")?;
    let sess_id = core.vault.new_session(&room_id, "Phone Acceptance")?;
    let social_bot = core.vault.add_bot("ClipBot")?;

    let profile = core.vault.create_browser_profile(&json!({
        "name": "Babur TV",
        "mode": "cdp",
        "allowedBots": [social_bot]
    }))?;

    let app = build_router(gw.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let owner_tok = gw.owner_token()?;
    let client = reqwest::Client::new();

    // Measure Take Over RPC round-trip latency from phone client
    let t_take = Instant::now();
    let take_res = client
        .post(format!("{base}/api/rpc"))
        .bearer_auth(&owner_tok)
        .json(&json!({"cmd": "browser_takeover", "args": {"viewerId": "phone-e2e"}}))
        .send()
        .await?;
    assert!(take_res.status().is_success());
    let takeover_latency_ms = t_take.elapsed().as_secs_f64() * 1000.0;

    // Bot must be blocked while human holds Take Over
    let blocked = crate::browser::ensure_session(&core, &profile, &social_bot)
        .await
        .unwrap_err();
    assert!(blocked.to_string().contains("human_has_control"));

    // Hand Back via RPC
    let hb_res = client
        .post(format!("{base}/api/rpc"))
        .bearer_auth(&owner_tok)
        .json(&json!({"cmd": "browser_handback", "args": {"viewerId": "phone-e2e"}}))
        .send()
        .await?;
    assert!(hb_res.status().is_success());

    let mut chrome_tested = false;
    if crate::browser::find_chrome_bin().is_some() {
        let nav = crate::browser::navigate(&core, &profile, &social_bot, "data:text/html,<h1>Babur%20TV%20Live</h1>").await;
        if nav.is_ok() {
            chrome_tested = true;
            let _ = crate::browser::close_browser(Some(&core));
        }
    }

    let mut ffmpeg_tested = false;
    let mut artifact_bytes = 0u64;
    if crate::browser::find_ffmpeg_bin().is_some() {
        let raw_mp4 = dir.join("raw.mp4");
        let trimmed_mp4 = dir.join("trimmed.mp4");
        // Generate a 2-second 320x240 synthetic clip and trim 1 second out with stream copy
        let generated = crate::browser::run_ffmpeg(
            &[
                "-y".into(),
                "-f".into(),
                "lavfi".into(),
                "-i".into(),
                "color=c=black:s=320x240:d=2".into(),
                "-t".into(),
                "2".into(),
                raw_mp4.to_string_lossy().to_string(),
            ],
            &raw_mp4,
        )
        .await;
        if generated.is_ok() {
            let trim = crate::browser::run_ffmpeg(
                &[
                    "-y".into(),
                    "-i".into(),
                    raw_mp4.to_string_lossy().to_string(),
                    "-ss".into(),
                    "0".into(),
                    "-t".into(),
                    "1".into(),
                    "-c".into(),
                    "copy".into(),
                    trimmed_mp4.to_string_lossy().to_string(),
                ],
                &trimmed_mp4,
            )
            .await?;
            artifact_bytes = trim["sizeBytes"].as_u64().unwrap_or(0);
            ffmpeg_tested = artifact_bytes > 0;
            let _ = core.vault.add_message(
                &sess_id,
                &room_id,
                &social_bot,
                Some("user"),
                "a2a_reply",
                &format!("Clip trimmed ({artifact_bytes} bytes): {}", trimmed_mp4.display()),
                None,
                None,
            );
        }
    }

    let (d, b, w) = crate::sysmon::process_tree_rss_mb(std::process::id());
    let _ = std::fs::remove_dir_all(&dir);

    Ok(json!({
        "takeoverPhoneLatencyMs": (takeover_latency_ms * 10.0).round() / 10.0,
        "chromeLiveTested": chrome_tested,
        "ffmpegTrimTested": ffmpeg_tested,
        "artifactBytes": artifact_bytes,
        "peakRssMb": ((d + b + w) * 10.0).round() / 10.0,
    }))
}
