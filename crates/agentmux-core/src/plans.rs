//! Cursor-compatible Plan Mode `.plan.md` serialization, parsing, and reply auto-extraction.
//!
//! Each plan in a thread is persisted both in SQLite (`am_plan`) and as a readable markdown file
//! at `~/.agentmux/plans/<session_id>/<slug>.plan.md` with YAML frontmatter:
//! `id`, `name`, `overview`, `agent`, `model`, `reasoning_effort`, `params`, `goals`, `todos`,
//! `status`, `created_at`, `updated_at`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanTodo {
    pub id: String,
    pub content: String,
    #[serde(default = "default_todo_status")]
    pub status: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanQuestionOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub recommended: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanQuestion {
    pub id: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default)]
    pub options: Vec<PlanQuestionOption>,
    #[serde(default = "default_true")]
    pub allow_custom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_text: Option<String>,
    #[serde(default = "default_question_status")]
    pub status: String,
}

fn default_true() -> bool {
    true
}

fn default_question_status() -> String {
    "pending".to_string()
}

fn default_todo_status() -> String {
    "pending".to_string()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PlanFrontmatter {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub overview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub goals: Vec<String>,
    #[serde(default)]
    pub todos: Vec<PlanTodo>,
    #[serde(default)]
    pub questions: Vec<PlanQuestion>,
    #[serde(default = "default_plan_status")]
    pub status: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

fn default_plan_status() -> String {
    "draft".to_string()
}

#[derive(Clone, Debug)]
pub struct ExtractedPlan {
    pub title: String,
    pub overview: String,
    pub body_md: String,
    pub goals: Vec<String>,
    pub todos: Vec<PlanTodo>,
    pub questions: Vec<PlanQuestion>,
}

pub fn plans_dir(session_id: &str) -> PathBuf {
    crate::config::home().join("plans").join(session_id)
}

pub fn slugify_title(title: &str) -> String {
    let mut s = String::new();
    let mut last_dash = false;
    for ch in title.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            s.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !s.is_empty() {
            s.push('-');
            last_dash = true;
        }
        if s.len() >= 48 {
            break;
        }
    }
    let trimmed = s.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "plan".to_string()
    } else {
        trimmed
    }
}

pub fn render_plan_md(plan: &Value) -> String {
    let goals: Vec<String> = plan["goals"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let todos: Vec<PlanTodo> = serde_json::from_value(plan["todos"].clone()).unwrap_or_default();
    let questions: Vec<PlanQuestion> = serde_json::from_value(plan["questions"].clone()).unwrap_or_default();
    let fm = PlanFrontmatter {
        id: plan["id"].as_str().unwrap_or("").to_string(),
        name: plan["title"].as_str().unwrap_or("Untitled Plan").to_string(),
        overview: plan["overview"].as_str().unwrap_or("").to_string(),
        agent: plan["agent"].as_str().filter(|s| !s.is_empty()).map(String::from),
        model: plan["model"].as_str().filter(|s| !s.is_empty()).map(String::from),
        reasoning_effort: plan["reasoningEffort"].as_str().filter(|s| !s.is_empty()).map(String::from),
        params: if plan["params"].is_object() { plan["params"].clone() } else { json!({}) },
        goals: goals.clone(),
        todos: todos.clone(),
        questions,
        status: plan["status"].as_str().unwrap_or("draft").to_string(),
        created_at: plan["createdAt"].as_str().unwrap_or("").to_string(),
        updated_at: plan["updatedAt"].as_str().unwrap_or("").to_string(),
    };
    let yaml = serde_yaml_ng::to_string(&fm).unwrap_or_default();
    let body = plan["bodyMd"].as_str().unwrap_or("").trim();
    let mut out = format!("---\n{yaml}---\n\n");
    if body.is_empty() {
        out.push_str(&format!("# {}\n", fm.name));
    } else {
        out.push_str(body);
        out.push('\n');
    }
    if !goals.is_empty() && !body.contains("## Goals") {
        out.push_str("\n## Goals\n");
        for g in &goals {
            out.push_str(&format!("- {g}\n"));
        }
    }
    if !todos.is_empty() && !body.contains("## Todos") {
        out.push_str("\n## Todos\n");
        for t in &todos {
            let mark = if t.status == "completed" { "x" } else { " " };
            out.push_str(&format!("- [{mark}] {} (`{}` · {})\n", t.content, t.id, t.status));
        }
    }
    out
}

pub fn write_plan_file(path: &Path, plan: &Value) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::vault::atomic_write(path, &render_plan_md(plan))
}

pub fn parse_plan_md(raw: &str) -> Option<(PlanFrontmatter, String)> {
    let trimmed = raw.trim_start();
    let rest = trimmed.strip_prefix("---\n").or_else(|| trimmed.strip_prefix("---\r\n"))?;
    let (yaml_part, body_part) = rest
        .split_once("\n---\n")
        .or_else(|| rest.split_once("\r\n---\r\n"))?;
    let fm: PlanFrontmatter = serde_yaml_ng::from_str(yaml_part).ok()?;
    Some((fm, body_part.trim().to_string()))
}

fn extract_fenced_plan_block(text: &str) -> Option<String> {
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let t = line.trim();
        if t.starts_with("```plan-md") || t.starts_with("```plan") {
            let mut buf = Vec::new();
            for inner in lines.by_ref() {
                if inner.trim() == "```" {
                    return Some(buf.join("\n"));
                }
                buf.push(inner);
            }
        }
    }
    None
}

fn extract_goals_from_body(body: &str) -> Vec<String> {
    let mut goals = Vec::new();
    let mut in_goals = false;
    for line in body.lines() {
        let l = line.trim();
        let low = l.to_lowercase();
        if low.starts_with("## goal") || low.starts_with("### goal") {
            in_goals = true;
            continue;
        }
        if l.starts_with("## ") || l.starts_with("### ") || l.starts_with("# ") {
            in_goals = false;
            continue;
        }
        if in_goals {
            if let Some(g) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
                let clean = g.trim();
                if !clean.is_empty() {
                    goals.push(clean.to_string());
                }
            }
        }
    }
    goals
}

fn normalize_question(mut q: PlanQuestion, idx: usize) -> PlanQuestion {
    if q.id.trim().is_empty() {
        q.id = format!("q{}", idx + 1);
    }
    if q.status.trim().is_empty() {
        q.status = if q.answer.is_some() { "answered".into() } else { "pending".into() };
    }
    if q.options.is_empty() {
        q.options = vec![
            PlanQuestionOption {
                id: "opt-1".into(),
                label: "Proceed with recommended default (Recommended)".into(),
                description: q.context.clone(),
                recommended: true,
            },
            PlanQuestionOption {
                id: "opt-2".into(),
                label: "Defer / exclude from scope".into(),
                description: Some("Leave untouched for now.".into()),
                recommended: false,
            },
            PlanQuestionOption {
                id: "opt-3".into(),
                label: "Apply conservatively without external side effects".into(),
                description: Some("Stage locally for review first.".into()),
                recommended: false,
            },
        ];
    } else if !q.options.iter().any(|o| o.recommended) {
        q.options[0].recommended = true;
        if !q.options[0].label.to_lowercase().contains("recommended") {
            q.options[0].label = format!("{} (Recommended)", q.options[0].label);
        }
    }
    q
}

pub fn normalize_questions(qs: Vec<PlanQuestion>) -> Vec<PlanQuestion> {
    qs.into_iter().enumerate().map(|(i, q)| normalize_question(q, i)).collect()
}

/// Auto-extract a structured plan when an agent replies in Plan Mode without calling `mux_create_plan`.
pub fn extract_plan_from_reply(text: &str, fallback_title: Option<&str>) -> Option<ExtractedPlan> {
    if let Some(fenced) = extract_fenced_plan_block(text) {
        if let Some((fm, body)) = parse_plan_md(&fenced) {
            let goals = if fm.goals.is_empty() { extract_goals_from_body(&body) } else { fm.goals };
            return Some(ExtractedPlan {
                title: if fm.name.trim().is_empty() {
                    fallback_title.unwrap_or("Execution Plan").to_string()
                } else {
                    fm.name
                },
                overview: fm.overview,
                body_md: body,
                goals,
                todos: fm.todos,
                questions: normalize_questions(fm.questions),
            });
        }
    }
    if let Some((fm, body)) = parse_plan_md(text) {
        let goals = if fm.goals.is_empty() { extract_goals_from_body(&body) } else { fm.goals };
        return Some(ExtractedPlan {
            title: if fm.name.trim().is_empty() {
                fallback_title.unwrap_or("Execution Plan").to_string()
            } else {
                fm.name
            },
            overview: fm.overview,
            body_md: body,
            goals,
            todos: fm.todos,
            questions: normalize_questions(fm.questions),
        });
    }

    // Heuristic fallback for markdown replies with explicit Plan heading + numbered steps/checkboxes
    let trimmed = text.trim();
    if trimmed.len() < 80 {
        return None;
    }
    let mut title = None;
    let mut goals = Vec::new();
    let mut todos = Vec::new();
    let mut section = "";
    for line in trimmed.lines() {
        let l = line.trim();
        if title.is_none() {
            if let Some(h) = l.strip_prefix("# ").or_else(|| l.strip_prefix("## ")) {
                let clean = h.trim();
                if !clean.is_empty() {
                    title = Some(clean.to_string());
                    continue;
                }
            }
        }
        let low = l.to_lowercase();
        if low.starts_with("## goal") || low.starts_with("### goal") {
            section = "goals";
            continue;
        }
        if low.starts_with("## todo") || low.starts_with("### todo") || low.starts_with("## checklist") {
            section = "todos";
            continue;
        }
        if l.starts_with("## ") || l.starts_with("### ") {
            section = "";
            continue;
        }
        if let Some(item) = l.strip_prefix("- [ ] ").or_else(|| l.strip_prefix("* [ ] ")) {
            let idx = todos.len() + 1;
            todos.push(PlanTodo {
                id: format!("todo-{idx}"),
                content: item.trim().to_string(),
                status: "pending".into(),
            });
            continue;
        }
        if let Some(item) = l.strip_prefix("- [x] ").or_else(|| l.strip_prefix("- [X] ")) {
            let idx = todos.len() + 1;
            todos.push(PlanTodo {
                id: format!("todo-{idx}"),
                content: item.trim().to_string(),
                status: "completed".into(),
            });
            continue;
        }
        if section == "goals" {
            if let Some(g) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
                if !g.trim().is_empty() {
                    goals.push(g.trim().to_string());
                }
            }
        } else if section == "todos" {
            if let Some(t) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
                if !t.trim().is_empty() {
                    let idx = todos.len() + 1;
                    todos.push(PlanTodo {
                        id: format!("todo-{idx}"),
                        content: t.trim().to_string(),
                        status: "pending".into(),
                    });
                }
            }
        }
    }

    let looks_like_plan = trimmed.to_lowercase().contains("plan")
        || !todos.is_empty()
        || !goals.is_empty();
    if !looks_like_plan {
        return None;
    }

    if todos.is_empty() {
        // Extract numbered top-level sections like `1. Apply edits` as starter todos
        for line in trimmed.lines() {
            let l = line.trim();
            if let Some((num, rest)) = l.split_once(". ") {
                if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) && rest.len() >= 4 && !rest.starts_with('`') {
                    let idx = todos.len() + 1;
                    todos.push(PlanTodo {
                        id: format!("step-{idx}"),
                        content: crate::memory::clip(rest.trim(), 160),
                        status: "pending".into(),
                    });
                    if todos.len() >= 8 {
                        break;
                    }
                }
            }
        }
    }

    let resolved_title = title
        .or_else(|| fallback_title.map(String::from))
        .unwrap_or_else(|| "Execution Plan".to_string());
    let overview = trimmed
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('-') && !l.starts_with("```"))
        .map(|l| crate::memory::clip(l, 220))
        .unwrap_or_default();

    Some(ExtractedPlan {
        title: resolved_title,
        overview,
        body_md: trimmed.to_string(),
        goals,
        todos,
        questions: Vec::new(),
    })
}
