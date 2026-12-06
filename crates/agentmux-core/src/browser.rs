//! Named-Profile Dual-Mode Browser Engine (Stealth Xvfb+xdotool OR Fast CDP),
//! Epoch-Safe `Take Over` / `Hand Back` Control Lease, Live Screencast Frame Buffer,
//! Native Rust Web Reader/Search, and Bounded FFmpeg Media Pipeline.

use crate::core::Core;
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProfile {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub mode: String, // "cdp" | "stealth"
    pub allowed_bots: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControllerKind {
    None,
    Bot,
    Human,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserStatus {
    pub running: bool,
    pub profile_id: Option<String>,
    pub profile_name: Option<String>,
    pub mode: String,
    pub controller: ControllerKind,
    pub controller_id: Option<String>,
    pub epoch: u64,
    pub current_url: String,
    pub title: String,
    pub has_frame: bool,
    pub frame_updated_at: Option<String>,
    pub chrome_available: bool,
    pub ffmpeg_available: bool,
    pub xvfb_available: bool,
}

struct RunningSession {
    profile: BrowserProfile,
    mode: String,
    child: Child,
    xvfb_child: Option<Child>,
    cdp_port: Option<u16>,
    display_num: Option<u16>,
    last_activity: Instant,
}

struct BrowserRuntime {
    session: Option<RunningSession>,
    controller: ControllerKind,
    controller_id: Option<String>,
    epoch: u64,
    current_url: String,
    title: String,
    latest_frame_b64: Option<String>,
    frame_updated_at: Option<String>,
    last_auto_open: Option<Instant>,
    cmd_seq: u64,
}

impl Default for BrowserRuntime {
    fn default() -> Self {
        Self {
            session: None,
            controller: ControllerKind::None,
            controller_id: None,
            epoch: 1,
            current_url: String::new(),
            title: String::new(),
            latest_frame_b64: None,
            frame_updated_at: None,
            last_auto_open: None,
            cmd_seq: 1,
        }
    }
}

static RUNTIME: OnceLock<Mutex<BrowserRuntime>> = OnceLock::new();

fn rt() -> &'static Mutex<BrowserRuntime> {
    RUNTIME.get_or_init(|| Mutex::new(BrowserRuntime::default()))
}

pub fn profiles_root() -> PathBuf {
    crate::config::home().join("browser-profiles")
}

pub fn profile_dir(slug: &str) -> PathBuf {
    profiles_root().join(slug)
}

pub fn find_chrome_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("MESHBOT_CHROME_BIN").or_else(|_| std::env::var("CHROME_BIN")) {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let candidates = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/snap/bin/chromium",
    ];
    for c in candidates {
        let p = Path::new(c);
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    for name in ["google-chrome", "chromium", "chromium-browser"] {
        if let Some(p) = crate::wakers::find_bin(name) {
            return Some(p);
        }
    }
    None
}

pub fn find_ffmpeg_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("MESHBOT_FFMPEG_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    crate::wakers::find_bin("ffmpeg")
}

pub fn xvfb_available() -> bool {
    crate::wakers::find_bin("Xvfb").is_some() && crate::wakers::find_bin("xdotool").is_some()
}

pub fn status_label() -> String {
    let g = rt().lock().unwrap();
    if g.session.is_none() {
        return "asleep".into();
    }
    match g.controller {
        ControllerKind::Human => "human_control".into(),
        ControllerKind::Bot => "bot_active".into(),
        ControllerKind::None => "awake".into(),
    }
}

pub fn status() -> BrowserStatus {
    let mut g = rt().lock().unwrap();
    if let Some(s) = g.session.as_mut() {
        if let Ok(Some(_)) = s.child.try_wait() {
            g.session = None;
            if g.controller == ControllerKind::Bot {
                g.controller = ControllerKind::None;
                g.controller_id = None;
                g.epoch += 1;
            }
        }
    }
    BrowserStatus {
        running: g.session.is_some(),
        profile_id: g.session.as_ref().map(|s| s.profile.id.clone()),
        profile_name: g.session.as_ref().map(|s| s.profile.name.clone()),
        mode: g.session.as_ref().map(|s| s.mode.clone()).unwrap_or_else(|| "cdp".into()),
        controller: g.controller.clone(),
        controller_id: g.controller_id.clone(),
        epoch: g.epoch,
        current_url: g.current_url.clone(),
        title: g.title.clone(),
        has_frame: g.latest_frame_b64.is_some(),
        frame_updated_at: g.frame_updated_at.clone(),
        chrome_available: find_chrome_bin().is_some(),
        ffmpeg_available: find_ffmpeg_bin().is_some(),
        xvfb_available: xvfb_available(),
    }
}

pub fn latest_frame() -> Value {
    let g = rt().lock().unwrap();
    json!({
        "frameB64": g.latest_frame_b64,
        "updatedAt": g.frame_updated_at,
        "currentUrl": g.current_url,
        "title": g.title,
        "epoch": g.epoch,
        "controller": g.controller,
    })
}

pub fn profile_allows_bot(profile: &BrowserProfile, bot_id: &str) -> bool {
    if bot_id == "user" || bot_id.is_empty() {
        return true;
    }
    profile.allowed_bots.iter().any(|b| b == "*" || b == bot_id)
}

/// Epoch-safe human Take Over (adapted from hermes-bot-kit/computer-viewer).
/// Immediately blocks bot browser tool input with `human_has_control`.
pub fn take_over(core: Option<&Core>, viewer_id: &str) -> BrowserStatus {
    {
        let mut g = rt().lock().unwrap();
        g.epoch += 1;
        g.controller = ControllerKind::Human;
        g.controller_id = Some(viewer_id.to_string());
    }
    let st = status();
    if let Some(c) = core {
        c.emit("browser", json!({"action": "lease", "status": st}));
    }
    st
}

/// Hand control back from human to bots. Requires matching `viewer_id`, or `force_epoch == Some(current_epoch)`.
pub fn hand_back(core: Option<&Core>, viewer_id: &str, force_epoch: Option<u64>) -> Result<BrowserStatus> {
    {
        let mut g = rt().lock().unwrap();
        if g.controller == ControllerKind::Human {
            let same_viewer = g.controller_id.as_deref() == Some(viewer_id);
            let epoch_ok = force_epoch.is_some_and(|e| e == g.epoch);
            if !same_viewer && !epoch_ok {
                if force_epoch.is_some() {
                    bail!("stale_epoch: lease epoch changed ({}), refresh and retry", g.epoch);
                }
                bail!("human lease is held by another viewer; use Hand back (force) with epoch {}", g.epoch);
            }
        }
        g.epoch += 1;
        g.controller = ControllerKind::None;
        g.controller_id = None;
    }
    let st = status();
    if let Some(c) = core {
        c.emit("browser", json!({"action": "lease", "status": st}));
    }
    Ok(st)
}

pub fn close_browser(core: Option<&Core>) -> BrowserStatus {
    {
        let mut g = rt().lock().unwrap();
        if let Some(mut s) = g.session.take() {
            let _ = s.child.kill();
            let _ = s.child.wait();
            if let Some(mut xv) = s.xvfb_child.take() {
                let _ = xv.kill();
                let _ = xv.wait();
            }
        }
        g.epoch += 1;
        g.controller = ControllerKind::None;
        g.controller_id = None;
    }
    let st = status();
    if let Some(c) = core {
        c.emit("browser", json!({"action": "closed", "status": st}));
    }
    st
}

/// Reap idle Chromium sessions (called periodically by daemon loop) while preserving disk profiles.
pub fn reap_idle_if_needed(core: Option<&Core>, max_idle_secs: u64) -> bool {
    let should_close = {
        let g = rt().lock().unwrap();
        let Some(s) = g.session.as_ref() else {
            return false;
        };
        g.controller != ControllerKind::Human && s.last_activity.elapsed() > Duration::from_secs(max_idle_secs)
    };
    if should_close {
        close_browser(core);
        return true;
    }
    false
}

/// Ensure a profile's browser session is running and the caller is permitted to control it.
pub async fn ensure_session(core: &Core, profile: &BrowserProfile, caller: &str) -> Result<()> {
    if caller != "user" && !profile_allows_bot(profile, caller) {
        bail!(
            "profile_access_denied: Bot '@{caller}' is not granted access to browser profile '{}'. Grant access in the Live Browser panel first.",
            profile.name
        );
    }

    // Check control lease & single-controller lock before doing anything
    {
        let mut g = rt().lock().unwrap();
        if caller != "user" && g.controller == ControllerKind::Human {
            bail!(
                "human_has_control: human owner holds browser control (epoch {}). Wait for Hand back.",
                g.epoch
            );
        }
        let cur_ctrl = g.controller.clone();
        let cur_ctrl_id = g.controller_id.clone();
        if let Some(s) = g.session.as_mut() {
            let dead = matches!(s.child.try_wait(), Ok(Some(_)));
            if !dead && s.profile.id == profile.id {
                if caller != "user"
                    && cur_ctrl == ControllerKind::Bot
                    && cur_ctrl_id.as_deref() != Some(caller)
                {
                    bail!(
                        "profile_busy: profile '{}' is currently controlled by @{}",
                        profile.name,
                        cur_ctrl_id.as_deref().unwrap_or("other")
                    );
                }
                s.last_activity = Instant::now();
                if caller != "user" {
                    g.controller = ControllerKind::Bot;
                    g.controller_id = Some(caller.to_string());
                }
                let auto_open = g.last_auto_open.is_none_or(|t| t.elapsed() > Duration::from_secs(30));
                if auto_open && caller != "user" {
                    g.last_auto_open = Some(Instant::now());
                    core.emit("browser", json!({"action": "opened", "profile": profile.id}));
                }
                return Ok(());
            }
            // Different profile or dead process -> cleanly stop existing session
            let _ = s.child.kill();
            let _ = s.child.wait();
            if let Some(mut xv) = s.xvfb_child.take() {
                let _ = xv.kill();
                let _ = xv.wait();
            }
            g.session = None;
        }
    }

    let chrome = find_chrome_bin().ok_or_else(|| {
        anyhow!("Chrome/Chromium binary not found. Install Google Chrome or set MESHBOT_CHROME_BIN.")
    })?;

    let pdir = profile_dir(&profile.slug);
    std::fs::create_dir_all(&pdir)?;

    let want_stealth = profile.mode == "stealth" && xvfb_available();
    if want_stealth {
        let display_num: u16 = 95 + (std::process::id() % 90) as u16;
        let disp = format!(":{display_num}");
        let xvfb = Command::new("Xvfb")
            .args([&disp, "-screen", "0", "1280x800x24", "-nolisten", "tcp"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("spawn Xvfb")?;
        std::thread::sleep(Duration::from_millis(350));
        let child = Command::new(&chrome)
            .env("DISPLAY", &disp)
            .args([
                &format!("--user-data-dir={}", pdir.display()),
                "--window-size=1280,800",
                "--no-first-run",
                "--no-default-browser-check",
                "about:blank",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("spawn stealth Chrome")?;

        let mut g = rt().lock().unwrap();
        g.session = Some(RunningSession {
            profile: profile.clone(),
            mode: "stealth".into(),
            child,
            xvfb_child: Some(xvfb),
            cdp_port: None,
            display_num: Some(display_num),
            last_activity: Instant::now(),
        });
        g.epoch += 1;
        if caller != "user" {
            g.controller = ControllerKind::Bot;
            g.controller_id = Some(caller.to_string());
            g.last_auto_open = Some(Instant::now());
        }
    } else {
        // Pick an ephemeral local TCP port for private 127.0.0.1 CDP
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        drop(listener);

        let child = Command::new(&chrome)
            .args([
                "--headless=new",
                &format!("--remote-debugging-port={port}"),
                "--remote-debugging-address=127.0.0.1",
                &format!("--user-data-dir={}", pdir.display()),
                "--window-size=1280,800",
                "--disable-blink-features=AutomationControlled",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-gpu",
                "about:blank",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("spawn CDP Chromium")?;

        // Wait up to 6 seconds for CDP /json/version
        let client = reqwest::Client::builder().timeout(Duration::from_secs(2)).build()?;
        let mut ready = false;
        for _ in 0..30 {
            if let Ok(r) = client.get(format!("http://127.0.0.1:{port}/json/list")).send().await {
                if r.status().is_success() {
                    ready = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        if !ready {
            tracing::warn!("CDP port {port} slow to respond; continuing");
        }

        let mut g = rt().lock().unwrap();
        g.session = Some(RunningSession {
            profile: profile.clone(),
            mode: "cdp".into(),
            child,
            xvfb_child: None,
            cdp_port: Some(port),
            display_num: None,
            last_activity: Instant::now(),
        });
        g.epoch += 1;
        if caller != "user" {
            g.controller = ControllerKind::Bot;
            g.controller_id = Some(caller.to_string());
            g.last_auto_open = Some(Instant::now());
        }
    }

    core.emit("browser", json!({"action": "opened", "status": status()}));
    Ok(())
}

/// Minimal RFC 6455 WebSocket CDP call against `127.0.0.1:<port>`.
async fn cdp_send(port: u16, method: &str, params: Value) -> Result<Value> {
    let list: Value = reqwest::Client::new()
        .get(format!("http://127.0.0.1:{port}/json/list"))
        .send()
        .await?
        .json()
        .await?;
    let ws_url = list
        .as_array()
        .and_then(|arr| arr.iter().find(|t| t["type"] == "page").or_else(|| arr.first()))
        .and_then(|t| t["webSocketDebuggerUrl"].as_str())
        .ok_or_else(|| anyhow!("no CDP page target on port {port}"))?
        .to_string();

    let stripped = ws_url
        .strip_prefix("ws://")
        .ok_or_else(|| anyhow!("unsupported ws url: {ws_url}"))?;
    let (host_port, path) = stripped.split_once('/').ok_or_else(|| anyhow!("bad ws url"))?;
    let path = format!("/{path}");

    let cmd_id = {
        let mut g = rt().lock().unwrap();
        g.cmd_seq += 1;
        g.cmd_seq
    };

    let mut stream = tokio::net::TcpStream::connect(host_port).await?;
    let key = base64::engine::general_purpose::STANDARD.encode(uuid::Uuid::new_v4().as_bytes());
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await?;

    let mut hdr_buf = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    while hdr_buf.len() < 8192 {
        stream.read_exact(&mut byte).await?;
        hdr_buf.push(byte[0]);
        if hdr_buf.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let hdr_str = String::from_utf8_lossy(&hdr_buf);
    if !hdr_str.contains("101 ") {
        bail!("CDP websocket handshake failed: {hdr_str}");
    }

    let payload = serde_json::to_vec(&json!({
        "id": cmd_id,
        "method": method,
        "params": params,
    }))?;
    ws_write_text_frame(&mut stream, &payload).await?;

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if Instant::now() > deadline {
            bail!("CDP {method} timed out");
        }
        let msg = ws_read_frame(&mut stream).await?;
        if let Ok(v) = serde_json::from_slice::<Value>(&msg) {
            if v.get("id").and_then(|x| x.as_u64()) == Some(cmd_id) {
                if let Some(err) = v.get("error") {
                    bail!("CDP {method} error: {err}");
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }
}

async fn ws_write_text_frame(stream: &mut tokio::net::TcpStream, payload: &[u8]) -> Result<()> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x81); // FIN + Text
    let len = payload.len();
    if len <= 125 {
        frame.push(0x80 | (len as u8));
    } else if len <= 65535 {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    let mask = [0x12, 0x34, 0x56, 0x78];
    frame.extend_from_slice(&mask);
    for (i, b) in payload.iter().enumerate() {
        frame.push(b ^ mask[i % 4]);
    }
    stream.write_all(&frame).await?;
    Ok(())
}

async fn ws_read_frame(stream: &mut tokio::net::TcpStream) -> Result<Vec<u8>> {
    loop {
        let mut h = [0u8; 2];
        stream.read_exact(&mut h).await?;
        let opcode = h[0] & 0x0f;
        let masked = (h[1] & 0x80) != 0;
        let mut len = (h[1] & 0x7f) as u64;
        if len == 126 {
            let mut b = [0u8; 2];
            stream.read_exact(&mut b).await?;
            len = u16::from_be_bytes(b) as u64;
        } else if len == 127 {
            let mut b = [0u8; 8];
            stream.read_exact(&mut b).await?;
            len = u64::from_be_bytes(b);
        }
        let mut mask = [0u8; 4];
        if masked {
            stream.read_exact(&mut mask).await?;
        }
        let mut data = vec![0u8; len as usize];
        stream.read_exact(&mut data).await?;
        if masked {
            for (i, b) in data.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        if opcode == 0x08 {
            bail!("CDP websocket closed");
        }
        if opcode == 0x09 || opcode == 0x0A {
            continue;
        }
        return Ok(data);
    }
}

fn cdp_port_for_active() -> Result<(String, Option<u16>, Option<u16>)> {
    let mut g = rt().lock().unwrap();
    let Some(s) = g.session.as_mut() else {
        bail!("no browser session running");
    };
    s.last_activity = Instant::now();
    Ok((s.mode.clone(), s.cdp_port, s.display_num))
}

pub async fn navigate(core: &Core, profile: &BrowserProfile, caller: &str, url: &str) -> Result<Value> {
    ensure_session(core, profile, caller).await?;
    let (mode, cdp_port, display_num) = cdp_port_for_active()?;
    if mode == "cdp" {
        let port = cdp_port.ok_or_else(|| anyhow!("missing CDP port"))?;
        cdp_send(port, "Page.navigate", json!({"url": url})).await?;
        tokio::time::sleep(Duration::from_millis(800)).await;
        let title_v = cdp_send(port, "Runtime.evaluate", json!({"expression": "document.title"})).await.ok();
        let url_v = cdp_send(port, "Runtime.evaluate", json!({"expression": "location.href"})).await.ok();
        let title = title_v.and_then(|v| v["result"]["value"].as_str().map(String::from)).unwrap_or_default();
        let cur_url = url_v.and_then(|v| v["result"]["value"].as_str().map(String::from)).unwrap_or_else(|| url.into());
        let shot = cdp_send(port, "Page.captureScreenshot", json!({"format": "jpeg", "quality": 72})).await?;
        let frame_b64 = shot["data"].as_str().map(String::from);
        {
            let mut g = rt().lock().unwrap();
            g.title = title.clone();
            g.current_url = cur_url.clone();
            if let Some(f) = &frame_b64 {
                g.latest_frame_b64 = Some(f.clone());
                g.frame_updated_at = Some(crate::vault::now());
            }
        }
        core.emit("browser", json!({"action": "frame", "status": status()}));
        Ok(json!({"url": cur_url, "title": title, "captured": frame_b64.is_some()}))
    } else {
        let disp = format!(":{}", display_num.unwrap_or(95));
        let _ = Command::new("xdotool").env("DISPLAY", &disp).args(["key", "ctrl+l"]).status();
        let _ = Command::new("xdotool").env("DISPLAY", &disp).args(["type", "--delay", "20", url]).status();
        let _ = Command::new("xdotool").env("DISPLAY", &disp).args(["key", "Return"]).status();
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let frame = capture_frame(Some(core)).await?;
        Ok(json!({"url": url, "mode": "stealth", "captured": frame["frameB64"].is_string()}))
    }
}

pub async fn capture_frame(core: Option<&Core>) -> Result<Value> {
    let (mode, cdp_port, display_num) = cdp_port_for_active()?;
    let b64 = if mode == "cdp" {
        let port = cdp_port.ok_or_else(|| anyhow!("missing CDP port"))?;
        let shot = cdp_send(port, "Page.captureScreenshot", json!({"format": "jpeg", "quality": 72})).await?;
        shot["data"].as_str().map(String::from)
    } else {
        let disp = format!(":{}", display_num.unwrap_or(95));
        let tmp = std::env::temp_dir().join(format!("meshbot-shot-{}.jpg", std::process::id()));
        if let Some(ff) = find_ffmpeg_bin() {
            let _ = Command::new(ff)
                .args(["-y", "-f", "x11grab", "-video_size", "1280x800", "-i", &disp, "-vframes", "1", &tmp.to_string_lossy()])
                .stderr(Stdio::null())
                .status();
        } else {
            let _ = Command::new("import").env("DISPLAY", &disp).args(["-window", "root", &tmp.to_string_lossy()]).status();
        }
        let bytes = std::fs::read(&tmp).ok();
        let _ = std::fs::remove_file(&tmp);
        bytes.map(|b| base64::engine::general_purpose::STANDARD.encode(b))
    };
    {
        let mut g = rt().lock().unwrap();
        if let Some(ref data) = b64 {
            g.latest_frame_b64 = Some(data.clone());
            g.frame_updated_at = Some(crate::vault::now());
        }
    }
    if let Some(c) = core {
        c.emit("browser", json!({"action": "frame", "status": status()}));
    }
    Ok(latest_frame())
}

pub async fn dispatch_input(
    core: &Core,
    profile: Option<&BrowserProfile>,
    caller: &str,
    kind: &str,
    x: Option<f64>,
    y: Option<f64>,
    text: Option<&str>,
    key: Option<&str>,
) -> Result<Value> {
    if let Some(p) = profile {
        ensure_session(core, p, caller).await?;
    } else if caller != "user" {
        let g = rt().lock().unwrap();
        if g.controller == ControllerKind::Human {
            bail!("human_has_control: human owner holds browser control (epoch {})", g.epoch);
        }
    }

    let (mode, cdp_port, display_num) = cdp_port_for_active()?;
    if mode == "cdp" {
        let port = cdp_port.ok_or_else(|| anyhow!("missing CDP port"))?;
        match kind {
            "click" => {
                let cx = x.unwrap_or(0.0);
                let cy = y.unwrap_or(0.0);
                cdp_send(port, "Input.dispatchMouseEvent", json!({"type":"mousePressed","x":cx,"y":cy,"button":"left","clickCount":1})).await?;
                cdp_send(port, "Input.dispatchMouseEvent", json!({"type":"mouseReleased","x":cx,"y":cy,"button":"left","clickCount":1})).await?;
            }
            "type" => {
                let txt = text.unwrap_or("");
                cdp_send(port, "Input.insertText", json!({"text": txt})).await?;
            }
            "key" => {
                let k = key.unwrap_or("Enter");
                cdp_send(port, "Input.dispatchKeyEvent", json!({"type":"keyDown","key":k})).await?;
                cdp_send(port, "Input.dispatchKeyEvent", json!({"type":"keyUp","key":k})).await?;
            }
            "scroll" => {
                let dy = y.unwrap_or(240.0);
                cdp_send(port, "Input.dispatchMouseEvent", json!({"type":"mouseWheel","x":x.unwrap_or(640.0),"y":400.0,"deltaX":0,"deltaY":dy})).await?;
            }
            other => bail!("unknown input kind '{other}'"),
        }
    } else {
        let disp = format!(":{}", display_num.unwrap_or(95));
        match kind {
            "click" => {
                let cx = x.unwrap_or(0.0).round() as i64;
                let cy = y.unwrap_or(0.0).round() as i64;
                let _ = Command::new("xdotool").env("DISPLAY", &disp).args(["mousemove", &cx.to_string(), &cy.to_string(), "click", "1"]).status();
            }
            "type" => {
                let txt = text.unwrap_or("");
                let _ = Command::new("xdotool").env("DISPLAY", &disp).args(["type", "--delay", "15", txt]).status();
            }
            "key" => {
                let k = key.unwrap_or("Return");
                let _ = Command::new("xdotool").env("DISPLAY", &disp).args(["key", k]).status();
            }
            "scroll" => {
                let btn = if y.unwrap_or(0.0) >= 0.0 { "5" } else { "4" };
                let _ = Command::new("xdotool").env("DISPLAY", &disp).args(["click", btn]).status();
            }
            other => bail!("unknown input kind '{other}'"),
        }
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    capture_frame(Some(core)).await
}

/// Zero-browser-RAM HTTP web page reader (strips scripts/styles into clean readable text).
pub async fn web_fetch(url: &str, max_chars: usize) -> Result<Value> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("MeshBot/1.1 (+https://meshbot.dev)")
        .build()?;
    let res = client.get(url).send().await?;
    let status_code = res.status().as_u16();
    let final_url = res.url().to_string();
    let html = res.text().await?;
    let text = strip_html_to_text(&html);
    let clipped = crate::memory::clip(&text, max_chars.clamp(500, 32_000));
    Ok(json!({
        "url": final_url,
        "status": status_code,
        "text": clipped,
    }))
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Zero-browser-RAM organic web search (DuckDuckGo HTML fallback, zero search API key needed).
pub async fn web_search(query: &str, limit: usize) -> Result<Value> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .user_agent("Mozilla/5.0 (compatible; MeshBot/1.1)")
        .build()?;
    let url = format!("https://html.duckduckgo.com/html/?q={}", url_encode(query));
    let html = client
        .get(&url)
        .send()
        .await?
        .text()
        .await?;
    let mut results = Vec::new();
    for chunk in html.split("class=\"result__a\"").skip(1) {
        let href = chunk
            .split("href=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("");
        let title_raw = chunk
            .split('>')
            .nth(1)
            .and_then(|s| s.split("</a>").next())
            .unwrap_or("");
        let snippet_raw = chunk
            .split("class=\"result__snippet\"")
            .nth(1)
            .and_then(|s| s.split('>').nth(1))
            .and_then(|s| s.split("</a>").next().or_else(|| s.split("</div>").next()))
            .unwrap_or("");
        let title = strip_html_to_text(title_raw).trim().to_string();
        let snippet = strip_html_to_text(snippet_raw).trim().to_string();
        if !title.is_empty() && !href.is_empty() {
            results.push(json!({"title": title, "url": href, "snippet": snippet}));
            if results.len() >= limit.clamp(1, 20) {
                break;
            }
        }
    }
    Ok(json!({"query": query, "results": results}))
}

fn strip_html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let mut skip_block = false;
    let lower = html.to_lowercase();
    let bytes = html.as_bytes();
    let lower_bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !in_tag && bytes[i] == b'<' {
            if lower_bytes[i..].starts_with(b"<script") || lower_bytes[i..].starts_with(b"<style") {
                skip_block = true;
            } else if lower_bytes[i..].starts_with(b"</script") || lower_bytes[i..].starts_with(b"</style") {
                skip_block = false;
            }
            in_tag = true;
            i += 1;
            continue;
        }
        if in_tag {
            if bytes[i] == b'>' {
                in_tag = false;
                if !skip_block {
                    out.push(' ');
                }
            }
            i += 1;
            continue;
        }
        if !skip_block {
            if let Some(ch) = html[i..].chars().next() {
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
        }
        i += 1;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Bounded FFmpeg media pipeline (`-threads 1` by default on low-core nodes; supports both
/// stream-copy `-c copy` and full frame-exact cuts/re-encodes).
pub async fn run_ffmpeg(args: &[String], output_path: &Path) -> Result<Value> {
    let ff = find_ffmpeg_bin().ok_or_else(|| anyhow!("ffmpeg binary not found on PATH"))?;
    let _permit = crate::wakers::acquire_heavy_permit().await;
    if let Some(p) = output_path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let out = tokio::process::Command::new(ff)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("ffmpeg failed: {}", crate::memory::clip(&stderr, 600));
    }
    let size = std::fs::metadata(output_path).map(|m| m.len()).unwrap_or(0);
    Ok(json!({
        "ok": true,
        "outputPath": output_path.to_string_lossy(),
        "sizeBytes": size,
    }))
}

pub async fn idle_reaper_loop(core: Arc<Core>) {
    loop {
        tokio::time::sleep(Duration::from_secs(15)).await;
        reap_idle_if_needed(Some(&core), 90);
    }
}

pub fn spawn_idle_reaper(core: Arc<Core>) {
    if let Ok(h) = tokio::runtime::Handle::try_current() {
        h.spawn(idle_reaper_loop(core));
    }
}

// Keep unused imports silent if TcpStream/Read/Write are only used in future extensions
fn _keep() {
    let _ = std::marker::PhantomData::<(TcpStream, Box<dyn Read>, Box<dyn Write>)>;
}
