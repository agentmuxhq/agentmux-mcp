//! Shared JSON RPC dispatcher used by both the Tauri Desktop app and the standalone
//! Embedded Web UI (`/api/rpc`, gated strictly on the Browser Owner Session token).

use crate::gateway::Gateway;
use crate::{config, context, mcp, sync, vault, webhook, CallerCtx, Core};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

fn err<T: std::fmt::Display>(e: T) -> String {
    e.to_string()
}

fn s<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(v) = args.get(*k).and_then(|v| v.as_str()) {
            return Some(v);
        }
    }
    None
}

fn req_str(args: &Value, keys: &[&str]) -> Result<String, String> {
    s(args, keys)
        .map(str::to_string)
        .ok_or_else(|| format!("missing string argument: {}", keys.join(" / ")))
}

fn opt_str(args: &Value, keys: &[&str]) -> Option<String> {
    s(args, keys).map(str::to_string)
}

fn opt_bool(args: &Value, keys: &[&str]) -> Option<bool> {
    for k in keys {
        if let Some(b) = args.get(*k).and_then(|v| v.as_bool()) {
            return Some(b);
        }
    }
    None
}

fn opt_u64(args: &Value, keys: &[&str]) -> Option<u64> {
    for k in keys {
        if let Some(n) = args.get(*k).and_then(|v| v.as_u64()) {
            return Some(n);
        }
    }
    None
}

fn opt_i64(args: &Value, keys: &[&str]) -> Option<i64> {
    for k in keys {
        if let Some(n) = args.get(*k).and_then(|v| v.as_i64()) {
            return Some(n);
        }
    }
    None
}

fn user_ctx(cwd: &str) -> CallerCtx {
    CallerCtx {
        agent: "user".into(),
        cwd: cwd.to_string(),
        hop: 0,
        parent: None,
    }
}

fn room_workspace(core: &Core, room: &str) -> Result<String, String> {
    let r = core
        .vault
        .room(room)
        .map_err(err)?
        .ok_or_else(|| format!("unknown room {room}"))?;
    Ok(r["workspacePath"].as_str().unwrap_or(".").to_string())
}

fn store_ui_attachments(core: &Core, attachments: Option<&Vec<Value>>) -> Result<(Vec<String>, String), String> {
    let Some(list) = attachments.filter(|l| !l.is_empty()) else {
        return Ok((vec![], String::new()));
    };
    let saved: Vec<Value> = list
        .iter()
        .map(|a| crate::media::save(&core.vault, "", "", a, true))
        .collect::<anyhow::Result<_>>()
        .map_err(err)?;
    Ok((
        saved
            .iter()
            .filter_map(|x| x["id"].as_str().map(String::from))
            .collect(),
        crate::media::describe(&saved),
    ))
}

fn bot_id(agent: Option<String>) -> String {
    agent
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| "grok".into())
}

pub async fn dispatch(
    core: &Arc<Core>,
    gw: Option<&Arc<Gateway>>,
    daemon_state: &str,
    cmd: &str,
    args: Value,
) -> Result<Value, String> {
    match cmd {
        "get_overview" => {
            let mut rooms = vec![];
            for id in core.vault.room_ids().map_err(err)? {
                if let Some(r) = core.vault.room(&id).map_err(err)? {
                    rooms.push(r);
                }
            }
            Ok(json!({
                "daemon": daemon_state,
                "socket": config::socket_path().to_string_lossy(),
                "home": config::home().to_string_lossy(),
                "providers": core.vault.providers().map_err(err)?,
                "bots": core.vault.list_bots().map_err(err)?,
                "catalog": crate::providers::catalog(),
                "rooms": rooms,
            }))
        }
        "detect_providers" => {
            tokio::task::spawn_blocking(|| {
                let v: Vec<Value> = crate::providers::all()
                    .iter()
                    .map(|p| crate::providers::describe(p.as_ref()))
                    .collect();
                json!(v)
            })
            .await
            .map_err(err)
        }
        "list_agent_models" => {
            let agent = req_str(&args, &["agent"])?;
            let resolved = core
                .vault
                .resolve_bot(&agent)
                .ok()
                .flatten()
                .map(|b| b.primary_provider)
                .unwrap_or_else(|| agent.clone());
            tokio::task::spawn_blocking(move || {
                let mut v = crate::providers::list_models(&resolved);
                if v.is_object() {
                    v["agent"] = json!(agent);
                }
                v
            })
            .await
            .map_err(err)
        }
        "connect_provider" => {
            let id = req_str(&args, &["id"])?;
            let msg = tokio::task::spawn_blocking(move || crate::connectors::install(&id).map_err(err))
                .await
                .map_err(err)??;
            Ok(json!(msg))
        }
        "disconnect_provider" => {
            let id = req_str(&args, &["id"])?;
            let c = core.clone();
            let msg = tokio::task::spawn_blocking(move || {
                let msg = crate::connectors::uninstall(&id).map_err(err)?;
                let _ = c.vault.clear_connection(&id);
                c.emit("provider_connected", json!({"id": id}));
                Ok::<_, String>(msg)
            })
            .await
            .map_err(err)??;
            Ok(json!(msg))
        }
        "set_provider_option" => {
            let id = req_str(&args, &["id"])?;
            let name = req_str(&args, &["name"])?;
            let on = opt_bool(&args, &["on"]).unwrap_or(false);
            let msg = tokio::task::spawn_blocking(move || crate::connectors::set_option(&id, &name, on).map_err(err))
                .await
                .map_err(err)??;
            Ok(json!(msg))
        }
        "list_bots" => {
            let bots = core.vault.list_bots().map_err(err)?;
            serde_json::to_value(bots).map_err(err)
        }
        "get_bot" => {
            let id = req_str(&args, &["id"])?;
            let bot = core.vault.get_bot(&id).map_err(err)?;
            serde_json::to_value(bot).map_err(err)
        }
        "create_bot" => {
            let payload = args.get("payload").cloned().unwrap_or(Value::Null);
            let bot = core.vault.create_bot(&payload).map_err(err)?;
            core.emit("bot", json!({"action": "created", "id": bot.id}));
            serde_json::to_value(bot).map_err(err)
        }
        "update_bot" => {
            let id = req_str(&args, &["id"])?;
            let patch = args.get("patch").cloned().unwrap_or(Value::Null);
            let bot = core.vault.update_bot(&id, &patch).map_err(err)?;
            core.emit("bot", json!({"action": "updated", "id": bot.id}));
            serde_json::to_value(bot).map_err(err)
        }
        "delete_bot" => {
            let id = req_str(&args, &["id"])?;
            let ok = core.vault.delete_bot(&id).map_err(err)?;
            if ok {
                core.emit("bot", json!({"action": "deleted", "id": id}));
            }
            Ok(json!(ok))
        }
        "duplicate_bot" => {
            let id = req_str(&args, &["id"])?;
            let name = opt_str(&args, &["name"]);
            let bot = core.vault.duplicate_bot(&id, name.as_deref()).map_err(err)?;
            core.emit("bot", json!({"action": "created", "id": bot.id}));
            serde_json::to_value(bot).map_err(err)
        }
        "get_bot_files" => {
            let id = req_str(&args, &["id"])?;
            let bot = core
                .vault
                .get_bot(&id)
                .map_err(err)?
                .ok_or_else(|| format!("unknown bot '{id}'"))?;
            let files = crate::bots::ensure_bot_files(&bot).map_err(err)?;
            serde_json::to_value(files).map_err(err)
        }
        "save_bot_files" => {
            let id = req_str(&args, &["id"])?;
            let soul_md = opt_str(&args, &["soulMd", "soul_md"]);
            let rules_md = opt_str(&args, &["rulesMd", "rules_md"]);
            let memory_md = opt_str(&args, &["memoryMd", "memory_md"]);
            let bot = core
                .vault
                .get_bot(&id)
                .map_err(err)?
                .ok_or_else(|| format!("unknown bot '{id}'"))?;
            let files = crate::bots::save_bot_files(
                &core.vault,
                &bot,
                soul_md.as_deref(),
                rules_md.as_deref(),
                memory_md.as_deref(),
            )
            .map_err(err)?;
            core.emit("bot", json!({"action": "files_updated", "id": id}));
            serde_json::to_value(files).map_err(err)
        }
        "compress_bot_memory" => {
            let id = req_str(&args, &["id"])?;
            let bot = core
                .vault
                .get_bot(&id)
                .map_err(err)?
                .ok_or_else(|| format!("unknown bot '{id}'"))?;
            let res = crate::harness::compress_bot_memory(&core.vault, &bot)
                .await
                .map_err(err)?;
            core.emit("bot", json!({"action": "memory_compressed", "id": id}));
            Ok(res)
        }
        "get_provider_usage" => {
            let agent = opt_str(&args, &["agent"]);
            let force = opt_bool(&args, &["refresh"]).unwrap_or(false);
            if let Some(id) = agent.as_deref().map(str::trim).filter(|x| !x.is_empty()) {
                let one = crate::providers::get_usage(&core.vault, id, force)
                    .await
                    .map_err(err)?;
                serde_json::to_value(vec![one]).map_err(err)
            } else {
                let all = crate::providers::get_all_usage(&core.vault, force)
                    .await
                    .map_err(err)?;
                serde_json::to_value(all).map_err(err)
            }
        }
        "check_provider_health" => {
            let agent = opt_str(&args, &["agent"]);
            let force = opt_bool(&args, &["refresh"]).unwrap_or(false);
            if let Some(id) = agent.as_deref().map(str::trim).filter(|x| !x.is_empty()) {
                let target_prov = core
                    .vault
                    .resolve_bot(id)
                    .ok()
                    .flatten()
                    .map(|b| b.primary_provider)
                    .unwrap_or_else(|| id.to_string());
                let mut one = crate::providers::ping_health(&core.vault, &target_prov, force)
                    .await
                    .map_err(err)?;
                one.agent = id.to_string();
                let _ = core.emit("health", serde_json::to_value(&one).unwrap_or(Value::Null));
                serde_json::to_value(vec![one]).map_err(err)
            } else {
                let all = crate::providers::ping_all_health(&core.vault, force)
                    .await
                    .map_err(err)?;
                serde_json::to_value(all).map_err(err)
            }
        }
        "get_messages" => {
            let session_id = req_str(&args, &["sessionId", "session_id"])?;
            let v = &core.vault;
            let mut msgs = v.messages(&session_id).map_err(err)?;
            for m in msgs.iter_mut() {
                let atts = crate::media::list_for_message(v, m["id"].as_str().unwrap_or("")).unwrap_or_default();
                if !atts.is_empty() {
                    m["attachments"] = json!(atts);
                }
            }
            Ok(json!(msgs))
        }
        "send_message" => {
            let room = req_str(&args, &["room"])?;
            let session = opt_str(&args, &["session"]);
            let to = req_str(&args, &["to"])?;
            let text = req_str(&args, &["text"])?;
            let then = opt_str(&args, &["then"]).filter(|t| !t.is_empty() && t != "none");
            let attachments = args.get("attachments").and_then(|v| v.as_array()).cloned();
            let model = opt_str(&args, &["model"]).filter(|m| !m.trim().is_empty());
            let plan_mode = opt_bool(&args, &["planMode", "plan_mode"]).unwrap_or(false);
            let ws = room_workspace(core, &room)?;
            let (ids, desc) = store_ui_attachments(core, attachments.as_ref())?;
            let text = if desc.is_empty() {
                text
            } else {
                format!("{text}\n{desc}")
            };
            core.preflight_ping(&to, true, session.as_deref())
                .await
                .map_err(err)?;
            let opts = crate::AskOpts {
                attachments: ids,
                model,
                profile_confirmed: true,
                plan_mode,
                ..Default::default()
            };
            let tid = core
                .start_ticket_with(&user_ctx(&ws), Some(&room), session.as_deref(), &to, &text, then, &opts)
                .map_err(err)?;
            Ok(json!(tid))
        }
        "ask_all" => {
            let room = req_str(&args, &["room"])?;
            let session = req_str(&args, &["session"])?;
            let text = req_str(&args, &["text"])?;
            let attachments = args.get("attachments").and_then(|v| v.as_array()).cloned();
            let ws = room_workspace(core, &room)?;
            let members = core.vault.session_members(&session).map_err(err)?;
            if members.is_empty() {
                return Err("nobody is in this thread yet: ask an agent first".into());
            }
            let (ids, desc) = store_ui_attachments(core, attachments.as_ref())?;
            let text = if desc.is_empty() {
                text
            } else {
                format!("{text}\n{desc}")
            };
            let mut out = vec![];
            for (i, m) in members.iter().enumerate() {
                if let Err(e) = core.preflight_ping(m, true, Some(&session)).await {
                    tracing::warn!("skipping @{m} in ask_all: {e}");
                    continue;
                }
                let opts = crate::AskOpts {
                    attachments: if i == 0 { ids.clone() } else { vec![] },
                    profile_confirmed: true,
                    ..Default::default()
                };
                match core.start_ticket_with(&user_ctx(&ws), Some(&room), Some(&session), m, &text, None, &opts) {
                    Ok(t) => out.push(json!({"to": m, "ticket": t})),
                    Err(e) => out.push(json!({"to": m, "error": e.to_string()})),
                }
            }
            Ok(json!(out))
        }
        "cancel_ticket" => {
            let ticket_id = req_str(&args, &["ticketId", "ticket_id"])?;
            Ok(json!(core.cancel_ticket(&ticket_id).map_err(err)?))
        }
        "save_ui_state" => {
            let message_id = req_str(&args, &["messageId", "message_id"])?;
            let block_index = opt_i64(&args, &["blockIndex", "block_index"]).unwrap_or(0);
            let form_state = args.get("formState").or_else(|| args.get("form_state")).cloned().unwrap_or(json!({}));
            let status = req_str(&args, &["status"])?;
            let action_ticket_id = opt_str(&args, &["actionTicketId", "action_ticket_id"]);
            let result_note = opt_str(&args, &["resultNote", "result_note"]);
            let saved = core
                .vault
                .save_ui_state(
                    &message_id,
                    block_index,
                    &form_state,
                    &status,
                    action_ticket_id.as_deref(),
                    result_note.as_deref(),
                )
                .map_err(err)?;
            core.emit("ui_state", saved.clone());
            Ok(saved)
        }
        "get_app_setting" => {
            let key = req_str(&args, &["key"])?;
            if !config::is_mutable_setting(&key) {
                return Err(format!("'{key}' isn't a UI setting"));
            }
            Ok(json!(core.vault.setting(&key).map_err(err)?))
        }
        "set_app_setting" => {
            let key = req_str(&args, &["key"])?;
            let value = req_str(&args, &["value"])?;
            if !config::is_mutable_setting(&key) {
                return Err(format!("'{key}' isn't a UI setting"));
            }
            core.vault.set_setting(&key, &value).map_err(err)?;
            Ok(Value::Null)
        }
        "get_all_settings" => {
            let mut map = serde_json::Map::new();
            for k in config::UI_SETTINGS {
                map.insert((*k).to_string(), json!(core.vault.setting(k).map_err(err)?));
            }
            for p in crate::providers::all() {
                let id = p.info().id;
                if p.caps().wake == "cli" {
                    for kind in ["plan", "execute"] {
                        let k = format!("model.{id}.{kind}");
                        if let Some(v) = core.vault.setting(&k).map_err(err)? {
                            map.insert(k, json!(v));
                        }
                    }
                }
            }
            Ok(Value::Object(map))
        }
        "get_system_status" => {
            let mut snap = core.vault.system_snapshot(None).map_err(err)?;
            snap["providers"] = json!(core.vault.providers().map_err(err)?);
            snap["engines"] = crate::engines::status(&core.vault);
            snap["wakeTimeoutSecs"] = json!(config::wake_timeout_secs());
            snap["maxHops"] = json!(config::MAX_HOPS);
            Ok(snap)
        }
        "get_recent_activity" => {
            let agent = opt_str(&args, &["agent"]);
            let session = opt_str(&args, &["session"]);
            let lim = opt_u64(&args, &["limit"]).unwrap_or(30).clamp(1, 100) as usize;
            let ag = agent.as_deref().filter(|x| !x.trim().is_empty());
            let se = session.as_deref().filter(|x| !x.trim().is_empty());
            let tool_calls = core.vault.recent_tool_calls(lim, ag, se).map_err(err)?;
            let runs = core.vault.recent_runs(lim, ag, se).map_err(err)?;
            let decisions = core.vault.decisions(lim as i64).map_err(err)?;
            Ok(json!({"toolCalls": tool_calls, "runs": runs, "decisions": decisions}))
        }
        "get_memory_status" => {
            let counts = core.vault.memory_snapshot(None).map_err(err)?;
            let engines = crate::engines::status(&core.vault);
            let rules = core.vault.list_learned_rules(None).map_err(err)?;
            let stats = crate::router::stats(&core.vault).unwrap_or(json!({}));
            Ok(json!({
                "counts": counts,
                "engines": engines,
                "learnedRules": rules,
                "routerStats": stats,
                "contextBudgetBytes": core.vault.setting("brief.context_max_bytes").ok().flatten().and_then(|v| v.parse::<usize>().ok()).unwrap_or(crate::brief::CONTEXT_MAX),
                "deltaBudgetBytes": core.vault.setting("brief.delta_max_bytes").ok().flatten().and_then(|v| v.parse::<usize>().ok()).unwrap_or(crate::brief::DELTA_MAX),
            }))
        }
        "list_agent_memories" => {
            let agent = opt_str(&args, &["agent"]);
            let scope = opt_str(&args, &["scope"]);
            let room = opt_str(&args, &["room"]);
            let rows = core
                .vault
                .list_agent_memory(
                    agent.as_deref().filter(|x| !x.trim().is_empty()),
                    scope.as_deref().filter(|x| !x.trim().is_empty()),
                    room.as_deref().filter(|x| !x.trim().is_empty()),
                )
                .map_err(err)?;
            Ok(json!(rows))
        }
        "save_agent_memory" => {
            let agent = req_str(&args, &["agent"])?;
            let scope = req_str(&args, &["scope"])?;
            let room = opt_str(&args, &["room"]);
            let session = opt_str(&args, &["session"]);
            let kind = req_str(&args, &["kind"])?;
            let key = req_str(&args, &["key"])?;
            let content = req_str(&args, &["content"])?;
            core.vault
                .upsert_agent_memory(
                    &agent,
                    &scope,
                    room.as_deref(),
                    session.as_deref(),
                    &kind,
                    &key,
                    &content,
                )
                .map_err(err)
        }
        "delete_agent_memory" => {
            let id_or_key = req_str(&args, &["idOrKey", "id_or_key"])?;
            let agent = opt_str(&args, &["agent"]);
            let n = core
                .vault
                .delete_agent_memory(agent.as_deref().filter(|x| !x.trim().is_empty()), &id_or_key)
                .map_err(err)?;
            Ok(json!(n))
        }
        "list_worktrees" => {
            let v = core.vault.clone();
            tokio::task::spawn_blocking(move || crate::worktree::list_all_worktrees(&v))
                .await
                .map_err(err)?
                .map_err(err)
        }
        "prune_worktree" => {
            let path = req_str(&args, &["path"])?;
            let force = opt_bool(&args, &["force"]).unwrap_or(false);
            let v = core.vault.clone();
            tokio::task::spawn_blocking(move || crate::worktree::prune_worktree(&v, &path, force))
                .await
                .map_err(err)?
                .map_err(err)?;
            Ok(Value::Null)
        }
        "list_learned_rules" => Ok(json!(core.vault.list_learned_rules(None).map_err(err)?)),
        "list_thread_facts" => {
            let limit = opt_u64(&args, &["limit"]).unwrap_or(30).clamp(1, 100) as usize;
            Ok(json!(core.vault.recent_thread_facts(limit).map_err(err)?))
        }
        "clear_learned_rule" => {
            let room_id = req_str(&args, &["roomId", "room_id"])?;
            let topic = req_str(&args, &["topic"])?;
            Ok(json!(core.vault.clear_learned_rule(&room_id, &topic).map_err(err)?))
        }
        "open_tickets" => Ok(json!(core.vault.open_tickets().map_err(err)?)),
        "ticket_status" => {
            let id = req_str(&args, &["id"])?;
            Ok(core.vault.ticket(&id).map_err(err)?.unwrap_or(Value::Null))
        }
        "engines_status" => Ok(crate::engines::status(&core.vault)),
        "engines_configure" => {
            let role = req_str(&args, &["role"])?;
            let cfg = args.get("cfg").cloned().unwrap_or(Value::Null);
            crate::engines::configure(&core.vault, &role, &cfg).map_err(err)
        }
        "engines_test" => {
            let role = req_str(&args, &["role"])?;
            Ok(json!(crate::engines::test(&core.vault, &role).await.map_err(err)?))
        }
        "router_stats" => crate::router::stats(&core.vault).map_err(err),
        "get_local_router_status" => Ok(crate::local_router::status(&core.vault)),
        "export_router_labels" => Ok(json!(core.vault.export_resolved_route_labels().map_err(err)?)),
        "list_thread_plans" => {
            let session = req_str(&args, &["session"])?;
            Ok(json!(core.vault.list_plans(&session).map_err(err)?))
        }
        "get_thread_plan" => {
            let plan_id = req_str(&args, &["planId", "plan_id"])?;
            Ok(json!(core.vault.get_plan(&plan_id).map_err(err)?))
        }
        "save_thread_plan" => {
            let session = req_str(&args, &["session"])?;
            let title = req_str(&args, &["title"])?;
            let overview = opt_str(&args, &["overview"]).unwrap_or_default();
            let body_md = req_str(&args, &["bodyMd", "body_md"])?;
            let agent = opt_str(&args, &["agent"]);
            let model = opt_str(&args, &["model"]);
            let reasoning_effort = opt_str(&args, &["reasoningEffort", "reasoning_effort"]);
            let params = args.get("params").cloned();
            let goals: Vec<String> = args
                .get("goals")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let todos: Vec<crate::plans::PlanTodo> = args
                .get("todos")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let questions: Vec<crate::plans::PlanQuestion> = args
                .get("questions")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let plan = core
                .vault
                .save_plan(
                    &session,
                    &title,
                    &overview,
                    &body_md,
                    agent.as_deref(),
                    model.as_deref(),
                    reasoning_effort.as_deref(),
                    params.as_ref(),
                    &goals,
                    &todos,
                    &questions,
                    "user",
                    None,
                )
                .map_err(err)?;
            core.emit(
                "plan",
                json!({
                    "sessionId": session,
                    "planId": plan["id"],
                    "action": "created",
                    "needsClarification": plan["status"] == "needs_clarification",
                }),
            );
            Ok(plan)
        }
        "answer_plan_questions" => {
            let plan_id = req_str(&args, &["planId", "plan_id"])?;
            let answers: Vec<Value> = args
                .get("answers")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let refine = opt_bool(&args, &["refine"]).unwrap_or(true);
            let plan = core
                .vault
                .get_plan(&plan_id)
                .map_err(err)?
                .ok_or_else(|| format!("unknown plan '{plan_id}'"))?;
            let room = plan["roomId"].as_str().unwrap_or("");
            let ws = room_workspace(core, room).unwrap_or_default();
            core.answer_plan_questions(&user_ctx(&ws), &plan_id, answers, refine)
                .await
                .map_err(err)
        }
        "update_thread_plan" => {
            let plan_id = req_str(&args, &["planId", "plan_id"])?;
            let patch = args.get("patch").cloned().unwrap_or(Value::Null);
            let updated = core.vault.update_plan(&plan_id, &patch).map_err(err)?;
            core.emit("plan", json!({"sessionId": updated["sessionId"], "planId": plan_id, "action": "updated"}));
            Ok(updated)
        }
        "delete_thread_plan" => {
            let plan_id = req_str(&args, &["planId", "plan_id"])?;
            let existing = core.vault.get_plan(&plan_id).map_err(err)?;
            let ok = core.vault.delete_plan(&plan_id).map_err(err)?;
            if ok {
                if let Some(sess) = existing.as_ref().and_then(|p| p["sessionId"].as_str()) {
                    core.emit("plan", json!({"sessionId": sess, "planId": plan_id, "action": "deleted"}));
                }
            }
            Ok(json!(ok))
        }
        "execute_thread_plan" => {
            let plan_id = req_str(&args, &["planId", "plan_id"])?;
            let agent = opt_str(&args, &["agent"]);
            let model = opt_str(&args, &["model"]);
            let reasoning_effort = opt_str(&args, &["reasoningEffort", "reasoning_effort"]);
            let params = args.get("params").cloned();
            let use_worktree = opt_bool(&args, &["useWorktree", "use_worktree"]);
            let mode = opt_str(&args, &["mode"]);
            let wait_s = opt_u64(&args, &["waitS", "wait_s"]).unwrap_or(0);
            let plan = core
                .vault
                .get_plan(&plan_id)
                .map_err(err)?
                .ok_or_else(|| format!("unknown plan '{plan_id}'"))?;
            let room = plan["roomId"].as_str().unwrap_or("");
            let ws = room_workspace(core, room).unwrap_or_default();
            let exec_mode = mode
                .as_deref()
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .unwrap_or_else(|| if use_worktree.unwrap_or(false) { "worktree" } else { "review" });
            core.execute_plan_with_mode(
                &user_ctx(&ws),
                &plan_id,
                agent.as_deref(),
                model.as_deref(),
                reasoning_effort.as_deref(),
                params.as_ref(),
                exec_mode,
                wait_s,
            )
            .await
            .map_err(err)
        }
        "get_thread_approval" => {
            let session = req_str(&args, &["session"])?;
            Ok(core.vault.approval(&session).map_err(err)?.unwrap_or(Value::Null))
        }
        "approve_thread" => {
            let thread = req_str(&args, &["thread"])?;
            let action = req_str(&args, &["action"])?;
            let instruction = opt_str(&args, &["instruction"]);
            let use_worktree = opt_bool(&args, &["useWorktree", "use_worktree"]).unwrap_or(true);
            let sess = core.resolve_thread_ref("user", &thread).map_err(err)?;
            let room = core.vault.session_room(&sess).map_err(err)?.unwrap_or_default();
            let ws = if room.is_empty() {
                ".".into()
            } else {
                room_workspace(core, &room).unwrap_or_else(|_| ".".into())
            };
            core.approve_thread(&user_ctx(&ws), &thread, &action, instruction.as_deref(), use_worktree, None, 0)
                .await
                .map_err(err)
        }
        "get_thread_diff" => {
            let session = req_str(&args, &["session"])?;
            let v = core.vault.clone();
            tokio::task::spawn_blocking(move || crate::worktree::worktree_diff(&v, &session))
                .await
                .map_err(err)?
                .map_err(err)
        }
        "get_thread_file_contents" => {
            let session = req_str(&args, &["session"])?;
            let repo = req_str(&args, &["repo"])?;
            let path = req_str(&args, &["path"])?;
            let v = core.vault.clone();
            tokio::task::spawn_blocking(move || crate::worktree::read_file_pair(&v, &session, &repo, &path))
                .await
                .map_err(err)?
                .map_err(err)
        }
        "review_worktree_file" => {
            let session = req_str(&args, &["session"])?;
            let repo = req_str(&args, &["repo"])?;
            let path = req_str(&args, &["path"])?;
            let action = req_str(&args, &["action"])?;
            let c = core.clone();
            let sess = session.clone();
            let res = tokio::task::spawn_blocking(move || crate::worktree::review_file(&c.vault, &sess, &repo, &path, &action))
                .await
                .map_err(err)?
                .map_err(err)?;
            core.emit("context", json!({"session": session}));
            Ok(res)
        }
        "review_worktree_hunk" => {
            let session = req_str(&args, &["session"])?;
            let repo = req_str(&args, &["repo"])?;
            let path = req_str(&args, &["path"])?;
            let hunk_index = opt_u64(&args, &["hunkIndex", "hunk_index"]).unwrap_or(0) as usize;
            let action = req_str(&args, &["action"])?;
            let c = core.clone();
            let sess = session.clone();
            let res = tokio::task::spawn_blocking(move || crate::worktree::review_hunk(&c.vault, &sess, &repo, &path, hunk_index, &action))
                .await
                .map_err(err)?
                .map_err(err)?;
            core.emit("context", json!({"session": session}));
            Ok(res)
        }
        "review_worktree_all" => {
            let session = req_str(&args, &["session"])?;
            let repo = req_str(&args, &["repo"])?;
            let action = req_str(&args, &["action"])?;
            let c = core.clone();
            let sess = session.clone();
            let res = tokio::task::spawn_blocking(move || crate::worktree::review_all(&c.vault, &sess, &repo, &action))
                .await
                .map_err(err)?
                .map_err(err)?;
            core.emit("context", json!({"session": session}));
            Ok(res)
        }
        "commit_thread_repo" => {
            let session = req_str(&args, &["session"])?;
            let repo = req_str(&args, &["repo"])?;
            let message = req_str(&args, &["message"])?;
            let files: Option<Vec<String>> = args.get("files").and_then(|v| serde_json::from_value(v.clone()).ok());
            let c = core.clone();
            let sess = session.clone();
            let res = tokio::task::spawn_blocking(move || crate::worktree::commit_repo(&c.vault, &sess, &repo, &message, files))
                .await
                .map_err(err)?
                .map_err(err)?;
            core.emit("context", json!({"session": session}));
            Ok(res)
        }
        "push_thread_repo" => {
            let session = req_str(&args, &["session"])?;
            let repo = req_str(&args, &["repo"])?;
            let c = core.clone();
            let sess = session.clone();
            let res = tokio::task::spawn_blocking(move || crate::worktree::push_repo(&c.vault, &sess, &repo))
                .await
                .map_err(err)?
                .map_err(err)?;
            core.emit("context", json!({"session": session}));
            Ok(res)
        }
        "rewind_thread_snapshot" => {
            let session = req_str(&args, &["session"])?;
            let snapshot_id = req_str(&args, &["snapshotId", "snapshot_id"])?;
            let c = core.clone();
            let sess = session.clone();
            let res = tokio::task::spawn_blocking(move || crate::worktree::rewind_snapshot(&c.vault, &sess, &snapshot_id))
                .await
                .map_err(err)?
                .map_err(err)?;
            core.emit("context", json!({"session": session}));
            core.emit("plan", json!({"sessionId": session, "action": "rewound"}));
            Ok(res)
        }
        "get_handoff_brief" => {
            let session = req_str(&args, &["session"])?;
            let target_agent = opt_str(&args, &["targetAgent", "target_agent"]);
            Ok(json!(crate::brief::handoff_brief(&core.vault, &session, target_agent.as_deref()).map_err(err)?))
        }
        "thread_summary" => {
            let session = req_str(&args, &["session"])?;
            let refresh = opt_bool(&args, &["refresh"]).unwrap_or(false);
            if !refresh {
                if let Some(s) = crate::memory::summary_of(&core.vault, &session).map_err(err)? {
                    return Ok(json!({"summary": s}));
                }
            }
            let (sum, engine) = crate::memory::summarize(&core.vault, &session).await.map_err(err)?;
            Ok(json!({"summary": sum, "engine": engine}))
        }
        "room_brief" => {
            let room = req_str(&args, &["room"])?;
            let refresh = opt_bool(&args, &["refresh"]).unwrap_or(false);
            if !refresh {
                if let Some(b) = crate::memory::brief_of(&core.vault, &room).map_err(err)? {
                    return Ok(json!(b));
                }
            }
            Ok(json!(crate::memory::brief(&core.vault, &room).await.map_err(err)?))
        }
        "memory_search" => {
            let query = req_str(&args, &["query"])?;
            Ok(json!(crate::memory::search(&core.vault, &query, &crate::memory::Scope::All, 10).await.map_err(err)?))
        }
        "ping_provider" => {
            let id = req_str(&args, &["id"])?;
            let dir = config::home().join("selftest");
            std::fs::create_dir_all(&dir).map_err(err)?;
            let tid = core
                .start_ticket(
                    &user_ctx(&dir.to_string_lossy()),
                    None,
                    &id,
                    "AgentMux connection test. Reply with exactly the word PONG.",
                    None,
                )
                .map_err(err)?;
            Ok(json!(tid))
        }
        "create_room" => {
            let path = req_str(&args, &["path"])?;
            let members: Vec<String> = args
                .get("members")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let p = Path::new(&path);
            if !p.is_dir() {
                return Err(format!("{path} is not a directory"));
            }
            let root = context::workspace_root(p);
            let (branch, diff) = context::capture_git(&root);
            let room = core.vault.ensure_room_only(&root.to_string_lossy(), &branch).map_err(err)?;
            if !diff.is_empty() {
                core.vault.set_context(&room, "diff", &diff).map_err(err)?;
            }
            for m in members {
                if core.vault.is_agent(&m) {
                    core.vault.add_member(&room, &m).map_err(err)?;
                }
            }
            let _ = core.vault.export_markdown(&room);
            core.emit("room", json!({"id": room}));
            Ok(json!(room))
        }
        "new_session" => {
            let room = req_str(&args, &["room"])?;
            let title = req_str(&args, &["title"])?;
            let id = core.vault.new_session(&room, &title).map_err(err)?;
            core.emit("room", json!({"id": room}));
            Ok(json!(id))
        }
        "rename_room" => {
            let room = req_str(&args, &["room"])?;
            let title = req_str(&args, &["title"])?;
            core.rename_room(&room, &title, "user").map_err(err)?;
            Ok(Value::Null)
        }
        "merge_rooms" => {
            let from = req_str(&args, &["from"])?;
            let into = req_str(&args, &["into"])?;
            core.merge_rooms(&from, &into, "user").map_err(err)?;
            Ok(Value::Null)
        }
        "delete_room" => {
            let room = req_str(&args, &["room"])?;
            core.delete_room(&room, "user").map_err(err)?;
            Ok(Value::Null)
        }
        "rename_session" => {
            let session = req_str(&args, &["session"])?;
            let title = req_str(&args, &["title"])?;
            let room = core.vault.session_room(&session).map_err(err)?;
            core.vault.rename_session(&session, &title).map_err(err)?;
            core.emit("room", json!({"id": room}));
            Ok(Value::Null)
        }
        "set_context" => {
            let room = req_str(&args, &["room"])?;
            let kind = req_str(&args, &["kind"])?;
            let content = req_str(&args, &["content"])?;
            if !matches!(kind.as_str(), "notes" | "terminal" | "diff") {
                return Err("kind must be notes, terminal or diff".into());
            }
            core.vault.set_context(&room, &kind, &content).map_err(err)?;
            let _ = core.vault.export_markdown(&room);
            core.emit("context", json!({"room": room, "kind": kind}));
            Ok(Value::Null)
        }
        "refresh_git" => {
            let room = req_str(&args, &["room"])?;
            let ws = room_workspace(core, &room)?;
            let (branch, diff) = context::capture_git(Path::new(&ws));
            core.vault.set_context(&room, "diff", &diff).map_err(err)?;
            core.vault.ensure_room_only(&ws, &branch).map_err(err)?;
            core.emit("context", json!({"room": room, "kind": "diff"}));
            Ok(Value::Null)
        }
        "set_allow_edits" => {
            let room = req_str(&args, &["room"])?;
            let allow = opt_bool(&args, &["allow"]).unwrap_or(false);
            core.vault.set_allow_edits(&room, allow).map_err(err)?;
            core.emit("room", json!({"id": room}));
            Ok(Value::Null)
        }
        "search" => {
            let query = req_str(&args, &["query"])?;
            Ok(json!(core.vault.search(&query).map_err(err)?))
        }
        "vault_files" => {
            let dir = config::threads_dir();
            let mut out = vec![];
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.extension().map(|x| x == "md").unwrap_or(false) {
                        let meta = e.metadata().map_err(err)?;
                        out.push(json!({
                            "filename": p.file_name().unwrap().to_string_lossy(),
                            "diskPath": p.to_string_lossy(),
                            "sizeBytes": meta.len(),
                            "content": std::fs::read_to_string(&p).unwrap_or_default(),
                        }));
                    }
                }
            }
            Ok(json!(out))
        }
        "save_vault_file" => {
            let filename = req_str(&args, &["filename"])?;
            let content = req_str(&args, &["content"])?;
            let name = Path::new(&filename).file_name().ok_or("bad filename")?.to_os_string();
            let path = config::threads_dir().join(name);
            if path.extension().map(|x| x != "md").unwrap_or(true) {
                return Err("only .md files can be saved".into());
            }
            vault::atomic_write(&path, &content).map_err(err)?;
            Ok(Value::Null)
        }
        "mcp_rpc" => {
            let request = args.get("request").cloned().unwrap_or(Value::Null);
            let cwd = opt_str(&args, &["cwd"]).unwrap_or_else(|| config::home().to_string_lossy().to_string());
            Ok(mcp::handle(core, &user_ctx(&cwd), request).await.unwrap_or(Value::Null))
        }
        "grok_webhook_status" => {
            let agent = bot_id(opt_str(&args, &["agent"]));
            Ok(webhook::status(&core.vault, &agent))
        }
        "grok_webhook_save" => {
            let agent = bot_id(opt_str(&args, &["agent"]));
            let url = req_str(&args, &["url"])?;
            let key = req_str(&args, &["key"])?;
            let v = core.vault.clone();
            tokio::task::spawn_blocking(move || {
                webhook::save(&v, &agent, &url, &key).map_err(err)?;
                Ok::<Value, String>(webhook::status(&v, &agent))
            })
            .await
            .map_err(err)?
        }
        "grok_webhook_clear" => {
            let agent = bot_id(opt_str(&args, &["agent"]));
            let v = core.vault.clone();
            tokio::task::spawn_blocking(move || {
                webhook::clear(&v, &agent).map_err(err)?;
                Ok::<Value, String>(webhook::status(&v, &agent))
            })
            .await
            .map_err(err)?
        }
        "grok_webhook_test" => {
            let agent = bot_id(opt_str(&args, &["agent"]));
            let v = core.vault.clone();
            let (url, key) = tokio::task::spawn_blocking(move || webhook::load(&v, &agent).map_err(err))
                .await
                .map_err(err)??;
            let run = webhook::post(&url, &key, "MeshBot webhook test. No action is needed; you can end this run.")
                .await
                .map_err(err)?;
            Ok(json!(run.map(|r| format!("Webhook accepted (run {r})")).unwrap_or_else(|| "Webhook accepted".into())))
        }
        "add_profile" => {
            let family = req_str(&args, &["family"])?;
            let name = req_str(&args, &["name"])?;
            let connection_method = opt_str(&args, &["connectionMethod", "connection_method"]);
            let id = core
                .vault
                .add_profile(&family, &name, connection_method.as_deref())
                .map_err(err)?;
            core.emit("provider_connected", json!({"id": id}));
            Ok(json!(id))
        }
        "remove_profile" => {
            let id = req_str(&args, &["id"])?;
            let v = core.vault.clone();
            let c = core.clone();
            let g = gw.cloned();
            let is_remote = crate::providers::remote_access(&id);
            tokio::task::spawn_blocking(move || {
                let removed = v.remove_profile(&id).map_err(err)?;
                let _ = crate::auth::clear_profile_auth(&v, &id);
                if is_remote {
                    let _ = webhook::forget(&v, &id, &removed);
                    if let Some(gw) = g {
                        let _ = gw.forget(&id, &removed);
                    }
                }
                c.emit("provider_connected", json!({"id": id}));
                Ok::<(), String>(())
            })
            .await
            .map_err(err)??;
            Ok(Value::Null)
        }
        "set_family_connection" => {
            let family = req_str(&args, &["family"])?;
            let method = req_str(&args, &["method"])?;
            crate::providers::set_family_connection_method(&core.vault, &family, &method).map_err(err)?;
            core.emit("provider_connected", json!({"id": family}));
            Ok(Value::Null)
        }
        "set_family_multi_profile" => {
            let family = req_str(&args, &["family"])?;
            let on = opt_bool(&args, &["on"]).unwrap_or(false);
            crate::providers::set_family_multi_profile(&core.vault, &family, on).map_err(err)?;
            core.emit("provider_connected", json!({"id": family}));
            Ok(Value::Null)
        }
        "get_profile_auth" => {
            let profile_id = req_str(&args, &["profileId", "profile_id"])?;
            crate::auth::auth_status(&core.vault, &profile_id).map_err(err)
        }
        "configure_oauth_client" => {
            let family = req_str(&args, &["family"])?;
            let auth_url = opt_str(&args, &["authUrl", "auth_url"]);
            let token_url = opt_str(&args, &["tokenUrl", "token_url"]);
            let client_id = req_str(&args, &["clientId", "client_id"])?;
            let scopes = opt_str(&args, &["scopes"]);
            crate::auth::configure_oauth_client(
                &core.vault,
                &family,
                auth_url.as_deref(),
                token_url.as_deref(),
                &client_id,
                scopes.as_deref(),
            )
            .map_err(err)
        }
        "start_profile_oauth" => {
            let profile_id = req_str(&args, &["profileId", "profile_id"])?;
            let open_browser = opt_bool(&args, &["openBrowser", "open_browser"]).unwrap_or(true);
            crate::auth::start_pkce_flow(core, &profile_id, open_browser)
                .await
                .map_err(err)
        }
        "save_profile_token" => {
            let profile_id = req_str(&args, &["profileId", "profile_id"])?;
            let access_token = req_str(&args, &["accessToken", "access_token"])?;
            let refresh_token = opt_str(&args, &["refreshToken", "refresh_token"]);
            let expires_at = opt_str(&args, &["expiresAt", "expires_at"]);
            let account_label = opt_str(&args, &["accountLabel", "account_label"]);
            let res = crate::auth::save_oauth_token(
                &core.vault,
                &profile_id,
                &access_token,
                refresh_token.as_deref(),
                expires_at.as_deref(),
                account_label.as_deref(),
            )
            .map_err(err)?;
            core.emit("provider_connected", json!({"id": profile_id}));
            Ok(res)
        }
        "save_profile_api_key" => {
            let profile_id = req_str(&args, &["profileId", "profile_id"])?;
            let api_key = req_str(&args, &["apiKey", "api_key"])?;
            let base_url = opt_str(&args, &["baseUrl", "base_url"]);
            let res = crate::auth::save_api_key(&core.vault, &profile_id, &api_key, base_url.as_deref()).map_err(err)?;
            core.emit("provider_connected", json!({"id": profile_id}));
            Ok(res)
        }
        "clear_profile_auth" => {
            let profile_id = req_str(&args, &["profileId", "profile_id"])?;
            let res = crate::auth::clear_profile_auth(&core.vault, &profile_id).map_err(err)?;
            core.emit("provider_connected", json!({"id": profile_id}));
            Ok(res)
        }
        "add_bot" => {
            let name = req_str(&args, &["name"])?;
            let id = core.vault.add_bot(&name).map_err(err)?;
            core.emit("provider_connected", json!({"id": id}));
            Ok(json!(id))
        }
        "remove_bot" => {
            let id = req_str(&args, &["id"])?;
            let v = core.vault.clone();
            let c = core.clone();
            let g = gw.cloned();
            tokio::task::spawn_blocking(move || {
                let removed = v.remove_bot(&id).map_err(err)?;
                let _ = webhook::forget(&v, &id, &removed);
                if let Some(gw) = g {
                    let _ = gw.forget(&id, &removed);
                }
                c.emit("provider_connected", json!({"id": id}));
                Ok::<(), String>(())
            })
            .await
            .map_err(err)??;
            Ok(Value::Null)
        }
        "set_bot_can_ask" => {
            let id = req_str(&args, &["id"])?;
            let on = opt_bool(&args, &["on"]).unwrap_or(false);
            core.vault.set_can_ask(&id, on).map_err(err)?;
            core.emit("provider_connected", json!({"id": id}));
            Ok(Value::Null)
        }
        "rename_agent" => {
            let id = req_str(&args, &["id"])?;
            let name = req_str(&args, &["name"])?;
            let description = opt_str(&args, &["description"]);
            core.rename_agent(&id, &name, "user").map_err(err)?;
            if description.is_some() {
                let n = core.vault.agent_name(&id);
                core.vault.set_profile(&id, &n, description.as_deref()).map_err(err)?;
            }
            Ok(Value::Null)
        }
        "sync_status" => Ok(sync::status(&core.vault)),
        "sync_connect" => {
            let remote = req_str(&args, &["remote"])?;
            let include_diffs = opt_bool(&args, &["includeDiffs", "include_diffs"]).unwrap_or(false);
            let auto = opt_bool(&args, &["auto"]).unwrap_or(true);
            sync::connect(&core.vault, &remote, include_diffs, auto).await.map_err(err)?;
            let report = sync::sync_now(&core.vault).await.map_err(err)?;
            core.emit("room", json!({"sync": true}));
            Ok(json!({"status": sync::status(&core.vault), "report": report}))
        }
        "sync_now" => {
            let report = sync::sync_now(&core.vault).await.map_err(err)?;
            core.emit("room", json!({"sync": true}));
            Ok(json!({"status": sync::status(&core.vault), "report": report}))
        }
        "sync_set_options" => {
            let include_diffs = opt_bool(&args, &["includeDiffs", "include_diffs"]).unwrap_or(false);
            let auto = opt_bool(&args, &["auto"]).unwrap_or(true);
            sync::set_options(&core.vault, include_diffs, auto).map_err(err)?;
            Ok(sync::status(&core.vault))
        }
        "sync_disconnect" => sync::disconnect(&core.vault).map_err(err),
        "gateway_status" => Ok(gw.map(|g| g.status()).unwrap_or_else(|| json!({"state": "stopped"}))),
        "gateway_start" => {
            let g = gw.ok_or("gateway unavailable")?;
            g.start().await.map_err(err)?;
            Ok(g.status())
        }
        "gateway_stop" => {
            let g = gw.ok_or("gateway unavailable")?;
            g.stop().await;
            Ok(g.status())
        }
        "gateway_set_provider" => {
            let g = gw.ok_or("gateway unavailable")?;
            let provider = req_str(&args, &["provider"])?;
            let ngrok_domain = opt_str(&args, &["ngrokDomain", "ngrok_domain"]);
            g.set_provider(&provider, ngrok_domain.as_deref()).map_err(err)?;
            Ok(g.status())
        }
        "tunnel_cf_login" => {
            let g = gw.ok_or("gateway unavailable")?;
            g.cf_login().await.map_err(err)?;
            Ok(g.status())
        }
        "tunnel_reauth" => {
            let g = gw.ok_or("gateway unavailable")?;
            let authtoken = opt_str(&args, &["authtoken"]);
            g.reauth(authtoken.as_deref()).await.map_err(err)?;
            Ok(g.status())
        }
        "tunnel_upgrade_cloudflared" => {
            let g = gw.ok_or("gateway unavailable")?;
            g.upgrade_cloudflared().await.map_err(err)?;
            Ok(g.status())
        }
        "tunnel_cf_create" => {
            let g = gw.ok_or("gateway unavailable")?;
            let hostname = req_str(&args, &["hostname"])?;
            g.cf_create(&hostname).await.map_err(err)?;
            g.stop().await;
            g.start().await.map_err(err)?;
            Ok(g.status())
        }
        "tunnel_cf_switch_domain" => {
            let g = gw.ok_or("gateway unavailable")?;
            g.cf_switch_domain().await.map_err(err)?;
            Ok(g.status())
        }
        "tunnel_cf_start_over" => {
            let g = gw.ok_or("gateway unavailable")?;
            g.cf_start_over().await.map_err(err)?;
            Ok(g.status())
        }
        "tunnel_restore" => {
            let g = gw.ok_or("gateway unavailable")?;
            Ok(json!(g.restore_last_good().map_err(err)?))
        }
        "tunnel_keep_temporary" => {
            let g = gw.ok_or("gateway unavailable")?;
            g.dismiss_lost().map_err(err)?;
            Ok(g.status())
        }
        "tunnel_verify" => {
            let g = gw.ok_or("gateway unavailable")?;
            Ok(json!(g.verify().await.map_err(err)?))
        }
        "tunnel_cf_token" => {
            let g = gw.ok_or("gateway unavailable")?.clone();
            let token = req_str(&args, &["token"])?;
            let hostname = req_str(&args, &["hostname"])?;
            tokio::task::spawn_blocking(move || g.cf_use_token(&token, &hostname).map_err(err))
                .await
                .map_err(err)??;
            Ok(gw.map(|g| g.status()).unwrap_or(Value::Null))
        }
        "tunnel_cf_reset" => {
            let g = gw.ok_or("gateway unavailable")?;
            g.cf_reset().map_err(err)?;
            Ok(g.status())
        }
        "tunnel_ngrok_setup" => {
            let g = gw.ok_or("gateway unavailable")?.clone();
            let authtoken = opt_str(&args, &["authtoken"]);
            let domain = opt_str(&args, &["domain"]);
            tokio::task::spawn_blocking(move || g.ngrok_setup(authtoken.as_deref(), domain.as_deref()).map_err(err))
                .await
                .map_err(err)??;
            Ok(gw.map(|g| g.status()).unwrap_or(Value::Null))
        }
        "tunnel_set_autostart" => {
            let g = gw.ok_or("gateway unavailable")?;
            let on = opt_bool(&args, &["on"]).unwrap_or(false);
            g.set_autostart(on).map_err(err)?;
            Ok(g.status())
        }
        "gateway_port_holder" => {
            tokio::task::spawn_blocking(|| json!(crate::gateway::port_holder()))
                .await
                .map_err(err)
        }
        "gateway_take_over_port" => {
            let g = gw.ok_or("gateway unavailable")?;
            Ok(json!(g.take_over_port().await.map_err(err)?))
        }
        "gateway_reveal" => {
            let g = gw.ok_or("gateway unavailable")?.clone();
            let agent = bot_id(opt_str(&args, &["agent"]));
            let url = g.status()["mcpUrl"].clone();
            tokio::task::spawn_blocking(move || {
                let token = g.token(&agent).map_err(err)?;
                Ok::<Value, String>(json!({"token": token, "mcpUrl": url}))
            })
            .await
            .map_err(err)?
        }
        "gateway_rotate_token" => {
            let g = gw.ok_or("gateway unavailable")?.clone();
            let agent = bot_id(opt_str(&args, &["agent"]));
            let url = g.status()["mcpUrl"].clone();
            let r = tokio::task::spawn_blocking(move || {
                let token = g.rotate_token(&agent).map_err(err)?;
                Ok::<Value, String>(json!({"token": token, "mcpUrl": url}))
            })
            .await
            .map_err(err)??;
            Ok(r)
        }
        "owner_token_status" => {
            let g = gw.ok_or("gateway unavailable")?;
            let tok = g.owner_token().map_err(err)?;
            let tail = if tok.len() >= 6 { &tok[tok.len() - 6..] } else { &tok };
            Ok(json!({
                "configured": true,
                "hint": format!("…{tail}"),
                "webEnabled": crate::web_assets::web_ui_enabled(),
                "hasWebBundle": crate::web_assets::has_web_bundle(),
            }))
        }
        "rotate_owner_token" => {
            let g = gw.ok_or("gateway unavailable")?;
            let tok = g.rotate_owner_token().map_err(err)?;
            Ok(json!({ "token": tok }))
        }
        "app_version" => Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "autoCheck": false,
            "mode": "web"
        })),
        "list_routines" => {
            let bot_id = opt_str(&args, &["botId", "bot_id"]);
            let list = core.vault.list_routines(bot_id.as_deref()).map_err(err)?;
            serde_json::to_value(list).map_err(err)
        }
        "create_routine" => {
            let payload = args.get("payload").cloned().unwrap_or_else(|| args.clone());
            let created = core.vault.create_routine(&payload).map_err(err)?;
            core.emit("routine", json!({"action": "created", "id": created.id}));
            serde_json::to_value(created).map_err(err)
        }
        "update_routine" => {
            let id = req_str(&args, &["id"])?;
            let patch = args.get("patch").cloned().unwrap_or_else(|| args.clone());
            let updated = core.vault.update_routine(&id, &patch).map_err(err)?;
            core.emit("routine", json!({"action": "updated", "id": updated.id}));
            serde_json::to_value(updated).map_err(err)
        }
        "delete_routine" => {
            let id = req_str(&args, &["id"])?;
            let ok = core.vault.delete_routine(&id).map_err(err)?;
            if ok {
                core.emit("routine", json!({"action": "deleted", "id": id}));
            }
            Ok(json!(ok))
        }
        "trigger_routine" => {
            let id = req_str(&args, &["id"])?;
            let payload_summary = opt_str(&args, &["payloadSummary", "payload_summary"]);
            let routine = core
                .vault
                .get_routine(&id)
                .map_err(err)?
                .ok_or_else(|| format!("unknown routine '{id}'"))?;
            let occ_id = format!("manual:{}:{}", id, uuid::Uuid::new_v4().simple());
            match crate::routines::enqueue_occurrence(
                core,
                &routine,
                &occ_id,
                "manual",
                payload_summary.as_deref(),
                0,
            )
            .map_err(err)?
            {
                crate::routines::DispatchOutcome::Started { run_id, ticket_id, occurrence_id } => {
                    Ok(json!({"status": "started", "runId": run_id, "ticketId": ticket_id, "occurrenceId": occurrence_id}))
                }
                crate::routines::DispatchOutcome::Duplicate { occurrence_id } => {
                    Ok(json!({"status": "duplicate", "occurrenceId": occurrence_id}))
                }
                crate::routines::DispatchOutcome::ChainLimitReached { hop } => {
                    Ok(json!({"status": "chain_limit_reached", "hop": hop}))
                }
            }
        }
        "list_routine_runs" => {
            let routine_id = opt_str(&args, &["routineId", "routine_id"]);
            let limit = opt_u64(&args, &["limit"]).unwrap_or(30) as usize;
            let runs = core.vault.list_routine_runs(routine_id.as_deref(), limit).map_err(err)?;
            serde_json::to_value(runs).map_err(err)
        }
        "get_sys_monitor" => {
            let snap = tokio::task::spawn_blocking(crate::sysmon::sample)
                .await
                .map_err(err)?;
            serde_json::to_value(snap).map_err(err)
        }
        "list_browser_profiles" => {
            let list = core.vault.list_browser_profiles().map_err(err)?;
            serde_json::to_value(list).map_err(err)
        }
        "create_browser_profile" => {
            let payload = args.get("payload").cloned().unwrap_or_else(|| args.clone());
            let created = core.vault.create_browser_profile(&payload).map_err(err)?;
            core.emit("browser", json!({"action": "profile_created", "id": created.id}));
            serde_json::to_value(created).map_err(err)
        }
        "update_browser_profile" => {
            let id = req_str(&args, &["id"])?;
            let patch = args.get("patch").cloned().unwrap_or_else(|| args.clone());
            let updated = core.vault.update_browser_profile(&id, &patch).map_err(err)?;
            core.emit("browser", json!({"action": "profile_updated", "id": updated.id}));
            serde_json::to_value(updated).map_err(err)
        }
        "delete_browser_profile" => {
            let id = req_str(&args, &["id"])?;
            let ok = core.vault.delete_browser_profile(&id).map_err(err)?;
            if ok {
                core.emit("browser", json!({"action": "profile_deleted", "id": id}));
            }
            Ok(json!(ok))
        }
        "browser_status" => serde_json::to_value(crate::browser::status()).map_err(err),
        "browser_frame" => {
            let refresh = opt_bool(&args, &["refresh"]).unwrap_or(false);
            if refresh && crate::browser::status().running {
                crate::browser::capture_frame(Some(core)).await.map_err(err)
            } else {
                Ok(crate::browser::latest_frame())
            }
        }
        "browser_takeover" => {
            let viewer_id = opt_str(&args, &["viewerId", "viewer_id"]).unwrap_or_else(|| "owner".into());
            let st = crate::browser::take_over(Some(core), &viewer_id);
            serde_json::to_value(st).map_err(err)
        }
        "browser_handback" => {
            let viewer_id = opt_str(&args, &["viewerId", "viewer_id"]).unwrap_or_else(|| "owner".into());
            let force_epoch = opt_u64(&args, &["forceEpoch", "force_epoch"]);
            let st = crate::browser::hand_back(Some(core), &viewer_id, force_epoch).map_err(err)?;
            serde_json::to_value(st).map_err(err)
        }
        "browser_navigate" => {
            let url = req_str(&args, &["url"])?;
            let pid = opt_str(&args, &["profileId", "profile_id"]).unwrap_or_else(|| "bp_research".into());
            let profile = core
                .vault
                .get_browser_profile(&pid)
                .map_err(err)?
                .ok_or_else(|| format!("unknown browser profile '{pid}'"))?;
            crate::browser::navigate(core, &profile, "user", &url).await.map_err(err)
        }
        "browser_input" => {
            let kind = req_str(&args, &["kind"])?;
            let x = args.get("x").and_then(|v| v.as_f64());
            let y = args.get("y").and_then(|v| v.as_f64());
            let text = opt_str(&args, &["text"]);
            let key = opt_str(&args, &["key"]);
            crate::browser::dispatch_input(core, None, "user", &kind, x, y, text.as_deref(), key.as_deref())
                .await
                .map_err(err)
        }
        "browser_close" => serde_json::to_value(crate::browser::close_browser(Some(core))).map_err(err),
        other => Err(format!("unknown RPC command '{other}'")),
    }
}
