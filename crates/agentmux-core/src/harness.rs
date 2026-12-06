//! Pluggable Backend Harness Layer (`NativeHarness` + isolated `HermesHarness`).
//!
//! Each Bot in `am_bot` selects a harness (`"native"` | `"hermes"` | `"remote"`).
//! - `NativeHarness` runs any CLI coding agent (`cursor`, `claude`, `codex`, `gemini`, `opencode`)
//!   or Direct HTTP API (`nous`, `deepseek`, `minimax`, `openrouter`, `zai`, `kimi`), injects
//!   `SOUL.md` + `RULES.md` + capped `MEMORY.md`, and optionally uses a lightweight `auxiliary`
//!   model to consolidate/compress memory.
//! - `HermesHarness` provisions an isolated per-bot `HERMES_HOME` (`~/.agentmux/bots/<id>/hermes/`),
//!   syncs `config.yaml` (main model, `fallback_providers`, `auxiliary`, and `mcp_servers.agentmux`),
//!   mirrors `SOUL/RULES/MEMORY.md`, and enforces AgentMux Worktree/Snapshot/worker-git safety.

use crate::bots::{self, BotConfig};
use crate::config;
use crate::providers::{self, ApiAuth, ApiProtocol};
use crate::vault::Vault;
use anyhow::Result;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HarnessKind {
    Native,
    Hermes,
    Remote,
}

impl HarnessKind {
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "hermes" => Self::Hermes,
            "remote" | "webhook" | "inbox" => Self::Remote,
            _ => Self::Native,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Hermes => "hermes",
            Self::Remote => "remote",
        }
    }
}

pub trait BotHarness: Send + Sync {
    fn kind(&self) -> HarnessKind;
    fn prepare_env(&self, vault: &Vault, bot: &BotConfig, target_provider: &str) -> Vec<(String, String)>;
    fn health_hint(&self, vault: &Vault, bot: &BotConfig) -> String;
}

pub struct NativeHarness;

impl BotHarness for NativeHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Native
    }

    fn prepare_env(&self, vault: &Vault, _bot: &BotConfig, target_provider: &str) -> Vec<(String, String)> {
        crate::auth::profile_env(vault, target_provider)
    }

    fn health_hint(&self, _vault: &Vault, bot: &BotConfig) -> String {
        format!("AgentMux Native Rust harness (primary: {})", bot.primary_provider)
    }
}

pub struct HermesHarness;

impl HermesHarness {
    pub fn home_for(bot_id: &str) -> PathBuf {
        bots::bot_dir(bot_id).join("hermes")
    }

    pub fn config_path_for(bot_id: &str) -> PathBuf {
        Self::home_for(bot_id).join("config.yaml")
    }

    fn hermes_provider_name(provider_id: &str) -> &'static str {
        match providers::family_of(provider_id) {
            "nous" | "hermes" => "nous",
            "openrouter" => "openrouter",
            "chatgpt" => "openai",
            "claude" => "anthropic",
            "gemini" => "google",
            "deepseek" => "deepseek",
            "minimax" => "minimax",
            "zai" => "zai",
            "kimi" => "kimi",
            _ => "nous",
        }
    }

    /// Provision isolated `HERMES_HOME` for `bot`, syncing `config.yaml`, `memories/MEMORY.md`,
    /// `fallback_providers`, `auxiliary` slots, and `mcp_servers.agentmux`.
    pub fn sync_bot_home(vault: &Vault, bot: &BotConfig, override_provider: Option<&str>, override_model: Option<&str>) -> Result<PathBuf> {
        let home = Self::home_for(&bot.id);
        let mem_dir = home.join("memories");
        std::fs::create_dir_all(&mem_dir)?;

        let files = bots::ensure_bot_files(bot)?;
        let mut combined_mem = String::new();
        if !files.soul_md.trim().is_empty() {
            combined_mem.push_str(files.soul_md.trim());
            combined_mem.push_str("\n\n");
        }
        if !files.rules_md.trim().is_empty() {
            combined_mem.push_str(files.rules_md.trim());
            combined_mem.push_str("\n\n");
        }
        if !files.memory_md.trim().is_empty() {
            combined_mem.push_str("## Memory\n");
            combined_mem.push_str(files.memory_md.trim());
            combined_mem.push('\n');
        }
        crate::vault::atomic_write(&mem_dir.join("MEMORY.md"), &combined_mem)?;

        // Copy global hermes auth.json on first bootstrap if isolated auth.json does not exist yet
        let iso_auth = home.join("auth.json");
        if !iso_auth.exists() {
            let global_auth = providers::hermes::auth_path();
            if global_auth.is_file() {
                let _ = std::fs::copy(&global_auth, &iso_auth);
            }
        }

        let cfg_path = home.join("config.yaml");
        let existing_raw = std::fs::read_to_string(&cfg_path).unwrap_or_default();
        let mut doc: serde_yaml_ng::Mapping = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&existing_raw)
            .ok()
            .and_then(|v| v.as_mapping().cloned())
            .unwrap_or_default();

        let active_prov = override_provider.unwrap_or(&bot.primary_provider);
        let hermes_prov = Self::hermes_provider_name(active_prov);
        let active_model = override_model
            .map(String::from)
            .or_else(|| bot.primary_model.clone())
            .unwrap_or_else(|| "auto".to_string());

        let mut model_map = serde_yaml_ng::Mapping::new();
        model_map.insert(
            serde_yaml_ng::Value::String("provider".into()),
            serde_yaml_ng::Value::String(hermes_prov.into()),
        );
        model_map.insert(
            serde_yaml_ng::Value::String("default".into()),
            serde_yaml_ng::Value::String(active_model),
        );
        doc.insert(
            serde_yaml_ng::Value::String("model".into()),
            serde_yaml_ng::Value::Mapping(model_map),
        );

        let fb_seq: Vec<serde_yaml_ng::Value> = bot
            .fallbacks
            .iter()
            .map(|fb| {
                let mut m = serde_yaml_ng::Mapping::new();
                m.insert(
                    serde_yaml_ng::Value::String("provider".into()),
                    serde_yaml_ng::Value::String(Self::hermes_provider_name(&fb.provider_id).into()),
                );
                if let Some(mod_name) = fb.model.as_deref().filter(|s| !s.trim().is_empty()) {
                    m.insert(
                        serde_yaml_ng::Value::String("model".into()),
                        serde_yaml_ng::Value::String(mod_name.into()),
                    );
                }
                serde_yaml_ng::Value::Mapping(m)
            })
            .collect();
        doc.insert(
            serde_yaml_ng::Value::String("fallback_providers".into()),
            serde_yaml_ng::Value::Sequence(fb_seq),
        );

        if let Some(aux_prov) = bot.auxiliary_provider.as_deref().filter(|s| !s.trim().is_empty()) {
            let mut aux_slot = serde_yaml_ng::Mapping::new();
            aux_slot.insert(
                serde_yaml_ng::Value::String("provider".into()),
                serde_yaml_ng::Value::String(Self::hermes_provider_name(aux_prov).into()),
            );
            if let Some(aux_mod) = bot.auxiliary_model.as_deref().filter(|s| !s.trim().is_empty()) {
                aux_slot.insert(
                    serde_yaml_ng::Value::String("model".into()),
                    serde_yaml_ng::Value::String(aux_mod.into()),
                );
            }
            let mut aux_map = serde_yaml_ng::Mapping::new();
            aux_map.insert(
                serde_yaml_ng::Value::String("compression".into()),
                serde_yaml_ng::Value::Mapping(aux_slot.clone()),
            );
            aux_map.insert(
                serde_yaml_ng::Value::String("title_generation".into()),
                serde_yaml_ng::Value::Mapping(aux_slot),
            );
            doc.insert(
                serde_yaml_ng::Value::String("auxiliary".into()),
                serde_yaml_ng::Value::Mapping(aux_map),
            );
        }

        // Register AgentMux MCP under this Bot's exact ID so calls carry the Bot's identity
        let mut mcp_servers = doc
            .get(&serde_yaml_ng::Value::String("mcp_servers".into()))
            .and_then(|v| v.as_mapping().cloned())
            .unwrap_or_default();
        let mut am_entry = serde_yaml_ng::Mapping::new();
        am_entry.insert(
            serde_yaml_ng::Value::String("command".into()),
            serde_yaml_ng::Value::String(config::bin_link().to_string_lossy().to_string()),
        );
        am_entry.insert(
            serde_yaml_ng::Value::String("args".into()),
            serde_yaml_ng::Value::Sequence(vec![
                serde_yaml_ng::Value::String("mcp".into()),
                serde_yaml_ng::Value::String("--agent".into()),
                serde_yaml_ng::Value::String(bot.id.clone()),
            ]),
        );
        mcp_servers.insert(
            serde_yaml_ng::Value::String("agentmux".into()),
            serde_yaml_ng::Value::Mapping(am_entry),
        );
        doc.insert(
            serde_yaml_ng::Value::String("mcp_servers".into()),
            serde_yaml_ng::Value::Mapping(mcp_servers),
        );

        let _ = vault; // available for future key hydration
        let yaml_out = serde_yaml_ng::to_string(&serde_yaml_ng::Value::Mapping(doc))?;
        crate::vault::atomic_write(&cfg_path, &yaml_out)?;
        Ok(home)
    }
}

impl BotHarness for HermesHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Hermes
    }

    fn prepare_env(&self, vault: &Vault, bot: &BotConfig, target_provider: &str) -> Vec<(String, String)> {
        let mut env = crate::auth::profile_env(vault, target_provider);
        if let Ok(home) = Self::sync_bot_home(vault, bot, Some(target_provider), bot.primary_model.as_deref()) {
            env.push(("HERMES_HOME".to_string(), home.to_string_lossy().to_string()));
        }
        env
    }

    fn health_hint(&self, _vault: &Vault, bot: &BotConfig) -> String {
        format!(
            "Isolated Hermes harness ({})",
            Self::home_for(&bot.id).display()
        )
    }
}

pub struct RemoteHarness;

impl BotHarness for RemoteHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Remote
    }

    fn prepare_env(&self, _vault: &Vault, _bot: &BotConfig, _target_provider: &str) -> Vec<(String, String)> {
        vec![]
    }

    fn health_hint(&self, _vault: &Vault, bot: &BotConfig) -> String {
        format!("Remote webhook/inbox harness ({})", bot.primary_provider)
    }
}

pub fn for_bot(bot: &BotConfig) -> Box<dyn BotHarness> {
    match HarnessKind::from_str(&bot.harness) {
        HarnessKind::Hermes => Box::new(HermesHarness),
        HarnessKind::Remote => Box::new(RemoteHarness),
        HarnessKind::Native => Box::new(NativeHarness),
    }
}

/// Consolidate/compress a Bot's `MEMORY.md` to stay comfortably under `bot.memory_char_limit`.
/// Uses the Bot's configured `auxiliary` model when credentials are available; otherwise falls
/// back cleanly to deterministic deduplication & compaction so it always succeeds offline too.
pub async fn compress_bot_memory(vault: &Vault, bot: &BotConfig) -> Result<Value> {
    let files = bots::ensure_bot_files(bot)?;
    let limit = bot.memory_char_limit.max(200);
    let raw = files.memory_md.trim().to_string();
    if raw.is_empty() {
        return Ok(json!({
            "botId": bot.id,
            "compressed": false,
            "usedModel": Value::Null,
            "memoryMd": "",
            "chars": 0,
            "limit": limit,
        }));
    }

    let target_chars = (limit * 75 / 100).max(160);
    let mut used_model: Option<String> = None;
    let mut compacted: Option<String> = None;

    if let Some(aux_prov) = bot.auxiliary_provider.as_deref().filter(|s| !s.trim().is_empty()) {
        if let Some(provider) = providers::get(aux_prov) {
            if let Some(spec) = provider.api_spec(vault, aux_prov, bot.auxiliary_model.as_deref()) {
                let prompt = format!(
                    "Consolidate and deduplicate these bot memory bullets into concise Markdown `- ...` lines.\n\
                     Preserve critical facts, conventions, and rules. Hard limit: {target_chars} characters total.\n\
                     Return ONLY the consolidated Markdown bullets, no preamble.\n\n{raw}"
                );
                if let Ok(txt) = call_aux_text(&spec, &prompt).await {
                    let trimmed = txt.trim().to_string();
                    if !trimmed.is_empty() && trimmed.chars().count() <= limit {
                        used_model = Some(format!("{aux_prov}:{}", spec.model));
                        compacted = Some(trimmed);
                    }
                }
            }
        }
    }

    let final_md = compacted.unwrap_or_else(|| compact_bullets_locally(&raw, target_chars));
    let saved = bots::save_bot_files(vault, bot, None, None, Some(&final_md))?;
    Ok(json!({
        "botId": bot.id,
        "compressed": true,
        "usedModel": used_model,
        "memoryMd": saved.memory_md,
        "chars": saved.memory_chars,
        "limit": saved.memory_limit,
    }))
}

fn compact_bullets_locally(raw: &str, max_chars: usize) -> String {
    let mut seen = std::collections::HashSet::new();
    let mut lines = Vec::new();
    let mut total = 0usize;
    for l in raw.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let norm = l.to_lowercase();
        if !seen.insert(norm) {
            continue;
        }
        let next_len = total + l.chars().count() + usize::from(!lines.is_empty());
        if next_len > max_chars {
            break;
        }
        total = next_len;
        lines.push(l.to_string());
    }
    if lines.is_empty() {
        raw.chars().take(max_chars).collect()
    } else {
        lines.join("\n")
    }
}

async fn call_aux_text(spec: &providers::ApiSpec, prompt: &str) -> Result<String> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?;
    let apply_auth = |mut req: reqwest::RequestBuilder| -> reqwest::RequestBuilder {
        match &spec.auth {
            ApiAuth::Bearer(k) => req = req.bearer_auth(k),
            ApiAuth::Header { name, value } => req = req.header(name.as_str(), value.as_str()),
        }
        for (k, v) in &spec.extra_headers {
            req = req.header(k.as_str(), v.as_str());
        }
        req
    };
    match spec.protocol {
        ApiProtocol::OpenAiChat => {
            let url = format!("{}/chat/completions", spec.base_url.trim_end_matches('/'));
            let body = json!({
                "model": spec.model,
                "messages": [{"role": "user", "content": prompt}],
            });
            let resp = apply_auth(client.post(&url).json(&body)).send().await?;
            let data: Value = resp.json().await?;
            Ok(data["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string())
        }
        ApiProtocol::AnthropicMessages => {
            let url = format!("{}/messages", spec.base_url.trim_end_matches('/'));
            let body = json!({
                "model": spec.model,
                "max_tokens": 1024,
                "messages": [{"role": "user", "content": prompt}],
            });
            let resp = apply_auth(client.post(&url).json(&body)).send().await?;
            let data: Value = resp.json().await?;
            let text = data["content"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|b| b["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            Ok(text)
        }
    }
}
