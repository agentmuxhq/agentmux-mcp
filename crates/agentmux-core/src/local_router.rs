//! Managed local neural router runtime:
//! - EmbeddingGemma-300M (Q8 GGUF) via `llama-server --embeddings`
//! - Qwen3-Reranker-0.6B (Q8 GGUF) via `llama-server --reranking`
//!
//! Servers bind loopback-only, start on demand, track idle time, and shut down cleanly after
//! `engine.route.idle_secs` (default 600s) or on app/daemon exit. Tests can override URLs via
//! `AGENTMUX_ROUTE_EMBED_URL` / `AGENTMUX_ROUTE_RERANK_URL`.

use crate::vault::{ThreadCard, Vault};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const DEFAULT_EMBED_PORT: u16 = 18191;
const DEFAULT_RERANK_PORT: u16 = 18192;
const DEFAULT_IDLE_SECS: u64 = 600;
pub const EMBED_MODEL_ID: &str = "embeddinggemma-300m-q8";

#[derive(Clone, Debug)]
pub struct Discovery {
    pub llama_server: Option<PathBuf>,
    pub embed_model: Option<PathBuf>,
    pub rerank_model: Option<PathBuf>,
}

fn find_gguf_under(root: &Path, needle: &str) -> Option<PathBuf> {
    let Ok(rd) = std::fs::read_dir(root) else {
        return None;
    };
    let mut stack = vec![root.to_path_buf()];
    drop(rd);
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for ent in entries.flatten() {
            let p = ent.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                let low = name.to_lowercase();
                if low.ends_with(".gguf") && low.contains(needle) {
                    return Some(p);
                }
            }
        }
    }
    None
}

pub fn discover(vault: &Vault) -> Discovery {
    let llama_server = std::env::var_os("AGENTMUX_LLAMA_SERVER_BIN")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            ["/opt/homebrew/bin/llama-server", "/usr/local/bin/llama-server"]
                .iter()
                .map(PathBuf::from)
                .find(|p| p.is_file())
        })
        .or_else(|| crate::wakers::find_bin("llama-server"));

    let home = dirs::home_dir().unwrap_or_default();
    let hf_hub = home.join(".cache/huggingface/hub");
    let local_models = crate::config::home().join("models");

    let embed_model = vault
        .setting("engine.route.embed_model")
        .ok()
        .flatten()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| find_gguf_under(&local_models, "embeddinggemma"))
        .or_else(|| {
            find_gguf_under(
                &hf_hub.join("models--ggml-org--embeddinggemma-300M-GGUF"),
                "embeddinggemma",
            )
        });

    let rerank_model = vault
        .setting("engine.route.rerank_model")
        .ok()
        .flatten()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| find_gguf_under(&local_models, "qwen3-reranker"))
        .or_else(|| {
            find_gguf_under(
                &hf_hub.join("models--ggml-org--Qwen3-Reranker-0.6B-Q8_0-GGUF"),
                "qwen3-reranker",
            )
        });

    Discovery {
        llama_server,
        embed_model,
        rerank_model,
    }
}

struct ManagedProc {
    child: std::process::Child,
    url: String,
    last_used: Instant,
}

impl Drop for ManagedProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Runtime {
    embed: Mutex<Option<ManagedProc>>,
    rerank: Mutex<Option<ManagedProc>>,
    reaper_started: Mutex<bool>,
}

static RUNTIME: OnceLock<Arc<Runtime>> = OnceLock::new();

fn runtime() -> &'static Arc<Runtime> {
    RUNTIME.get_or_init(|| {
        Arc::new(Runtime {
            embed: Mutex::new(None),
            rerank: Mutex::new(None),
            reaper_started: Mutex::new(false),
        })
    })
}

fn pick_port(preferred: u16) -> u16 {
    if std::net::TcpListener::bind(("127.0.0.1", preferred)).is_ok() {
        return preferred;
    }
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .ok()
        .and_then(|l| l.local_addr().ok())
        .map(|a| a.port())
        .unwrap_or(preferred)
}

fn ensure_reaper(idle_secs: u64) {
    let rt = runtime().clone();
    let mut started = rt.reaper_started.lock().unwrap();
    if *started {
        return;
    }
    *started = true;
    drop(started);
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let ttl = Duration::from_secs(idle_secs.max(60));
                for slot in [&rt.embed, &rt.rerank] {
                    let mut guard = slot.lock().unwrap();
                    if let Some(p) = guard.as_ref() {
                        if p.last_used.elapsed() > ttl {
                            *guard = None;
                        }
                    }
                }
            }
        });
    }
}

pub fn shutdown() {
    if let Some(rt) = RUNTIME.get() {
        *rt.embed.lock().unwrap() = None;
        *rt.rerank.lock().unwrap() = None;
    }
}

async fn ensure_server(vault: &Vault, kind: &str) -> Result<String> {
    let env_key = if kind == "embed" {
        "AGENTMUX_ROUTE_EMBED_URL"
    } else {
        "AGENTMUX_ROUTE_RERANK_URL"
    };
    if let Ok(url) = std::env::var(env_key) {
        if !url.trim().is_empty() {
            return Ok(url.trim_end_matches('/').to_string());
        }
    }

    let idle_secs = vault
        .setting("engine.route.idle_secs")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_IDLE_SECS);
    ensure_reaper(idle_secs);

    let slot = if kind == "embed" {
        &runtime().embed
    } else {
        &runtime().rerank
    };

    {
        let mut guard = slot.lock().unwrap();
        if let Some(p) = guard.as_mut() {
            if p.child.try_wait().ok().flatten().is_none() {
                p.last_used = Instant::now();
                return Ok(p.url.clone());
            }
            *guard = None;
        }
    }

    let disc = discover(vault);
    let bin = disc
        .llama_server
        .ok_or_else(|| anyhow!("llama-server binary not found (install via `brew install llama.cpp`)"))?;
    let model = if kind == "embed" {
        disc.embed_model
            .ok_or_else(|| anyhow!("EmbeddingGemma-300M GGUF not found in ~/.cache/huggingface/hub or ~/.agentmux/models"))?
    } else {
        disc.rerank_model
            .ok_or_else(|| anyhow!("Qwen3-Reranker-0.6B GGUF not found in ~/.cache/huggingface/hub or ~/.agentmux/models"))?
    };

    let port = pick_port(if kind == "embed" {
        DEFAULT_EMBED_PORT
    } else {
        DEFAULT_RERANK_PORT
    });
    let url = format!("http://127.0.0.1:{port}");
    let log_dir = crate::config::home().join("logs");
    let _ = std::fs::create_dir_all(&log_dir);
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir.join(format!("route-{kind}.log")))
        .ok();

    let mut cmd = std::process::Command::new(&bin);
    cmd.args([
        "-m",
        &model.to_string_lossy(),
        "--host",
        "127.0.0.1",
        "--port",
        &port.to_string(),
        "-c",
        "4096",
        "-b",
        "2048",
        "-ub",
        "2048",
        "-ngl",
        "99",
        "--no-webui",
    ]);
    if kind == "embed" {
        cmd.arg("--embeddings");
    } else {
        cmd.args(["--reranking", "-np", "1", "--cache-reuse", "256"]);
    }
    cmd.stdin(std::process::Stdio::null());
    if let Some(f) = log_file {
        let f2 = f.try_clone().ok();
        cmd.stdout(f);
        if let Some(errf) = f2 {
            cmd.stderr(errf);
        }
    } else {
        cmd.stdout(std::process::Stdio::null());
        cmd.stderr(std::process::Stdio::null());
    }

    let mut child = cmd.spawn().map_err(|e| anyhow!("failed to spawn llama-server ({kind}): {e}"))?;
    let client = reqwest::Client::builder().timeout(Duration::from_secs(2)).build()?;
    let health_url = format!("{url}/health");
    let mut ready = false;
    for _ in 0..120 {
        if let Ok(Some(st)) = child.try_wait() {
            bail!("llama-server ({kind}) exited early with {st}");
        }
        if let Ok(r) = client.get(&health_url).send().await {
            if let Ok(v) = r.json::<Value>().await {
                if v["status"].as_str() == Some("ok") {
                    ready = true;
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    if !ready {
        let _ = child.kill();
        bail!("llama-server ({kind}) timed out waiting for /health");
    }

    let mut guard = slot.lock().unwrap();
    *guard = Some(ManagedProc {
        child,
        url: url.clone(),
        last_used: Instant::now(),
    });
    Ok(url)
}

fn l2_normalize(mut v: Vec<f32>) -> Vec<f32> {
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in &mut v {
            *x /= norm;
        }
    }
    v
}

pub async fn embed_texts(vault: &Vault, texts: &[String], is_query: bool) -> Result<Vec<Vec<f32>>> {
    if texts.is_empty() {
        return Ok(vec![]);
    }
    let url = ensure_server(vault, "embed").await?;
    let client = reqwest::Client::builder().timeout(Duration::from_secs(60)).build()?;
    let mut out = Vec::with_capacity(texts.len());
    for chunk in texts.chunks(32) {
        let prefixed: Vec<String> = chunk
            .iter()
            .map(|t| {
                if is_query {
                    format!("task: search result | query: {t}")
                } else {
                    format!("title: none | text: {t}")
                }
            })
            .collect();
        let resp = client
            .post(format!("{url}/v1/embeddings"))
            .json(&json!({ "input": prefixed }))
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("local embed HTTP {}", resp.status());
        }
        let body: Value = resp.json().await?;
        let arr = body["data"]
            .as_array()
            .ok_or_else(|| anyhow!("local embed response missing data[]"))?;
        for item in arr {
            let vec: Vec<f32> = item["embedding"]
                .as_array()
                .ok_or_else(|| anyhow!("local embed item missing embedding[]"))?
                .iter()
                .filter_map(|x| x.as_f64().map(|f| f as f32))
                .collect();
            out.push(l2_normalize(vec));
        }
    }
    if out.len() != texts.len() {
        bail!("local embed returned {} vectors for {} texts", out.len(), texts.len());
    }
    Ok(out)
}

pub async fn rerank_docs(vault: &Vault, query: &str, docs: &[String]) -> Result<Vec<f64>> {
    if docs.is_empty() {
        return Ok(vec![]);
    }
    let url = ensure_server(vault, "rerank").await?;
    let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?;
    let resp = client
        .post(format!("{url}/v1/rerank"))
        .json(&json!({
            "query": crate::memory::clip(query, 1800),
            "documents": docs,
            "top_n": docs.len(),
        }))
        .send()
        .await?;
    if !resp.status().is_success() {
        bail!("local rerank HTTP {}", resp.status());
    }
    let body: Value = resp.json().await?;
    let mut scores = vec![0.0f64; docs.len()];
    if let Some(arr) = body["results"].as_array() {
        for r in arr {
            if let (Some(idx), Some(sc)) = (r["index"].as_u64(), r["relevance_score"].as_f64()) {
                if (idx as usize) < scores.len() {
                    scores[idx as usize] = sc;
                }
            }
        }
    }
    Ok(scores)
}

/// Ensure every session in `session_ids` has an up-to-date embedding in `am_thread_cards`.
pub async fn ensure_thread_cards(
    vault: &Vault,
    session_ids: &[String],
) -> Result<Vec<(ThreadCard, Vec<f32>)>> {
    let mut cards = Vec::new();
    let mut missing_indices = Vec::new();
    let mut missing_texts = Vec::new();
    let mut out: Vec<(ThreadCard, Vec<f32>)> = Vec::new();

    for sid in session_ids {
        let Some(card) = vault.build_thread_card(sid)? else {
            continue;
        };
        if let Some((h, _txt, model, vec)) = vault.get_thread_card(sid)? {
            if h == card.card_hash && model == EMBED_MODEL_ID && !vec.is_empty() {
                out.push((card, vec));
                continue;
            }
        }
        missing_indices.push(cards.len());
        missing_texts.push(card.card_text.clone());
        cards.push(card);
    }

    if !missing_texts.is_empty() {
        let vecs = embed_texts(vault, &missing_texts, false).await?;
        for (card, vec) in cards.into_iter().zip(vecs.into_iter()) {
            vault.upsert_thread_card(
                &card.session_id,
                &card.room_id,
                &card.card_hash,
                &card.card_text,
                EMBED_MODEL_ID,
                &vec,
            )?;
            out.push((card, vec));
        }
    }

    Ok(out)
}

pub fn status(vault: &Vault) -> Value {
    let disc = discover(vault);
    let rt = runtime();
    let embed_running = rt
        .embed
        .lock()
        .unwrap()
        .as_mut()
        .is_some_and(|p| p.child.try_wait().ok().flatten().is_none());
    let rerank_running = rt
        .rerank
        .lock()
        .unwrap()
        .as_mut()
        .is_some_and(|p| p.child.try_wait().ok().flatten().is_none());
    let idle_secs = vault
        .setting("engine.route.idle_secs")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_IDLE_SECS);
    let cached_cards = vault.count_thread_cards().unwrap_or(0);
    let model = crate::route_model::load(vault);

    json!({
        "available": disc.llama_server.is_some() && disc.embed_model.is_some() && disc.rerank_model.is_some(),
        "llamaServerPath": disc.llama_server.map(|p| p.display().to_string()),
        "embedModelPath": disc.embed_model.map(|p| p.display().to_string()),
        "rerankModelPath": disc.rerank_model.map(|p| p.display().to_string()),
        "embedRunning": embed_running,
        "rerankRunning": rerank_running,
        "idleSecs": idle_secs,
        "cachedCards": cached_cards,
        "model": {
            "version": model.version,
            "trainedAt": model.trained_at,
            "topK": model.top_k,
            "tau": model.tau,
            "certified": model.certified,
            "effectiveTau": crate::route_model::effective_tau(vault, &model),
        },
    })
}
