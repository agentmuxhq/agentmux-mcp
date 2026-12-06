//! Bot Persona, Rules, and Capped Memory (`~/.agentmux/bots/<id>/{SOUL,RULES,MEMORY}.md`).
//!
//! Separates *Providers* (credentials, CLI binaries, OAuth/API keys, quotas) from *Bots* (named
//! team members with primary + fallback model chains, optional auxiliary model, SOUL.md,
//! structured Do/Don't RULES.md, mechanical role guardrails, and size-capped MEMORY.md synced
//! with `am_agent_memory`).

use crate::config;
use crate::vault::Vault;
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;

pub const DEFAULT_MEMORY_CHAR_LIMIT: usize = 2200;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BotModelSlot {
    pub provider_id: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConfig {
    pub id: String,
    pub name: String,
    pub avatar: Option<String>,
    pub color: Option<String>,
    pub role: String,
    pub harness: String,
    pub primary_provider: String,
    pub primary_model: Option<String>,
    pub primary_effort: Option<String>,
    pub fallbacks: Vec<BotModelSlot>,
    pub auxiliary_provider: Option<String>,
    pub auxiliary_model: Option<String>,
    pub can_edit: bool,
    pub allowed_paths: Vec<String>,
    pub denied_commands: Vec<String>,
    pub dos: Vec<String>,
    pub donts: Vec<String>,
    pub memory_char_limit: usize,
    pub is_default: bool,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotFiles {
    pub soul_md: String,
    pub rules_md: String,
    pub memory_md: String,
    pub memory_chars: usize,
    pub memory_limit: usize,
    pub dir: String,
}

pub fn safe_dir_slug(bot_id: &str) -> String {
    bot_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn bots_root() -> PathBuf {
    config::home().join("bots")
}

pub fn bot_dir(bot_id: &str) -> PathBuf {
    bots_root().join(safe_dir_slug(bot_id))
}

pub fn role_default_can_edit(role: &str) -> bool {
    !matches!(role, "reviewer" | "researcher" | "architect")
}

pub fn default_soul_for(bot: &BotConfig) -> String {
    match bot.role.as_str() {
        "reviewer" => format!(
            "# {name}\n\nYou are **{name}**, a strict, evidence-first code and security reviewer.\n\
             Inspect diffs, call out real bugs, edge cases, regressions, and security gaps with exact file paths and line numbers.\n",
            name = bot.name
        ),
        "researcher" => format!(
            "# {name}\n\nYou are **{name}**, a deep codebase and technical researcher.\n\
             Trace symbols to their definitions, gather complete context, and report findings concisely with citations.\n",
            name = bot.name
        ),
        "architect" => format!(
            "# {name}\n\nYou are **{name}**, a systems architect and planner.\n\
             Design clean interfaces, highlight open trade-offs explicitly, and break plans into verifiable tasks.\n",
            name = bot.name
        ),
        "coder" => format!(
            "# {name}\n\nYou are **{name}**, a pragmatic software engineer.\n\
             Implement clean, minimal changes, verify builds and tests, and leave edits unstaged for developer review.\n",
            name = bot.name
        ),
        _ => format!(
            "# {name}\n\nYou are **{name}**, a collaborative team specialist inside AgentMux.\n",
            name = bot.name
        ),
    }
}

pub fn render_rules_md(bot: &BotConfig) -> String {
    let mut out = String::from("# Rules & Guardrails\n\n");
    out.push_str(&format!(
        "- Role: `{}`\n- Edit permission: `{}`\n",
        bot.role,
        if bot.can_edit { "allowed (subject to room/worktree approval)" } else { "read-only (mechanically locked)" }
    ));
    if !bot.allowed_paths.is_empty() {
        out.push_str(&format!("- Allowed paths: `{}`\n", bot.allowed_paths.join("`, `")));
    }
    if !bot.denied_commands.is_empty() {
        out.push_str(&format!("- Denied commands: `{}`\n", bot.denied_commands.join("`, `")));
    }
    out.push_str("\n## Do\n");
    if bot.dos.is_empty() {
        out.push_str("- Verify facts against files or tool output before reporting.\n");
    } else {
        for d in &bot.dos {
            let t = d.trim();
            if !t.is_empty() {
                out.push_str(&format!("- {t}\n"));
            }
        }
    }
    out.push_str("\n## Don't\n");
    if bot.donts.is_empty() {
        if !bot.can_edit {
            out.push_str("- Do not modify files or run mutating shell commands.\n");
        }
        out.push_str("- Never run git commit or git push during an agent run.\n");
    } else {
        for d in &bot.donts {
            let t = d.trim();
            if !t.is_empty() {
                out.push_str(&format!("- {t}\n"));
            }
        }
    }
    out
}

pub fn ensure_bot_files(bot: &BotConfig) -> Result<BotFiles> {
    let dir = bot_dir(&bot.id);
    std::fs::create_dir_all(&dir)?;
    let soul_p = dir.join("SOUL.md");
    let rules_p = dir.join("RULES.md");
    let mem_p = dir.join("MEMORY.md");

    if !soul_p.exists() {
        crate::vault::atomic_write(&soul_p, &default_soul_for(bot))?;
    }
    if !rules_p.exists() {
        crate::vault::atomic_write(&rules_p, &render_rules_md(bot))?;
    }
    if !mem_p.exists() {
        crate::vault::atomic_write(&mem_p, "")?;
    }

    let soul_md = std::fs::read_to_string(&soul_p).unwrap_or_default();
    let rules_md = std::fs::read_to_string(&rules_p).unwrap_or_default();
    let memory_md = std::fs::read_to_string(&mem_p).unwrap_or_default();
    let memory_chars = memory_md.chars().count();

    Ok(BotFiles {
        soul_md,
        rules_md,
        memory_md,
        memory_chars,
        memory_limit: bot.memory_char_limit.max(200),
        dir: dir.to_string_lossy().to_string(),
    })
}

pub fn save_bot_files(
    v: &Vault,
    bot: &BotConfig,
    soul_md: Option<&str>,
    rules_md: Option<&str>,
    memory_md: Option<&str>,
) -> Result<BotFiles> {
    let cur = ensure_bot_files(bot)?;
    let dir = bot_dir(&bot.id);
    let limit = bot.memory_char_limit.max(200);

    if let Some(s) = soul_md {
        crate::vault::atomic_write(&dir.join("SOUL.md"), s)?;
    }
    if let Some(r) = rules_md {
        crate::vault::atomic_write(&dir.join("RULES.md"), r)?;
    }
    if let Some(m) = memory_md {
        let count = m.chars().count();
        if count > limit {
            bail!(
                "MEMORY.md exceeds the {limit}-character cap ({count}/{limit} chars). Consolidate or compress existing entries before saving."
            );
        }
        crate::vault::atomic_write(&dir.join("MEMORY.md"), m)?;
        sync_memory_md_to_sqlite(v, &bot.id, m);
    }
    let next_soul = soul_md.map(String::from).unwrap_or(cur.soul_md);
    let next_rules = rules_md.map(String::from).unwrap_or(cur.rules_md);
    let next_mem = memory_md.map(String::from).unwrap_or(cur.memory_md);
    let memory_chars = next_mem.chars().count();
    Ok(BotFiles {
        soul_md: next_soul,
        rules_md: next_rules,
        memory_md: next_mem,
        memory_chars,
        memory_limit: limit,
        dir: dir.to_string_lossy().to_string(),
    })
}

/// Mirror non-empty bullet entries from `MEMORY.md` into `am_agent_memory` (`scope='global'`).
pub fn sync_memory_md_to_sqlite(v: &Vault, bot_id: &str, memory_md: &str) {
    let lines: Vec<String> = memory_md
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.strip_prefix("- ").unwrap_or(l).trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    // Keep a single canonical `memory_md` mirror entry plus individual bullet keys for search
    let _ = v.upsert_agent_memory(
        bot_id,
        "global",
        None,
        None,
        "self_note",
        "memory_md_snapshot",
        if memory_md.trim().is_empty() { "(empty)" } else { memory_md.trim() },
    );
    for (idx, line) in lines.iter().take(40).enumerate() {
        let key = format!("mem_{}", idx + 1);
        let _ = v.upsert_agent_memory(bot_id, "global", None, None, "fact", &key, line);
    }
}

/// Mutate a bot's size-capped `MEMORY.md` (`read | append | replace | remove`).
pub fn mutate_bot_memory(
    v: &Vault,
    bot: &BotConfig,
    op: &str,
    content: Option<&str>,
    old_text: Option<&str>,
) -> Result<Value> {
    let files = ensure_bot_files(bot)?;
    let limit = bot.memory_char_limit.max(200);
    let cur = files.memory_md;

    let next = match op {
        "read" => {
            return Ok(json!({
                "botId": bot.id,
                "memoryMd": cur,
                "chars": files.memory_chars,
                "limit": limit,
                "dir": files.dir,
            }));
        }
        "append" => {
            let entry = content.map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("content is required for append"))?;
            let line = if entry.starts_with("- ") { entry.to_string() } else { format!("- {entry}") };
            if cur.trim().is_empty() {
                line
            } else {
                format!("{}\n{line}", cur.trim_end())
            }
        }
        "replace" => {
            let old = old_text.map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("old_text is required for replace"))?;
            let new = content.map(str::trim).ok_or_else(|| anyhow!("content is required for replace"))?;
            if !cur.contains(old) {
                bail!("old_text not found in MEMORY.md");
            }
            cur.replacen(old, new, 1)
        }
        "remove" => {
            let target = old_text.or(content).map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("old_text or content is required for remove"))?;
            if !cur.contains(target) {
                bail!("target text not found in MEMORY.md");
            }
            let kept: Vec<&str> = cur
                .lines()
                .filter(|l| !l.contains(target))
                .collect();
            kept.join("\n")
        }
        other => bail!("unknown mux_bot_memory op '{other}' (expected read, append, replace, remove, compress)"),
    };

    let saved = save_bot_files(v, bot, None, None, Some(&next))?;
    Ok(json!({
        "botId": bot.id,
        "op": op,
        "memoryMd": saved.memory_md,
        "chars": saved.memory_chars,
        "limit": saved.memory_limit,
    }))
}

/// True when the Bot carries user/custom persona, rules, guardrails, or non-empty memory.
pub fn has_custom_persona(bot: &BotConfig) -> bool {
    if !bot.is_default
        || !bot.can_edit
        || !bot.dos.is_empty()
        || !bot.donts.is_empty()
        || !bot.allowed_paths.is_empty()
        || !bot.denied_commands.is_empty()
    {
        return true;
    }
    let dir = bot_dir(&bot.id);
    if let Ok(mem) = std::fs::read_to_string(dir.join("MEMORY.md")) {
        if !mem.trim().is_empty() {
            return true;
        }
    }
    if let Ok(soul) = std::fs::read_to_string(dir.join("SOUL.md")) {
        if soul.trim() != default_soul_for(bot).trim() {
            return true;
        }
    }
    false
}

/// Deterministic prompt section injected into `brief.rs`, `resume.rs`, and `api_runner.rs`.
pub fn prompt_section(bot: &BotConfig) -> String {
    if !has_custom_persona(bot) {
        return String::new();
    }
    let Ok(files) = ensure_bot_files(bot) else {
        return String::new();
    };
    let mut parts = Vec::new();
    parts.push(format!(
        "## Bot Persona ({name} · id={id} · role={role} · harness={harness})",
        name = bot.name,
        id = bot.id,
        role = bot.role,
        harness = bot.harness
    ));
    let soul = files.soul_md.trim();
    if !soul.is_empty() {
        parts.push(clip_chars(soul, 900));
    }
    let rules = files.rules_md.trim();
    if !rules.is_empty() {
        parts.push(clip_chars(rules, 900));
    }
    let mem = files.memory_md.trim();
    if !mem.is_empty() {
        parts.push(format!("### Curated Bot Memory ({}/{} chars)\n{}", files.memory_chars, files.memory_limit, clip_chars(mem, files.memory_limit)));
    }
    parts.join("\n\n")
}

/// Enforce `allowed_paths` on a relative or workspace path. Empty list allows any workspace path.
pub fn check_allowed_path(bot: &BotConfig, ws: &str, target_path: &str) -> Result<()> {
    if bot.allowed_paths.is_empty() {
        return Ok(());
    }
    let ws_p = std::fs::canonicalize(ws).unwrap_or_else(|_| PathBuf::from(ws));
    let raw_p = std::path::Path::new(target_path);
    let abs = if raw_p.is_absolute() {
        std::fs::canonicalize(raw_p).unwrap_or_else(|_| raw_p.to_path_buf())
    } else {
        std::fs::canonicalize(ws_p.join(raw_p)).unwrap_or_else(|_| ws_p.join(raw_p))
    };
    let rel = abs
        .strip_prefix(&ws_p)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| target_path.trim_start_matches("./").to_string());
    let norm_rel = rel.trim_start_matches("./").replace('\\', "/");

    let ok = bot.allowed_paths.iter().any(|pat| {
        let p = pat.trim().trim_start_matches("./").trim_end_matches("/**").trim_end_matches('*').trim_end_matches('/');
        if p.is_empty() {
            return true;
        }
        norm_rel == p || norm_rel.starts_with(&format!("{p}/")) || norm_rel.starts_with(p)
    });
    if !ok {
        bail!(
            "bot '{}' is restricted to allowedPaths {:?}; cannot modify '{}'",
            bot.id,
            bot.allowed_paths,
            norm_rel
        );
    }
    Ok(())
}

/// Enforce `denied_commands` against a shell command line.
pub fn check_denied_command(bot: &BotConfig, command: &str) -> Result<()> {
    if bot.denied_commands.is_empty() {
        return Ok(());
    }
    let low = command.to_lowercase();
    for pat in &bot.denied_commands {
        let p = pat.trim().to_lowercase();
        if !p.is_empty() && low.contains(&p) {
            bail!(
                "bot '{}' guardrail blocked denied command pattern '{}'",
                bot.id,
                pat
            );
        }
    }
    Ok(())
}

fn clip_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let taken: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{taken}…")
}
