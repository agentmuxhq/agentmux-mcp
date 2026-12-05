//! Which thread a question on a topic belongs to, when its wording doesn't name a thread exactly.
//!
//!  1. the thread whose name or topic matches (`Vault::session_for_topic`);
//!  2. candidates scored by name, summary and (with an embed engine) meaning;
//!  3. the decide engine (`builtin`, `llm` or `jeff`) picks one or "new", with a confidence;
//!  4. unsure → the caller gets the candidates and asks the user in their chat.
//!
//! Every decision is logged (`route_log`), and when the user answers an "unsure", the log records
//! whether the router's best guess was right. That agreement rate says whether a stronger decision
//! model (Jeff) is worth turning on.

use crate::{engines, memory, vault::Vault};
use anyhow::Result;
use rusqlite::params;
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub enum Route {
    /// Continue this thread.
    Use { session: String, method: &'static str, confidence: f64 },
    /// No thread in this room to confuse it with: a new one named after the topic.
    New,
    /// Unsure: let the user pick from these (`session`, `thread`, `currentState`, `match`), or a new
    /// thread. `log_id` is the `route_log` row to resolve with the answer; `suggest_new` when the
    /// engine or the scores lean towards a new topic. Weak similarity alone never starts a thread.
    Ask { options: Vec<Value>, log_id: i64, suggest_new: bool },
}

/// Auto-route at or above this; ask below it (suggesting a new thread under `ASK_FLOOR`).
const SURE: f64 = 0.7;
const ASK_FLOOR: f64 = 0.35;

fn topic_words(t: &str) -> Vec<String> {
    crate::vault::topic_key(t).split(' ').filter(|w| w.chars().count() >= 2).map(String::from).collect()
}

struct Candidate {
    session: String,
    title: String,
    state: String,
    score: f64,
}

async fn candidates(vault: &Vault, room: &str, topic: &str) -> Result<Vec<Candidate>> {
    let ws = topic_words(topic);
    let rows: Vec<(String, String, Option<String>, Option<String>, Option<Vec<u8>>)> = {
        let c = vault.conn();
        let mut st = c.prepare(
            "SELECT s.id, s.title, s.topic, m.content, m.vec FROM sessions s LEFT JOIN summaries m ON m.session_id = s.id
             WHERE s.room_id = ?1 AND EXISTS (SELECT 1 FROM messages x WHERE x.session_id = s.id AND x.kind != 'system')",
        )?;
        st.query_map(params![room], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<std::result::Result<_, _>>()?
    };
    let qv = engines::embed(vault, &[topic.to_string()]).await.ok().flatten().map(|(_, v)| v[0].clone());
    let mut out = vec![];
    for (session, title, tkey, summary, vec) in rows {
        let name = format!("{} {}", crate::vault::topic_key(&title), tkey.unwrap_or_default());
        let sum = summary.clone().unwrap_or_default().to_lowercase();
        let n = ws.len().max(1) as f64;
        let in_name = ws.iter().filter(|w| name.split(' ').any(|x| x == w.as_str())).count() as f64 / n;
        let in_sum = ws.iter().filter(|w| sum.contains(w.as_str())).count() as f64 / n;
        let mut score = in_name * 0.75 + in_sum * 0.35;
        if let (Some(q), Some(b)) = (&qv, vec) {
            let sim = engines::cosine(q, &memory::from_blob(&b)) as f64;
            score = score.max(((sim - 0.3) / 0.5).clamp(0.0, 1.0));
        }
        let state = summary.as_deref().map(|s| current_state(s)).unwrap_or_default();
        out.push(Candidate { session, title, state, score: score.min(1.0) });
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    Ok(out)
}

fn current_state(summary: &str) -> String {
    let mut it = summary.lines().skip_while(|l| !l.contains("Current state")).skip(1);
    it.find(|l| !l.trim().is_empty() && !l.starts_with('#')).map(|l| memory::clip(l.trim_start_matches(['-', '*', ' ']), 160)).unwrap_or_default()
}

fn option(c: &Candidate) -> Value {
    json!({"session": c.session, "thread": c.title, "currentState": c.state, "match": (c.score * 100.0).round() / 100.0})
}

/// Check if 3+ consistent prior routing decisions (`am_decision` or resolved `route_log`) for
/// `(room, topic)` point to the exact same existing session with 0 contradictions.
fn learned_rule(vault: &Vault, room: &str, topic: &str) -> Result<Option<String>> {
    let tkey = crate::vault::topic_key(topic);
    if tkey.is_empty() {
        return Ok(None);
    }
    let mut targets: Vec<String> = vec![];
    {
        let c = vault.conn();
        // 1. Check `am_decision` rows in this room where a choice/routing decision was recorded.
        let mut st = c.prepare(
            "SELECT d.outcome, d.session_id, d.evidence, p.request
             FROM am_decision d
             LEFT JOIN am_pending p ON p.id = COALESCE(d.pending_id, json_extract(d.evidence, '$.choice'))
             WHERE d.room_id = ?1 AND d.outcome IN ('continue', 'start_new') AND d.reason IN ('choice', 'choice-new')",
        )?;
        let rows: Vec<(String, Option<String>, Option<String>, Option<String>)> = st
            .query_map(params![room], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<std::result::Result<_, _>>()?;
        for (outcome, sess, ev_str, req_str) in rows {
            let ev_topic = ev_str
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .and_then(|v| v["topic"].as_str().map(String::from))
                .or_else(|| {
                    req_str
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .and_then(|v| v["topic"].as_str().map(String::from))
                });
            let Some(rt) = ev_topic else { continue };
            let rkey = crate::vault::topic_key(&rt);
            if !crate::vault::topics_match(&rkey, &tkey) {
                continue;
            }
            let target = match outcome.as_str() {
                "continue" => sess.unwrap_or_default(),
                _ => "new".to_string(),
            };
            if !target.is_empty() {
                targets.push(target);
            }
        }

        // 2. Also include resolved `route_log` entries that do not have an `am_decision` row linked.
        let mut st2 = c.prepare(
            "SELECT r.topic, r.resolved FROM route_log r
             WHERE r.room_id = ?1 AND r.resolved IS NOT NULL
               AND NOT EXISTS (
                 SELECT 1 FROM am_pending p
                 JOIN am_decision d ON d.pending_id = p.id OR json_extract(d.evidence, '$.choice') = p.id
                 WHERE p.route_log_id = r.id AND d.outcome IN ('continue', 'start_new')
               )",
        )?;
        let rl_rows: Vec<(String, String)> = st2
            .query_map(params![room], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        for (rt, resolved) in rl_rows {
            let rkey = crate::vault::topic_key(&rt);
            if crate::vault::topics_match(&rkey, &tkey) && !resolved.is_empty() {
                targets.push(resolved);
            }
        }
    }
    let min_count = vault
        .setting("router.learned_rule_min_count")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<usize>().ok())
        .map(|n| n.clamp(2, 10))
        .unwrap_or(3);
    if targets.len() < min_count {
        return Ok(None);
    }
    let first = &targets[0];
    if first == "new" || !targets.iter().all(|t| t == first) {
        return Ok(None);
    }
    // Only auto-route if the target session still exists in this room.
    if vault.session_room(first)?.as_deref() == Some(room) {
        Ok(Some(first.clone()))
    } else {
        Ok(None)
    }
}

/// Where a question on `topic` goes in `room`: a thread, a new one (only when the room has no
/// thread to confuse it with), or a question for the user. Every caller can be asked: cloud bots
/// put the choice to their user too, so there is no silent best guess.
pub async fn route(vault: &Vault, agent: &str, room: &str, topic: &str, question: &str) -> Result<Route> {
    route_with_context(vault, agent, room, topic, question, "", None).await
}

/// Like [`route`], passing the caller's folder (`asker_cwd`) and optional bound thread (`bound_session`)
/// so the local neural router (`decide.kind == "route"`) can match repo hints and thread cards.
pub async fn route_with_context(
    vault: &Vault,
    agent: &str,
    room: &str,
    topic: &str,
    question: &str,
    asker_cwd: &str,
    bound_session: Option<&str>,
) -> Result<Route> {
    if let Some(s) = vault.session_for_topic(room, topic)? {
        log(vault, agent, room, topic, "topic", Some(&s), Some(&s), 1.0, "rules", &[])?;
        return Ok(Route::Use { session: s, method: "topic", confidence: 1.0 });
    }
    if let Some(s) = learned_rule(vault, room, topic)? {
        log(vault, agent, room, topic, "learned_rule", Some(&s), Some(&s), 0.95, "learned_rule", &[])?;
        return Ok(Route::Use { session: s, method: "learned_rule", confidence: 0.95 });
    }

    let decide_engine = engines::Engine::load(vault, "decide");
    if decide_engine.kind == "route" {
        match route_local_neural(vault, agent, room, topic, question, asker_cwd, bound_session).await {
            Ok(Some(res)) => return Ok(res),
            Ok(None) => {}
            Err(e) => tracing::warn!("local route engine failed, falling back to built-in rules: {e}"),
        }
    }

    let cands = candidates(vault, room, topic).await?;
    let top = cands.first();
    let top_score = top.map(|c| c.score).unwrap_or(0.0);
    // With a decision engine on, it judges meaning itself, so it sees the threads even when no
    // words overlap; without one, a weak best match means a new topic.
    let engine_on = engines::Engine::load(vault, "decide").enabled();
    if cands.is_empty() {
        log(vault, agent, room, topic, "new", None, None, 0.0, "rules", &[])?;
        return Ok(Route::New);
    }
    let shortlist: Vec<&Candidate> = cands.iter().take(4).collect();
    let options: Vec<Value> = shortlist.iter().map(|c| option(c)).collect();
    if top_score < ASK_FLOOR && !engine_on {
        return unsure(vault, agent, room, topic, &cands, options, top_score, "rules", true);
    }

    // A decision engine, when one is configured.
    let mut choices: Vec<(String, String)> = shortlist
        .iter()
        .enumerate()
        .map(|(i, c)| (format!("t{}", i + 1), if c.state.is_empty() { c.title.clone() } else { format!("{}: {}", c.title, c.state) }))
        .collect();
    choices.push(("new".into(), "A new topic, different from all of these threads".into()));
    let state = format!("Topic: {topic}\nQuestion: {}", memory::clip(question, 1500));
    match engines::choose(vault, "decide", &state, "Which existing thread does this belong to, or is it a new topic?", &choices).await {
        Ok(Some(d)) => {
            let picked = d.key.strip_prefix('t').and_then(|n| n.parse::<usize>().ok()).and_then(|n| shortlist.get(n - 1));
            if d.confidence >= SURE || d.probability >= 0.85 {
                return Ok(match picked {
                    Some(c) => {
                        log(vault, agent, room, topic, "decided", Some(&c.session), top.map(|c| c.session.as_str()), d.confidence, &d.engine, &options)?;
                        Route::Use { session: c.session.clone(), method: "decided", confidence: d.confidence }
                    }
                    // A confident "new topic" still asks (suggesting new): starting a thread
                    // needs the user's yes.
                    None => return unsure(vault, agent, room, topic, &cands, options, d.confidence, &d.engine, true),
                });
            }
            return unsure(vault, agent, room, topic, &cands, options, d.confidence, &d.engine, picked.is_none());
        }
        Ok(None) => {}
        Err(e) => tracing::warn!("decide engine failed, using the built-in rules: {e}"),
    }
    // Built in: sure when the best match is strong and clearly ahead of the next.
    let second = cands.get(1).map(|c| c.score).unwrap_or(0.0);
    if top_score >= SURE && top_score - second >= 0.2 {
        let s = &cands[0].session;
        log(vault, agent, room, topic, "semantic", Some(s), Some(s), top_score, "rules", &options)?;
        return Ok(Route::Use { session: s.clone(), method: "semantic", confidence: top_score });
    }
    let lean_new = top_score < ASK_FLOOR;
    unsure(vault, agent, room, topic, &cands, options, top_score, "rules", lean_new)
}

#[allow(clippy::too_many_arguments)]
fn unsure(vault: &Vault, agent: &str, room: &str, topic: &str, cands: &[Candidate], options: Vec<Value>, conf: f64, engine: &str, suggest_new: bool) -> Result<Route> {
    let top = cands.first().map(|c| c.session.as_str());
    let log_id = log(vault, agent, room, topic, "asked", None, top, conf, engine, &options)?;
    Ok(Route::Ask { options, log_id, suggest_new })
}

#[allow(clippy::too_many_arguments)]
fn log(vault: &Vault, agent: &str, room: &str, topic: &str, method: &str, chosen: Option<&str>, top: Option<&str>, conf: f64, engine: &str, options: &[Value]) -> Result<i64> {
    let c = vault.conn();
    c.execute(
        "INSERT INTO route_log(at, agent, room_id, topic, method, chosen, top, confidence, engine, options) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![crate::vault::now(), agent, room, topic, method, chosen, top, conf, engine, serde_json::to_string(options)?],
    )?;
    Ok(c.last_insert_rowid())
}

async fn route_local_neural(
    vault: &Vault,
    agent: &str,
    room: &str,
    topic: &str,
    question: &str,
    asker_cwd: &str,
    bound_session: Option<&str>,
) -> Result<Option<Route>> {
    let session_ids: Vec<String> = {
        let c = vault.conn();
        let mut st = c.prepare(
            "SELECT s.id FROM sessions s
             WHERE s.room_id = ?1 AND EXISTS (SELECT 1 FROM messages x WHERE x.session_id = s.id AND x.kind != 'system')
             ORDER BY s.started_at DESC",
        )?;
        st.query_map(params![room], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<_, _>>()?
    };
    if session_ids.is_empty() {
        log(vault, agent, room, topic, "new", None, None, 0.0, "route_model", &[])?;
        return Ok(Some(Route::New));
    }

    let model = crate::route_model::load(vault);
    let top_k = vault
        .setting("engine.route.top_k")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<usize>().ok())
        .map(|k| k.clamp(2, 25))
        .unwrap_or(model.top_k.max(2));

    let cards = crate::local_router::ensure_thread_cards(vault, &session_ids).await?;
    if cards.is_empty() {
        return Ok(None);
    }

    let query_text = if topic.trim().is_empty() {
        memory::clip(question, 1500)
    } else {
        format!("{topic}\n{}", memory::clip(question, 1500))
    };
    let qvecs = crate::local_router::embed_texts(vault, &[query_text.clone()], true).await?;
    let qv = &qvecs[0];

    let mut scored: Vec<(usize, f64)> = cards
        .iter()
        .enumerate()
        .map(|(i, (_, vec))| (i, engines::cosine(qv, vec) as f64))
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut chosen_idx: Vec<usize> = scored.iter().take(top_k).map(|(i, _)| *i).collect();
    if let Some(bs) = bound_session {
        if let Some(bi) = cards.iter().position(|(c, _)| c.session_id == bs) {
            if !chosen_idx.contains(&bi) {
                if chosen_idx.len() >= top_k && !chosen_idx.is_empty() {
                    chosen_idx.pop();
                }
                chosen_idx.push(bi);
            }
        }
    }

    let docs: Vec<String> = chosen_idx
        .iter()
        .map(|&i| cards[i].0.card_text.clone())
        .collect();
    let rr_scores = crate::local_router::rerank_docs(vault, &query_text, &docs).await?;

    let asker_repo = crate::route_model::extract_mentioned_repo(&query_text, asker_cwd);
    let scands: Vec<crate::route_model::ScoreCandidate> = chosen_idx
        .iter()
        .enumerate()
        .map(|(pos, &ci)| {
            let (ref card, _) = cards[ci];
            let sim = scored.iter().find(|(idx, _)| *idx == ci).map(|(_, s)| *s).unwrap_or(0.0);
            let repo_slug = crate::route_model::thread_repo_slug(card);
            crate::route_model::ScoreCandidate {
                card: card.clone(),
                repo_slug,
                emb_sim: sim,
                rr_prob: rr_scores.get(pos).copied().unwrap_or(0.0),
                is_bound: bound_session == Some(card.session_id.as_str()),
            }
        })
        .collect();

    let res = crate::route_model::score_candidates(&model, &scands, &asker_repo, &query_text);
    let eff_tau = crate::route_model::effective_tau(vault, &model);
    let top_pos = res.ranked_indices[0];
    let top_session = scands[top_pos].card.session_id.clone();

    let options: Vec<Value> = res
        .ranked_indices
        .iter()
        .take(3)
        .map(|&pos| {
            let sc = &scands[pos];
            let state = if sc.card.state.is_empty() {
                String::new()
            } else {
                current_state(&sc.card.state)
            };
            json!({
                "session": sc.card.session_id,
                "thread": sc.card.title,
                "currentState": state,
                "match": (sc.rr_prob * 100.0).round() / 100.0,
            })
        })
        .collect();

    let feats_str = crate::route_model::features_to_json(&res).to_string();
    if res.p1 >= eff_tau && !res.deictic_blocked {
        let log_id = log(
            vault,
            agent,
            room,
            topic,
            "route_model",
            Some(&top_session),
            Some(&top_session),
            res.p1,
            "route_model",
            &options,
        )?;
        let _ = vault.set_route_log_features(log_id, &feats_str);
        return Ok(Some(Route::Use {
            session: top_session,
            method: "route_model",
            confidence: res.p1,
        }));
    }

    let log_id = log(
        vault,
        agent,
        room,
        topic,
        "asked",
        None,
        Some(&top_session),
        res.p1,
        "route_model",
        &options,
    )?;
    let _ = vault.set_route_log_features(log_id, &feats_str);
    Ok(Some(Route::Ask {
        options,
        log_id,
        suggest_new: res.p1 < 0.35,
    }))
}

/// The user answered an "asked" route (row `id`): record what they picked (a session id, or "new").
/// Only an unresolved row is updated, so a second answer to the same question is ignored.
pub fn resolve_id(vault: &Vault, id: i64, picked: &str) -> Result<bool> {
    Ok(vault.conn().execute("UPDATE route_log SET resolved = ?2 WHERE id = ?1 AND method = 'asked' AND resolved IS NULL", params![id, picked])? == 1)
}

/// How routing is doing, and whether a stronger decision model would help.
pub fn stats(vault: &Vault) -> Result<Value> {
    let c = vault.conn();
    let mut by_method = serde_json::Map::new();
    let mut st = c.prepare("SELECT method, COUNT(*) FROM route_log GROUP BY method")?;
    for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
        let (m, n) = row?;
        by_method.insert(m, json!(n));
    }
    let total: i64 = c.query_row("SELECT COUNT(*) FROM route_log", [], |r| r.get(0))?;
    let asked: i64 = c.query_row("SELECT COUNT(*) FROM route_log WHERE method = 'asked'", [], |r| r.get(0))?;
    let resolved: i64 = c.query_row("SELECT COUNT(*) FROM route_log WHERE method = 'asked' AND resolved IS NOT NULL", [], |r| r.get(0))?;
    let agreed: i64 = c.query_row("SELECT COUNT(*) FROM route_log WHERE method = 'asked' AND resolved IS NOT NULL AND resolved = top", [], |r| r.get(0))?;
    let decided: i64 = c.query_row("SELECT COUNT(*) FROM route_log WHERE engine IN ('jeff', 'llm', 'route_model')", [], |r| r.get(0))?;
    let agreement = if resolved > 0 { Some(agreed as f64 / resolved as f64) } else { None };
    let advice = match (agreement, resolved) {
        (_, n) if n < 10 => "Not enough answered questions yet to judge (need about 10).".to_string(),
        (Some(a), _) if a >= 0.8 => format!("The router's best guess matched your answer {:.0}% of the time: it could decide these itself. A decision engine (Jeff or the local LLM) would let it, with fewer questions to you.", a * 100.0),
        (Some(a), _) => format!("The router's best guess matched your answer only {:.0}% of the time: keep asking, or try Jeff and compare.", a * 100.0),
        _ => String::new(),
    };
    Ok(json!({"total": total, "byMethod": by_method, "asked": asked, "answered": resolved, "agreedWithRouter": agreed,
              "agreement": agreement, "byDecisionEngine": decided, "advice": advice,
              "askRate": if total > 0 { Some(asked as f64 / total as f64) } else { None }}))
}

// ───────── which product (room) ─────────
//
// For agents that don't run in a project folder (Cursor and Codex start AgentMux in your home or
// a scratch folder), the product comes from what the conversation is about.

#[derive(Debug, Clone)]
pub enum ProductRoute {
    /// File it under this existing room.
    Use { room: String, method: &'static str, repo_path: Option<String> },
    /// A new product room with this name.
    New { name: String, repo_path: Option<String> },
    /// Unsure: let the user pick a room, or the suggested new name.
    Ask { options: Vec<Value>, suggested: String },
}

const DOMAIN_TLDS: &[&str] = &[
    "io", "com", "dev", "app", "ai", "net", "org", "co", "so", "sh", "xyz", "tech", "cloud",
    "store", "site", "online", "me", "in", "bd",
];

fn is_generic_container(slug: &str) -> bool {
    matches!(
        slug,
        "monorepo" | "projects" | "project" | "work" | "code" | "inbox" | "home" | "workspace" | "workspaces" | "repos" | "repo" | "apps" | "packages"
    )
}

/// Scan a workspace directory (up to depth 2) for sub-project folders that have manifests
/// (`package.json`, `Cargo.toml`, `go.mod`, `pubspec.yaml`, `pyproject.toml`), and return the
/// first folder name explicitly mentioned in `text`. Zero hardcoding.
fn match_workspace_subproject(repo_path: &str, text: &str) -> Option<String> {
    let root = std::path::Path::new(repo_path);
    if !root.is_dir() {
        return None;
    }
    let low_text = text.to_lowercase();
    let has_manifest = |d: &std::path::Path| {
        ["package.json", "Cargo.toml", "go.mod", "pubspec.yaml", "pyproject.toml", "build.gradle", ".git"]
            .iter()
            .any(|m| d.join(m).exists())
    };
    let mut dirs = Vec::new();
    if let Ok(rd) = std::fs::read_dir(root) {
        for ent in rd.flatten() {
            let p = ent.path();
            let name = ent.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || matches!(name.as_str(), "node_modules" | "target" | "dist" | "build") {
                continue;
            }
            if p.is_dir() {
                if has_manifest(&p) {
                    dirs.push(name.clone());
                }
                if let Ok(sub) = std::fs::read_dir(&p) {
                    for s in sub.flatten() {
                        let sp = s.path();
                        let sname = s.file_name().to_string_lossy().to_string();
                        if !sname.starts_with('.') && sp.is_dir() && has_manifest(&sp) {
                            dirs.push(sname);
                        }
                    }
                }
            }
        }
    }
    dirs.into_iter().find(|name| {
        let low = name.to_lowercase();
        !is_generic_container(&low) && low.len() >= 3 && low_text.contains(&low)
    })
}

fn is_safe_project_dir(p: &std::path::Path) -> bool {
    if !p.is_dir() {
        return false;
    }
    let home = dirs::home_dir().unwrap_or_default();
    let cfg_home = crate::config::home();
    if p == std::path::Path::new("/") || p == home || p == cfg_home || p.starts_with(&cfg_home) {
        return false;
    }
    let ssh = home.join(".ssh");
    if p.starts_with(&ssh) || p.starts_with("/etc") || p.starts_with("/System") || p.starts_with("/var") {
        return false;
    }
    if p.join(".git").exists()
        || p.join("Cargo.toml").exists()
        || p.join("go.mod").exists()
        || p.join("package.json").exists()
        || p.join("pubspec.yaml").exists()
        || p.join("monorepo.code-workspace").exists()
    {
        return true;
    }
    p.starts_with(home.join("Projects"))
}

/// Extract a local project directory path explicitly referenced in a message
/// (e.g. `Repo: /Users/diablo/Projects/monorepo`). Returns canonical path string when safe.
pub fn extract_repo_path(question: &str) -> Option<String> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut candidates: Vec<String> = Vec::new();
    for line in question.lines() {
        let trimmed = line.trim();
        for prefix in ["Repo:", "repo:", "Repository:", "repository:", "Workspace:", "workspace:", "Path:", "path:"] {
            if let Some(rest) = trimmed.strip_prefix(prefix) {
                let first = rest.trim().split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ')' | ']' | '`')).next().unwrap_or("");
                if !first.is_empty() {
                    candidates.push(first.trim_end_matches('.').to_string());
                }
            }
        }
    }
    for tok in question.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | ',' | ';' | '"' | '\'' | '`')) {
        let clean = tok.trim_end_matches('.');
        if clean.starts_with('/') || clean.starts_with("~/") {
            candidates.push(clean.to_string());
        }
    }
    for raw in candidates {
        let expanded = if let Some(rest) = raw.strip_prefix("~/") {
            home.join(rest)
        } else {
            std::path::PathBuf::from(&raw)
        };
        let dir = if expanded.is_file() {
            expanded.parent().map(|p| p.to_path_buf()).unwrap_or(expanded)
        } else {
            expanded
        };
        if let Ok(canon) = std::fs::canonicalize(&dir) {
            if is_safe_project_dir(&canon) {
                return Some(canon.to_string_lossy().to_string());
            }
        }
    }
    None
}

fn strip_repo_lines(question: &str) -> String {
    question
        .lines()
        .map(|l| {
            let t = l.trim();
            if ["Repo:", "repo:", "Repository:", "repository:", "Workspace:", "workspace:", "Path:", "path:"]
                .iter()
                .any(|p| t.starts_with(p))
            {
                t.split_once(". ").map(|(_, rest)| rest).unwrap_or("")
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Infer a clean Title Case product name dynamically from topic, message prose, domains,
/// `@scope/sub` mentions, or manifests inside `repo_path` (zero hardcoded project lists).
pub fn infer_product_identity(topic: Option<&str>, question: &str, repo_path: Option<&str>) -> Option<String> {
    let prose = strip_repo_lines(question);
    let text = format!("{} {}", topic.unwrap_or(""), prose);
    let mut products = mentioned_products(&text);
    let kw_slug = crate::route_model::extract_mentioned_repo(&text, repo_path.unwrap_or(""));
    if !kw_slug.is_empty() && !products.iter().any(|p| p == &kw_slug) {
        products.insert(0, kw_slug);
    }
    if let Some(first) = products.first() {
        return Some(title_case(&first.replace(['-', '_'], " ")));
    }
    if let Some(rp) = repo_path {
        if let Some(sub) = match_workspace_subproject(rp, &text) {
            return Some(title_case(&sub.replace(['-', '_'], " ")));
        }
        if let Some(leaf) = std::path::Path::new(rp).file_name().and_then(|s| s.to_str()) {
            let low = leaf.to_lowercase();
            if !is_generic_container(&low) && !low.ends_with(".code-workspace") {
                return Some(title_case(&leaf.replace(['-', '_'], " ")));
            }
        }
    }
    None
}

/// Product names a text mentions through its websites: "apito.io" → "apito".
pub fn mentioned_products(text: &str) -> Vec<String> {
    let mut out = vec![];
    for tok in text.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | '"' | '\'' | '<' | '>' | '`')) {
        let host = tok.trim_start_matches("https://").trim_start_matches("http://").split(['/', ':', '?']).next().unwrap_or("").to_lowercase();
        let parts: Vec<&str> = host.split('.').filter(|p| !p.is_empty()).collect();
        if parts.len() >= 2 && DOMAIN_TLDS.contains(parts.last().unwrap()) {
            let name = parts[parts.len() - 2];
            if name.len() >= 3 && !matches!(name, "localhost" | "github" | "google" | "example" | "gmail") && !out.iter().any(|x: &String| x == name) {
                out.push(name.to_string());
            }
        }
    }
    out
}

fn title_case(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A name for a new product room: enforces AgentMux room naming standards
/// (canonical product name first, Title Case 1-4 words, never `Inbox`/`Monorepo`/`Untitled`).
pub async fn suggest_room_name(vault: &Vault, topic: Option<&str>, question: &str) -> String {
    let repo_path = extract_repo_path(question);
    suggest_room_name_with_repo(vault, topic, question, repo_path.as_deref()).await
}

pub async fn suggest_room_name_with_repo(vault: &Vault, topic: Option<&str>, question: &str, repo_path: Option<&str>) -> String {
    let custom_rules = vault.setting("router.room_naming_rules").ok().flatten().unwrap_or_default();
    if engines::Engine::load(vault, "writer").enabled() {
        let rules_block = if custom_rules.trim().is_empty() {
            "Rules: one room per product/app (e.g. Apito, SQLite Builder, Suchok, Protiva, Kisti, Rosna, Platform, AgentMux). Title Case, 1 to 3 words, product name first. Never use Inbox, Monorepo, Untitled, or raw file paths.".to_string()
        } else {
            custom_rules
        };
        let prompt = format!("Topic: {}\nRepo: {}\nMessage: {}", topic.unwrap_or("(none)"), repo_path.unwrap_or("(none)"), memory::clip(question, 1500));
        if let Ok(t) = engines::complete(
            vault,
            &format!("{rules_block} Reply with the room name only."),
            &prompt,
        )
        .await
        {
            let name = t.lines().next().unwrap_or("").trim().trim_matches(|c: char| matches!(c, '"' | '\'' | '*' | '.' | '#')).trim().to_string();
            let low = name.to_lowercase();
            if (2..=60).contains(&name.chars().count()) && !matches!(low.as_str(), "inbox" | "monorepo" | "untitled") {
                return name;
            }
        }
    }
    if let Some(prod) = infer_product_identity(topic, question, repo_path) {
        return prod;
    }
    if let Some(t) = topic.filter(|t| !t.trim().is_empty()) {
        return title_case(t.trim());
    }
    let words: Vec<&str> = question.split_whitespace().filter(|w| w.chars().any(|c| c.is_alphanumeric())).take(4).collect();
    if words.is_empty() { "General".into() } else { title_case(&words.join(" ")) }
}

/// Rooms that are real products (not Cloud bots, Inbox, or rooms named after a scratch folder).
fn product_rooms(vault: &Vault) -> Result<Vec<(String, String, String)>> {
    let home = crate::config::home().to_string_lossy().to_string();
    let c = vault.conn();
    let mut st = c.prepare("SELECT id, title, COALESCE(workspace_path, '') FROM rooms")?;
    let rows: Vec<(String, String, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<std::result::Result<_, _>>()?;
    Ok(rows
        .into_iter()
        .filter(|(_, title, ws)| *ws != home && title != "Inbox" && (ws.is_empty() || !crate::context::is_scratch_dir(std::path::Path::new(ws))))
        .collect())
}

/// Which product a question from a non-project folder or cloud bot belongs to.
pub async fn route_product(vault: &Vault, agent: &str, topic: Option<&str>, question: &str, can_ask: bool) -> Result<ProductRoute> {
    let rooms = product_rooms(vault)?;
    let repo_path = extract_repo_path(question);
    let suggested = suggest_room_name_with_repo(vault, topic, question, repo_path.as_deref()).await;
    if rooms.is_empty() {
        return Ok(ProductRoute::New { name: suggested, repo_path });
    }
    let prose = strip_repo_lines(question);
    let text = format!("{} {}", topic.unwrap_or(""), prose);
    let ws: Vec<String> = crate::vault::topic_key(&text).split(' ').filter(|w| w.chars().count() >= 3).map(String::from).collect();
    let mut products = mentioned_products(&text);
    if let Some(inferred) = infer_product_identity(topic, question, repo_path.as_deref()) {
        let low = inferred.to_lowercase().replace(' ', "");
        if !products.iter().any(|p| p == &low) {
            products.insert(0, low);
        }
    }
    let mut score: std::collections::HashMap<String, f64> = rooms.iter().map(|r| (r.0.clone(), 0.0)).collect();
    let mut site_matched = false;
    for (id, title, ws_path) in &rooms {
        let ws_leaf = std::path::Path::new(ws_path).file_name().and_then(|s| s.to_str()).unwrap_or("");
        let name = format!("{} {}", crate::vault::topic_key(title), crate::vault::topic_key(ws_leaf));
        let squashed = name.replace(' ', "");
        if products.iter().any(|p| name.contains(p.as_str()) || squashed.contains(p.as_str())) {
            *score.get_mut(id).unwrap() += 0.85;
            site_matched = true;
        }
        if let Some(rp) = &repo_path {
            if !ws_path.is_empty() && rp == ws_path && !rp.ends_with("/monorepo") {
                *score.get_mut(id).unwrap() += 0.7;
            }
        }
        let hits = ws.iter().filter(|w| name.split(' ').any(|x| x == w.as_str())).count();
        if hits > 0 {
            *score.get_mut(id).unwrap() += (0.25 * hits as f64).min(0.5);
        }
    }
    let q = memory::clip(&text, 400);
    for (i, h) in memory::search(vault, &q, &memory::Scope::All, 8).await?.iter().enumerate() {
        if let Some(r) = h["room"].as_str() {
            if let Some(s) = score.get_mut(r) {
                *s += 0.45 / (1.0 + i as f64);
            }
        }
    }
    let mut ranked: Vec<(String, f64)> = score.into_iter().map(|(k, v)| (k, v.min(1.0))).collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    let name_of = |id: &str| rooms.iter().find(|r| r.0 == id).map(|r| r.1.clone()).unwrap_or_default();
    let options: Vec<Value> = ranked.iter().take(4).filter(|r| r.1 > 0.0).map(|(id, sc)| json!({"room": name_of(id), "match": (sc * 100.0).round() / 100.0})).collect();
    let topic_s = topic.unwrap_or("");
    let (top, top_score) = ranked.first().cloned().unwrap_or_default();
    if !products.is_empty() && !site_matched {
        log(vault, agent, "", topic_s, "product-new", None, Some(&top), top_score, "rules", &options)?;
        return Ok(ProductRoute::New { name: suggested, repo_path });
    }
    let second = ranked.get(1).map(|r| r.1).unwrap_or(0.0);

    if engines::Engine::load(vault, "decide").enabled() {
        let short: Vec<&(String, f64)> = ranked.iter().take(5).collect();
        let mut choices: Vec<(String, String)> = short.iter().enumerate().map(|(i, (id, _))| (format!("p{}", i + 1), name_of(id))).collect();
        choices.push(("new".into(), format!("A different product (new room \"{suggested}\")")));
        let state = format!("Topic: {topic_s}\nMessage: {}", memory::clip(question, 1500));
        match engines::choose(vault, "decide", &state, "Which product or project is this message about?", &choices).await {
            Ok(Some(d)) if d.confidence >= SURE => {
                let picked = d.key.strip_prefix('p').and_then(|n| n.parse::<usize>().ok()).and_then(|n| short.get(n - 1));
                log(vault, agent, "", topic_s, "product-decided", picked.map(|p| p.0.as_str()), Some(&top), d.confidence, &d.engine, &options)?;
                return Ok(match picked {
                    Some(p) => ProductRoute::Use { room: p.0.clone(), method: "decided", repo_path },
                    None => ProductRoute::New { name: suggested, repo_path },
                });
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("decide engine failed for the product choice: {e}"),
        }
    } else if top_score >= 0.6 && top_score - second >= 0.2 {
        log(vault, agent, "", topic_s, "product", Some(&top), Some(&top), top_score, "rules", &options)?;
        return Ok(ProductRoute::Use { room: top, method: "product", repo_path });
    }
    if top_score < ASK_FLOOR {
        log(vault, agent, "", topic_s, "product-new", None, Some(&top), top_score, "rules", &options)?;
        return Ok(ProductRoute::New { name: suggested, repo_path });
    }
    if can_ask {
        log(vault, agent, "", topic_s, "product-asked", None, Some(&top), top_score, "rules", &options)?;
        return Ok(ProductRoute::Ask { options, suggested });
    }
    Ok(if top_score >= 0.5 {
        ProductRoute::Use { room: top, method: "best-guess", repo_path }
    } else {
        ProductRoute::New { name: suggested, repo_path }
    })
}
