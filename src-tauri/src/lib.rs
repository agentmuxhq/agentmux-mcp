use agentmux_core::gateway::Gateway;
use agentmux_core::{config, connectors, context, daemon, mcp, sync, vault, webhook, CallerCtx, Core};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, Manager, State, WindowEvent};
use tauri_plugin_updater::UpdaterExt;

mod tray;

pub(crate) struct AppState {
    pub(crate) core: Arc<Core>,
    pub(crate) gateway: Arc<Gateway>,
    pub(crate) daemon: Arc<Mutex<String>>,
    /// Tunnel status from the AgentMux process that owns the socket, while this app stands by ("external").
    pub(crate) remote_tunnel: Arc<Mutex<Option<Value>>>,
    switch: Arc<daemon::Switch>,
    /// Newest version GitHub offered, if it is newer than this one.
    pub(crate) update: Arc<Mutex<Option<String>>>,
    /// What the tray menu currently shows, so it is only rebuilt on change.
    tray_sig: Mutex<Option<Vec<tray::E>>>,
}

/// Turn AgentMux on or off: the daemon, the HTTP gateway and the tunnel go together.
pub(crate) async fn power(app: &tauri::AppHandle, on: bool) -> Result<String, String> {
    let st = app.state::<AppState>();
    if on {
        let status = match st.switch.start().await {
            Ok(()) => "embedded".to_string(),
            Err(e) if e.to_string().contains("already running") => "external".to_string(),
            Err(e) => format!("error: {e}"),
        };
        *st.daemon.lock().unwrap() = status.clone();
        st.gateway.set_paused(false);
        if st.gateway.autostart() && st.gateway.permanent() && !matches!(st.gateway.status()["state"].as_str(), Some("running") | Some("starting")) {
            let _ = st.gateway.start().await;
        }
        st.core.emit("daemon", json!({"on": true}));
        tray::refresh(app);
        Ok(status)
    } else {
        st.switch.stop().await;
        st.gateway.set_paused(true);
        st.gateway.stop().await;
        *st.daemon.lock().unwrap() = "off".into();
        st.core.emit("daemon", json!({"on": false}));
        tray::refresh(app);
        Ok("off".into())
    }
}

#[tauri::command]
async fn set_daemon(app: tauri::AppHandle, on: bool) -> Result<String, String> {
    power(&app, on).await
}

/// While another AgentMux process owns the socket (the login service), it also owns the HTTP port
/// and the tunnel, so tunnel actions go to it over the control channel instead of this process.
pub(crate) fn external(st: &AppState) -> bool {
    st.daemon.lock().unwrap().as_str() == "external"
}

/// The tunnel status to show: the owning process's when external, else this app's.
pub(crate) fn tunnel_status(st: &AppState) -> Value {
    if external(st) {
        if let Some(mut v) = st.remote_tunnel.lock().unwrap().clone() {
            v["remote"] = json!(true);
            return v;
        }
    }
    st.gateway.status()
}

/// Run a tunnel command here, or in the owning process when external.
pub(crate) async fn tunnel_cmd(st: &AppState, cmd: &str) -> Result<Value, String> {
    if external(st) {
        let r = daemon::control_request(cmd).await.map_err(err)?;
        if cmd != "tunnel.verify" && cmd != "tunnel.restore" {
            *st.remote_tunnel.lock().unwrap() = Some(r.clone());
            st.core.emit("tunnel", tunnel_status(st));
        }
        return Ok(r);
    }
    let gw = st.gateway.clone();
    match cmd {
        "tunnel.start" => gw.start().await.map_err(err)?,
        "tunnel.stop" => gw.stop().await,
        "tunnel.verify" => return gw.verify().await.map(|m| json!(m)).map_err(err),
        "tunnel.restore" => return gw.restore_last_good().map(|h| json!(h)).map_err(err),
        "tunnel.dismiss_lost" => gw.dismiss_lost().map_err(err)?,
        "tunnel.reauth" => {
            gw.reauth(None).await.map_err(err)?;
        }
        _ => {}
    }
    Ok(gw.status())
}

fn err<T: std::fmt::Display>(e: T) -> String {
    e.to_string()
}

fn user_ctx(cwd: &str) -> CallerCtx {
    CallerCtx { agent: "user".into(), cwd: cwd.to_string(), hop: 0, parent: None }
}

fn room_workspace(core: &Core, room: &str) -> Result<String, String> {
    let r = core.vault.room(room).map_err(err)?.ok_or_else(|| format!("unknown room {room}"))?;
    Ok(r["workspacePath"].as_str().unwrap_or(".").to_string())
}

/// Cheap snapshot polled by the UI: daemon status, providers, rooms.
#[tauri::command]
fn get_overview(state: State<'_, AppState>) -> Result<Value, String> {
    let core = &state.core;
    let mut rooms = vec![];
    for id in core.vault.room_ids().map_err(err)? {
        if let Some(r) = core.vault.room(&id).map_err(err)? {
            rooms.push(r);
        }
    }
    Ok(json!({
        "daemon": state.daemon.lock().unwrap().clone(),
        "socket": config::socket_path().to_string_lossy(),
        "home": config::home().to_string_lossy(),
        "providers": core.vault.providers().map_err(err)?,
        "bots": core.vault.list_bots().map_err(err)?,
        "catalog": agentmux_core::providers::catalog(),
        "rooms": rooms,
    }))
}

/// Per-provider app/CLI detection and registration state. Shells out, so it is on-demand only.
#[tauri::command]
async fn detect_providers() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let v: Vec<Value> = agentmux_core::providers::all().iter().map(|p| agentmux_core::providers::describe(p.as_ref())).collect();
        json!(v)
    })
    .await
    .map_err(err)
}

#[tauri::command]
async fn connect_provider(id: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || connectors::install(&id).map_err(err)).await.map_err(err)?
}

#[tauri::command]
async fn set_provider_option(id: String, name: String, on: bool) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || connectors::set_option(&id, &name, on).map_err(err)).await.map_err(err)?
}

#[tauri::command]
async fn disconnect_provider(state: State<'_, AppState>, id: String) -> Result<String, String> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let msg = connectors::uninstall(&id).map_err(err)?;
        let _ = core.vault.clear_connection(&id);
        core.emit("provider_connected", json!({"id": id}));
        Ok(msg)
    })
    .await
    .map_err(err)?
}

#[tauri::command]
fn get_messages(state: State<'_, AppState>, session_id: String) -> Result<Value, String> {
    let v = &state.core.vault;
    let mut msgs = v.messages(&session_id).map_err(err)?;
    for m in msgs.iter_mut() {
        let atts = agentmux_core::media::list_for_message(v, m["id"].as_str().unwrap_or("")).unwrap_or_default();
        if !atts.is_empty() {
            m["attachments"] = json!(atts);
        }
    }
    Ok(json!(msgs))
}

/// Store files picked in the composer (`{data: base64, name, mime}` or `{path}`), returning their
/// ids and the line describing them for the message text.
fn store_ui_attachments(core: &Core, attachments: &Option<Vec<Value>>) -> Result<(Vec<String>, String), String> {
    let Some(list) = attachments.as_ref().filter(|l| !l.is_empty()) else { return Ok((vec![], String::new())) };
    let saved: Vec<Value> = list.iter().map(|a| agentmux_core::media::save(&core.vault, "", "", a, true)).collect::<anyhow::Result<_>>().map_err(err)?;
    Ok((saved.iter().filter_map(|x| x["id"].as_str().map(String::from)).collect(), agentmux_core::media::describe(&saved)))
}

/// Send a message as the human user to an agent; the reply arrives as a `mux://event`.
#[tauri::command]
async fn send_message(
    state: State<'_, AppState>,
    room: String,
    session: Option<String>,
    to: String,
    text: String,
    then: Option<String>,
    attachments: Option<Vec<Value>>,
    model: Option<String>,
    plan_mode: Option<bool>,
) -> Result<String, String> {
    let ws = room_workspace(&state.core, &room)?;
    let then = then.filter(|t| !t.is_empty() && t != "none");
    let (ids, desc) = store_ui_attachments(&state.core, &attachments)?;
    let text = if desc.is_empty() { text } else { format!("{text}\n{desc}") };
    let model = model.filter(|m| !m.trim().is_empty());
    state.core.preflight_ping(&to, true, session.as_deref()).await.map_err(err)?;
    let opts = agentmux_core::AskOpts {
        attachments: ids,
        model,
        profile_confirmed: true,
        plan_mode: plan_mode.unwrap_or(false),
        ..Default::default()
    };
    // The UI sends into the session you're looking at.
    state.core.start_ticket_with(&user_ctx(&ws), Some(&room), session.as_deref(), &to, &text, then, &opts).map_err(err)
}

#[tauri::command]
async fn check_provider_health(
    state: State<'_, AppState>,
    agent: Option<String>,
    refresh: Option<bool>,
) -> Result<Value, String> {
    let force = refresh.unwrap_or(false);
    if let Some(id) = agent.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let target_prov = state
            .core
            .vault
            .resolve_bot(id)
            .ok()
            .flatten()
            .map(|b| b.primary_provider)
            .unwrap_or_else(|| id.to_string());
        let mut one = agentmux_core::providers::ping_health(&state.core.vault, &target_prov, force)
            .await
            .map_err(err)?;
        one.agent = id.to_string();
        let _ = state.core.emit("health", serde_json::to_value(&one).unwrap_or(Value::Null));
        serde_json::to_value(vec![one]).map_err(err)
    } else {
        let all = agentmux_core::providers::ping_all_health(&state.core.vault, force)
            .await
            .map_err(err)?;
        serde_json::to_value(all).map_err(err)
    }
}

#[tauri::command]
fn cancel_ticket(state: State<'_, AppState>, ticket_id: String) -> Result<bool, String> {
    state.core.cancel_ticket(&ticket_id).map_err(err)
}

#[tauri::command]
fn save_ui_state(
    state: State<'_, AppState>,
    message_id: String,
    block_index: i64,
    form_state: Value,
    status: String,
    action_ticket_id: Option<String>,
    result_note: Option<String>,
) -> Result<Value, String> {
    let saved = state
        .core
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
    state.core.emit("ui_state", saved.clone());
    Ok(saved)
}

#[tauri::command]
async fn list_agent_models(state: State<'_, AppState>, agent: String) -> Result<Value, String> {
    let resolved = state
        .core
        .vault
        .resolve_bot(&agent)
        .ok()
        .flatten()
        .map(|b| b.primary_provider)
        .unwrap_or_else(|| agent.clone());
    tokio::task::spawn_blocking(move || {
        let mut v = agentmux_core::providers::list_models(&resolved);
        if v.is_object() {
            v["agent"] = json!(agent);
        }
        v
    })
    .await
    .map_err(err)
}

#[tauri::command]
fn list_bots(state: State<'_, AppState>) -> Result<Value, String> {
    let bots = state.core.vault.list_bots().map_err(err)?;
    serde_json::to_value(bots).map_err(err)
}

#[tauri::command]
fn get_bot(state: State<'_, AppState>, id: String) -> Result<Value, String> {
    let bot = state.core.vault.get_bot(&id).map_err(err)?;
    serde_json::to_value(bot).map_err(err)
}

#[tauri::command]
fn create_bot(state: State<'_, AppState>, payload: Value) -> Result<Value, String> {
    let bot = state.core.vault.create_bot(&payload).map_err(err)?;
    state.core.emit("bot", json!({"action": "created", "id": bot.id}));
    serde_json::to_value(bot).map_err(err)
}

#[tauri::command]
fn update_bot(state: State<'_, AppState>, id: String, patch: Value) -> Result<Value, String> {
    let bot = state.core.vault.update_bot(&id, &patch).map_err(err)?;
    state.core.emit("bot", json!({"action": "updated", "id": bot.id}));
    serde_json::to_value(bot).map_err(err)
}

#[tauri::command]
fn delete_bot(state: State<'_, AppState>, id: String) -> Result<bool, String> {
    let ok = state.core.vault.delete_bot(&id).map_err(err)?;
    if ok {
        state.core.emit("bot", json!({"action": "deleted", "id": id}));
    }
    Ok(ok)
}

#[tauri::command]
fn duplicate_bot(state: State<'_, AppState>, id: String, name: Option<String>) -> Result<Value, String> {
    let bot = state.core.vault.duplicate_bot(&id, name.as_deref()).map_err(err)?;
    state.core.emit("bot", json!({"action": "created", "id": bot.id}));
    serde_json::to_value(bot).map_err(err)
}

#[tauri::command]
fn get_bot_files(state: State<'_, AppState>, id: String) -> Result<Value, String> {
    let bot = state
        .core
        .vault
        .get_bot(&id)
        .map_err(err)?
        .ok_or_else(|| format!("unknown bot '{id}'"))?;
    let files = agentmux_core::bots::ensure_bot_files(&bot).map_err(err)?;
    serde_json::to_value(files).map_err(err)
}

#[tauri::command]
fn save_bot_files(
    state: State<'_, AppState>,
    id: String,
    soul_md: Option<String>,
    rules_md: Option<String>,
    memory_md: Option<String>,
) -> Result<Value, String> {
    let bot = state
        .core
        .vault
        .get_bot(&id)
        .map_err(err)?
        .ok_or_else(|| format!("unknown bot '{id}'"))?;
    let files = agentmux_core::bots::save_bot_files(
        &state.core.vault,
        &bot,
        soul_md.as_deref(),
        rules_md.as_deref(),
        memory_md.as_deref(),
    )
    .map_err(err)?;
    state.core.emit("bot", json!({"action": "files_updated", "id": id}));
    serde_json::to_value(files).map_err(err)
}

#[tauri::command]
async fn compress_bot_memory(state: State<'_, AppState>, id: String) -> Result<Value, String> {
    let bot = state
        .core
        .vault
        .get_bot(&id)
        .map_err(err)?
        .ok_or_else(|| format!("unknown bot '{id}'"))?;
    let res = agentmux_core::harness::compress_bot_memory(&state.core.vault, &bot)
        .await
        .map_err(err)?;
    state.core.emit("bot", json!({"action": "memory_compressed", "id": id}));
    Ok(res)
}

#[tauri::command]
async fn get_provider_usage(
    state: State<'_, AppState>,
    agent: Option<String>,
    refresh: Option<bool>,
) -> Result<Value, String> {
    let force = refresh.unwrap_or(false);
    if let Some(id) = agent.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let one = agentmux_core::providers::get_usage(&state.core.vault, id, force)
            .await
            .map_err(err)?;
        serde_json::to_value(vec![one]).map_err(err)
    } else {
        let all = agentmux_core::providers::get_all_usage(&state.core.vault, force)
            .await
            .map_err(err)?;
        serde_json::to_value(all).map_err(err)
    }
}

/// Ask everyone in the thread at once (a group message). Returns the tickets started.
#[tauri::command]
async fn ask_all(state: State<'_, AppState>, room: String, session: String, text: String, attachments: Option<Vec<Value>>) -> Result<Value, String> {
    let ws = room_workspace(&state.core, &room)?;
    let members = state.core.vault.session_members(&session).map_err(err)?;
    if members.is_empty() {
        return Err("nobody is in this thread yet: ask an agent first".into());
    }
    let (ids, desc) = store_ui_attachments(&state.core, &attachments)?;
    let text = if desc.is_empty() { text } else { format!("{text}\n{desc}") };
    let mut out = vec![];
    for (i, m) in members.iter().enumerate() {
        if let Err(e) = state.core.preflight_ping(m, true, Some(&session)).await {
            tracing::warn!("skipping @{m} in ask_all: {e}");
            continue;
        }
        let opts = agentmux_core::AskOpts { attachments: if i == 0 { ids.clone() } else { vec![] }, profile_confirmed: true, ..Default::default() };
        match state.core.start_ticket_with(&user_ctx(&ws), Some(&room), Some(&session), m, &text, None, &opts) {
            Ok(t) => out.push(json!({"to": m, "ticket": t})),
            Err(e) => out.push(json!({"to": m, "error": e.to_string()})),
        }
    }
    Ok(json!(out))
}

#[tauri::command]
fn get_app_setting(state: State<'_, AppState>, key: String) -> Result<Option<String>, String> {
    if !config::is_mutable_setting(&key) {
        return Err(format!("'{key}' isn't a UI setting"));
    }
    state.core.vault.setting(&key).map_err(err)
}

#[tauri::command]
fn set_app_setting(state: State<'_, AppState>, key: String, value: String) -> Result<(), String> {
    if !config::is_mutable_setting(&key) {
        return Err(format!("'{key}' isn't a UI setting"));
    }
    state.core.vault.set_setting(&key, &value).map_err(err)
}

#[tauri::command]
fn get_all_settings(state: State<'_, AppState>) -> Result<Value, String> {
    let mut map = serde_json::Map::new();
    for k in config::UI_SETTINGS {
        map.insert((*k).to_string(), json!(state.core.vault.setting(k).map_err(err)?));
    }
    for p in agentmux_core::providers::all() {
        let id = p.info().id;
        if p.caps().wake == "cli" {
            for kind in ["plan", "execute"] {
                let k = format!("model.{id}.{kind}");
                if let Some(v) = state.core.vault.setting(&k).map_err(err)? {
                    map.insert(k, json!(v));
                }
            }
        }
    }
    Ok(Value::Object(map))
}

#[tauri::command]
fn get_system_status(state: State<'_, AppState>) -> Result<Value, String> {
    let mut snap = state.core.vault.system_snapshot(None).map_err(err)?;
    snap["providers"] = json!(state.core.vault.providers().map_err(err)?);
    snap["engines"] = agentmux_core::engines::status(&state.core.vault);
    snap["wakeTimeoutSecs"] = json!(config::wake_timeout_secs());
    snap["maxHops"] = json!(config::MAX_HOPS);
    Ok(snap)
}

#[tauri::command]
fn get_recent_activity(
    state: State<'_, AppState>,
    agent: Option<String>,
    session: Option<String>,
    limit: Option<usize>,
) -> Result<Value, String> {
    let lim = limit.unwrap_or(30).clamp(1, 100);
    let ag = agent.as_deref().filter(|s| !s.trim().is_empty());
    let se = session.as_deref().filter(|s| !s.trim().is_empty());
    let tool_calls = state.core.vault.recent_tool_calls(lim, ag, se).map_err(err)?;
    let runs = state.core.vault.recent_runs(lim, ag, se).map_err(err)?;
    let decisions = state.core.vault.decisions(lim as i64).map_err(err)?;
    Ok(json!({"toolCalls": tool_calls, "runs": runs, "decisions": decisions}))
}

#[tauri::command]
fn get_memory_status(state: State<'_, AppState>) -> Result<Value, String> {
    let counts = state.core.vault.memory_snapshot(None).map_err(err)?;
    let engines = agentmux_core::engines::status(&state.core.vault);
    let rules = state.core.vault.list_learned_rules(None).map_err(err)?;
    let stats = agentmux_core::router::stats(&state.core.vault).unwrap_or(json!({}));
    Ok(json!({
        "counts": counts,
        "engines": engines,
        "learnedRules": rules,
        "routerStats": stats,
        "contextBudgetBytes": state.core.vault.setting("brief.context_max_bytes").ok().flatten().and_then(|v| v.parse::<usize>().ok()).unwrap_or(agentmux_core::brief::CONTEXT_MAX),
        "deltaBudgetBytes": state.core.vault.setting("brief.delta_max_bytes").ok().flatten().and_then(|v| v.parse::<usize>().ok()).unwrap_or(agentmux_core::brief::DELTA_MAX),
    }))
}

#[tauri::command]
fn list_agent_memories(
    state: State<'_, AppState>,
    agent: Option<String>,
    scope: Option<String>,
    room: Option<String>,
) -> Result<Value, String> {
    let rows = state
        .core
        .vault
        .list_agent_memory(
            agent.as_deref().filter(|s| !s.trim().is_empty()),
            scope.as_deref().filter(|s| !s.trim().is_empty()),
            room.as_deref().filter(|s| !s.trim().is_empty()),
        )
        .map_err(err)?;
    Ok(json!(rows))
}

#[tauri::command]
fn save_agent_memory(
    state: State<'_, AppState>,
    agent: String,
    scope: String,
    room: Option<String>,
    session: Option<String>,
    kind: String,
    key: String,
    content: String,
) -> Result<Value, String> {
    state
        .core
        .vault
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

#[tauri::command]
fn delete_agent_memory(state: State<'_, AppState>, id_or_key: String, agent: Option<String>) -> Result<usize, String> {
    state
        .core
        .vault
        .delete_agent_memory(agent.as_deref().filter(|s| !s.trim().is_empty()), &id_or_key)
        .map_err(err)
}

#[tauri::command]
async fn list_worktrees(state: State<'_, AppState>) -> Result<Value, String> {
    let v = state.core.vault.clone();
    tokio::task::spawn_blocking(move || agentmux_core::worktree::list_all_worktrees(&v))
        .await
        .map_err(err)?
        .map_err(err)
}

#[tauri::command]
async fn prune_worktree(state: State<'_, AppState>, path: String, force: Option<bool>) -> Result<(), String> {
    let v = state.core.vault.clone();
    tokio::task::spawn_blocking(move || agentmux_core::worktree::prune_worktree(&v, &path, force.unwrap_or(false)))
        .await
        .map_err(err)?
        .map_err(err)
}

#[tauri::command]
fn list_learned_rules(state: State<'_, AppState>) -> Result<Value, String> {
    Ok(json!(state.core.vault.list_learned_rules(None).map_err(err)?))
}

#[tauri::command]
fn list_thread_facts(state: State<'_, AppState>, limit: Option<usize>) -> Result<Value, String> {
    Ok(json!(state.core.vault.recent_thread_facts(limit.unwrap_or(30).clamp(1, 100)).map_err(err)?))
}

#[tauri::command]
fn clear_learned_rule(state: State<'_, AppState>, room_id: String, topic: String) -> Result<usize, String> {
    state.core.vault.clear_learned_rule(&room_id, &topic).map_err(err)
}

/// Questions still open, from the vault (the source of truth: another AgentMux process may be
/// the one answering them, and its events don't reach this window).
#[tauri::command]
fn open_tickets(state: State<'_, AppState>) -> Result<Value, String> {
    Ok(json!(state.core.vault.open_tickets().map_err(err)?))
}

/// One ticket's status and answer.
#[tauri::command]
fn ticket_status(state: State<'_, AppState>, id: String) -> Result<Value, String> {
    Ok(state.core.vault.ticket(&id).map_err(err)?.unwrap_or(Value::Null))
}

#[tauri::command]
fn engines_status(state: State<'_, AppState>) -> Value {
    agentmux_core::engines::status(&state.core.vault)
}

#[tauri::command]
fn engines_configure(state: State<'_, AppState>, role: String, cfg: Value) -> Result<Value, String> {
    agentmux_core::engines::configure(&state.core.vault, &role, &cfg).map_err(err)
}

#[tauri::command]
async fn engines_test(state: State<'_, AppState>, role: String) -> Result<String, String> {
    agentmux_core::engines::test(&state.core.vault, &role).await.map_err(err)
}

#[tauri::command]
fn router_stats(state: State<'_, AppState>) -> Result<Value, String> {
    agentmux_core::router::stats(&state.core.vault).map_err(err)
}

#[tauri::command]
fn get_local_router_status(state: State<'_, AppState>) -> Value {
    agentmux_core::local_router::status(&state.core.vault)
}

#[tauri::command]
fn export_router_labels(state: State<'_, AppState>) -> Result<Vec<Value>, String> {
    state.core.vault.export_resolved_route_labels().map_err(err)
}

#[tauri::command]
fn list_thread_plans(state: State<'_, AppState>, session: String) -> Result<Vec<Value>, String> {
    state.core.vault.list_plans(&session).map_err(err)
}

#[tauri::command]
fn get_thread_plan(state: State<'_, AppState>, plan_id: String) -> Result<Option<Value>, String> {
    state.core.vault.get_plan(&plan_id).map_err(err)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn save_thread_plan(
    state: State<'_, AppState>,
    session: String,
    title: String,
    overview: Option<String>,
    body_md: String,
    agent: Option<String>,
    model: Option<String>,
    reasoning_effort: Option<String>,
    params: Option<Value>,
    goals: Option<Vec<String>>,
    todos: Option<Vec<agentmux_core::plans::PlanTodo>>,
    questions: Option<Vec<agentmux_core::plans::PlanQuestion>>,
) -> Result<Value, String> {
    let plan = state
        .core
        .vault
        .save_plan(
            &session,
            &title,
            overview.as_deref().unwrap_or(""),
            &body_md,
            agent.as_deref(),
            model.as_deref(),
            reasoning_effort.as_deref(),
            params.as_ref(),
            &goals.unwrap_or_default(),
            &todos.unwrap_or_default(),
            &questions.unwrap_or_default(),
            "user",
            None,
        )
        .map_err(err)?;
    state.core.emit("plan", json!({
        "sessionId": session,
        "planId": plan["id"],
        "action": "created",
        "needsClarification": plan["status"] == "needs_clarification",
    }));
    Ok(plan)
}

#[tauri::command]
async fn answer_plan_questions(
    state: State<'_, AppState>,
    plan_id: String,
    answers: Vec<Value>,
    refine: Option<bool>,
) -> Result<Value, String> {
    let plan = state.core.vault.get_plan(&plan_id).map_err(err)?.ok_or_else(|| format!("unknown plan '{plan_id}'"))?;
    let room = plan["roomId"].as_str().unwrap_or("");
    let ws = room_workspace(&state.core, room).unwrap_or_default();
    state
        .core
        .answer_plan_questions(&user_ctx(&ws), &plan_id, answers, refine.unwrap_or(true))
        .await
        .map_err(err)
}

#[tauri::command]
fn update_thread_plan(state: State<'_, AppState>, plan_id: String, patch: Value) -> Result<Value, String> {
    let updated = state.core.vault.update_plan(&plan_id, &patch).map_err(err)?;
    state.core.emit("plan", json!({"sessionId": updated["sessionId"], "planId": plan_id, "action": "updated"}));
    Ok(updated)
}

#[tauri::command]
fn delete_thread_plan(state: State<'_, AppState>, plan_id: String) -> Result<bool, String> {
    let existing = state.core.vault.get_plan(&plan_id).map_err(err)?;
    let ok = state.core.vault.delete_plan(&plan_id).map_err(err)?;
    if ok {
        if let Some(sess) = existing.as_ref().and_then(|p| p["sessionId"].as_str()) {
            state.core.emit("plan", json!({"sessionId": sess, "planId": plan_id, "action": "deleted"}));
        }
    }
    Ok(ok)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn execute_thread_plan(
    state: State<'_, AppState>,
    plan_id: String,
    agent: Option<String>,
    model: Option<String>,
    reasoning_effort: Option<String>,
    params: Option<Value>,
    use_worktree: Option<bool>,
    mode: Option<String>,
    wait_s: Option<u64>,
) -> Result<Value, String> {
    let plan = state.core.vault.get_plan(&plan_id).map_err(err)?.ok_or_else(|| format!("unknown plan '{plan_id}'"))?;
    let room = plan["roomId"].as_str().unwrap_or("");
    let ws = room_workspace(&state.core, room).unwrap_or_default();
    let exec_mode = mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| if use_worktree.unwrap_or(false) { "worktree" } else { "review" });
    state
        .core
        .execute_plan_with_mode(
            &user_ctx(&ws),
            &plan_id,
            agent.as_deref(),
            model.as_deref(),
            reasoning_effort.as_deref(),
            params.as_ref(),
            exec_mode,
            wait_s.unwrap_or(0),
        )
        .await
        .map_err(err)
}

#[tauri::command]
fn get_thread_approval(state: State<'_, AppState>, session: String) -> Result<Value, String> {
    Ok(state.core.vault.approval(&session).map_err(err)?.unwrap_or(Value::Null))
}

#[tauri::command]
async fn approve_thread(
    state: State<'_, AppState>,
    thread: String,
    action: String,
    instruction: Option<String>,
    use_worktree: Option<bool>,
) -> Result<Value, String> {
    let sess = state.core.resolve_thread_ref("user", &thread).map_err(err)?;
    let room = state.core.vault.session_room(&sess).map_err(err)?.unwrap_or_default();
    let ws = if room.is_empty() { ".".into() } else { room_workspace(&state.core, &room).unwrap_or_else(|_| ".".into()) };
    state
        .core
        .approve_thread(&user_ctx(&ws), &thread, &action, instruction.as_deref(), use_worktree.unwrap_or(true), None, 0)
        .await
        .map_err(err)
}

#[tauri::command]
async fn get_thread_diff(state: State<'_, AppState>, session: String) -> Result<Value, String> {
    let v = state.core.vault.clone();
    tokio::task::spawn_blocking(move || agentmux_core::worktree::worktree_diff(&v, &session))
        .await
        .map_err(err)?
        .map_err(err)
}

#[tauri::command]
async fn get_thread_file_contents(
    state: State<'_, AppState>,
    session: String,
    repo: String,
    path: String,
) -> Result<Value, String> {
    let v = state.core.vault.clone();
    tokio::task::spawn_blocking(move || agentmux_core::worktree::read_file_pair(&v, &session, &repo, &path))
        .await
        .map_err(err)?
        .map_err(err)
}

#[tauri::command]
async fn review_worktree_file(
    state: State<'_, AppState>,
    session: String,
    repo: String,
    path: String,
    action: String,
) -> Result<Value, String> {
    let core = state.core.clone();
    let sess = session.clone();
    let res = tokio::task::spawn_blocking(move || agentmux_core::worktree::review_file(&core.vault, &sess, &repo, &path, &action))
        .await
        .map_err(err)?
        .map_err(err)?;
    state.core.emit("context", json!({"session": session}));
    Ok(res)
}

#[tauri::command]
async fn review_worktree_hunk(
    state: State<'_, AppState>,
    session: String,
    repo: String,
    path: String,
    hunk_index: usize,
    action: String,
) -> Result<Value, String> {
    let core = state.core.clone();
    let sess = session.clone();
    let res = tokio::task::spawn_blocking(move || agentmux_core::worktree::review_hunk(&core.vault, &sess, &repo, &path, hunk_index, &action))
        .await
        .map_err(err)?
        .map_err(err)?;
    state.core.emit("context", json!({"session": session}));
    Ok(res)
}

#[tauri::command]
async fn review_worktree_all(
    state: State<'_, AppState>,
    session: String,
    repo: String,
    action: String,
) -> Result<Value, String> {
    let core = state.core.clone();
    let sess = session.clone();
    let res = tokio::task::spawn_blocking(move || agentmux_core::worktree::review_all(&core.vault, &sess, &repo, &action))
        .await
        .map_err(err)?
        .map_err(err)?;
    state.core.emit("context", json!({"session": session}));
    Ok(res)
}

#[tauri::command]
async fn commit_thread_repo(
    state: State<'_, AppState>,
    session: String,
    repo: String,
    message: String,
    files: Option<Vec<String>>,
) -> Result<Value, String> {
    let core = state.core.clone();
    let sess = session.clone();
    let res = tokio::task::spawn_blocking(move || agentmux_core::worktree::commit_repo(&core.vault, &sess, &repo, &message, files))
        .await
        .map_err(err)?
        .map_err(err)?;
    state.core.emit("context", json!({"session": session}));
    Ok(res)
}

#[tauri::command]
async fn push_thread_repo(
    state: State<'_, AppState>,
    session: String,
    repo: String,
) -> Result<Value, String> {
    let core = state.core.clone();
    let sess = session.clone();
    let res = tokio::task::spawn_blocking(move || agentmux_core::worktree::push_repo(&core.vault, &sess, &repo))
        .await
        .map_err(err)?
        .map_err(err)?;
    state.core.emit("context", json!({"session": session}));
    Ok(res)
}

#[tauri::command]
async fn rewind_thread_snapshot(
    state: State<'_, AppState>,
    session: String,
    snapshot_id: String,
) -> Result<Value, String> {
    let core = state.core.clone();
    let sess = session.clone();
    let res = tokio::task::spawn_blocking(move || agentmux_core::worktree::rewind_snapshot(&core.vault, &sess, &snapshot_id))
        .await
        .map_err(err)?
        .map_err(err)?;
    state.core.emit("context", json!({"session": session}));
    state.core.emit("plan", json!({"sessionId": session, "action": "rewound"}));
    Ok(res)
}

#[tauri::command]
fn get_handoff_brief(state: State<'_, AppState>, session: String, target_agent: Option<String>) -> Result<String, String> {
    agentmux_core::brief::handoff_brief(&state.core.vault, &session, target_agent.as_deref()).map_err(err)
}

/// A thread's contextual summary; `refresh` rebuilds it now.
#[tauri::command]
async fn thread_summary(state: State<'_, AppState>, session: String, refresh: bool) -> Result<Value, String> {
    let v = &state.core.vault;
    if !refresh {
        if let Some(s) = agentmux_core::memory::summary_of(v, &session).map_err(err)? {
            return Ok(json!({"summary": s}));
        }
    }
    let (s, engine) = agentmux_core::memory::summarize(v, &session).await.map_err(err)?;
    Ok(json!({"summary": s, "engine": engine}))
}

#[tauri::command]
async fn room_brief(state: State<'_, AppState>, room: String, refresh: bool) -> Result<String, String> {
    let v = &state.core.vault;
    if !refresh {
        if let Some(b) = agentmux_core::memory::brief_of(v, &room).map_err(err)? {
            return Ok(b);
        }
    }
    agentmux_core::memory::brief(v, &room).await.map_err(err)
}

/// Search memory across every product (threads, best first).
#[tauri::command]
async fn memory_search(state: State<'_, AppState>, query: String) -> Result<Value, String> {
    Ok(json!(agentmux_core::memory::search(&state.core.vault, &query, &agentmux_core::memory::Scope::All, 10).await.map_err(err)?))
}

/// Full wake -> reply round trip against one provider, in a scratch room.
#[tauri::command]
async fn ping_provider(state: State<'_, AppState>, id: String) -> Result<String, String> {
    let dir = config::home().join("selftest");
    std::fs::create_dir_all(&dir).map_err(err)?;
    state
        .core
        .start_ticket(
            &user_ctx(&dir.to_string_lossy()),
            None,
            &id,
            "AgentMux connection test. Reply with exactly the word PONG.",
            None,
        )
        .map_err(err)
}

#[tauri::command]
fn create_room(state: State<'_, AppState>, path: String, members: Option<Vec<String>>) -> Result<String, String> {
    let p = Path::new(&path);
    if !p.is_dir() {
        return Err(format!("{path} is not a directory"));
    }
    let root = context::workspace_root(p);
    let (branch, diff) = context::capture_git(&root);
    let room = state.core.vault.ensure_room_only(&root.to_string_lossy(), &branch).map_err(err)?;
    if !diff.is_empty() {
        state.core.vault.set_context(&room, "diff", &diff).map_err(err)?;
    }
    for m in members.unwrap_or_default() {
        if state.core.vault.is_agent(&m) {
            state.core.vault.add_member(&room, &m).map_err(err)?;
        }
    }
    let _ = state.core.vault.export_markdown(&room);
    state.core.emit("room", json!({"id": room}));
    Ok(room)
}

#[tauri::command]
fn new_session(state: State<'_, AppState>, room: String, title: String) -> Result<String, String> {
    let id = state.core.vault.new_session(&room, &title).map_err(err)?;
    state.core.emit("room", json!({"id": room}));
    Ok(id)
}

/// Rename a room (its display name; the id and folder binding stay).
#[tauri::command]
fn rename_room(state: State<'_, AppState>, room: String, title: String) -> Result<(), String> {
    state.core.rename_room(&room, &title, "user").map_err(err)?;
    Ok(())
}

/// Fold one room into another (e.g. two folders that are the same product).
#[tauri::command]
fn merge_rooms(state: State<'_, AppState>, from: String, into: String) -> Result<(), String> {
    state.core.merge_rooms(&from, &into, "user").map_err(err)
}

/// Open Terminal with the agent's CLI sign-in command running (its login expired, so wakes fail).
/// Signing in needs the user's browser, so AgentMux only starts it; returns what to do next.
#[tauri::command]
fn open_login(agent: String) -> Result<String, String> {
    let (bin, args, next) = agentmux_core::wakers::login_command(&agent).ok_or_else(|| format!("AgentMux doesn't know how to sign @{agent} in; sign in to its CLI in Terminal."))?;
    let sh = |x: &str| format!("'{}'", x.replace('\'', "'\\''"));
    let line = std::iter::once(sh(&bin.to_string_lossy())).chain(args.iter().map(|a| sh(a))).collect::<Vec<_>>().join(" ");
    let script = format!("tell application \"Terminal\"\nactivate\ndo script \"{}\"\nend tell", line.replace('\\', "\\\\").replace('"', "\\\""));
    let st = std::process::Command::new("osascript").arg("-e").arg(&script).status().map_err(err)?;
    if !st.success() {
        return Err("couldn't open Terminal".into());
    }
    Ok(format!("Terminal opened with `{line}`. There, {next}. Then send the test ping again."))
}

/// Delete a room for good (threads, messages, questions, attachments). The app confirms first.
#[tauri::command]
fn delete_room(state: State<'_, AppState>, room: String) -> Result<(), String> {
    state.core.delete_room(&room, "user").map_err(err)
}

/// Rename a session. The name doubles as its topic, so agents asking about it land there.
#[tauri::command]
fn rename_session(state: State<'_, AppState>, session: String, title: String) -> Result<(), String> {
    let room = state.core.vault.session_room(&session).map_err(err)?;
    state.core.vault.rename_session(&session, &title).map_err(err)?;
    state.core.emit("room", json!({"id": room}));
    Ok(())
}

#[tauri::command]
fn set_context(state: State<'_, AppState>, room: String, kind: String, content: String) -> Result<(), String> {
    if !matches!(kind.as_str(), "notes" | "terminal" | "diff") {
        return Err("kind must be notes, terminal or diff".into());
    }
    state.core.vault.set_context(&room, &kind, &content).map_err(err)?;
    let _ = state.core.vault.export_markdown(&room);
    state.core.emit("context", json!({"room": room, "kind": kind}));
    Ok(())
}

/// Re-read the live `git diff HEAD` for a room's workspace.
#[tauri::command]
fn refresh_git(state: State<'_, AppState>, room: String) -> Result<(), String> {
    let ws = room_workspace(&state.core, &room)?;
    let (branch, diff) = context::capture_git(Path::new(&ws));
    state.core.vault.set_context(&room, "diff", &diff).map_err(err)?;
    state.core.vault.ensure_room_only(&ws, &branch).map_err(err)?;
    state.core.emit("context", json!({"room": room, "kind": "diff"}));
    Ok(())
}

#[tauri::command]
fn set_allow_edits(state: State<'_, AppState>, room: String, allow: bool) -> Result<(), String> {
    state.core.vault.set_allow_edits(&room, allow).map_err(err)?;
    state.core.emit("room", json!({"id": room}));
    Ok(())
}

#[tauri::command]
fn search(state: State<'_, AppState>, query: String) -> Result<Value, String> {
    Ok(json!(state.core.vault.search(&query).map_err(err)?))
}

#[tauri::command]
fn vault_files() -> Result<Value, String> {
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

#[tauri::command]
fn save_vault_file(filename: String, content: String) -> Result<(), String> {
    let name = Path::new(&filename).file_name().ok_or("bad filename")?.to_os_string();
    let path = config::threads_dir().join(name);
    if path.extension().map(|x| x != "md").unwrap_or(true) {
        return Err("only .md files can be saved".into());
    }
    vault::atomic_write(&path, &content).map_err(err)
}

/// Raw JSON-RPC against the in-process MCP handler (the MCP Inspector).
#[tauri::command]
async fn mcp_rpc(state: State<'_, AppState>, request: Value, cwd: Option<String>) -> Result<Value, String> {
    let cwd = cwd.unwrap_or_else(|| config::home().to_string_lossy().to_string());
    Ok(mcp::handle(&state.core, &user_ctx(&cwd), request).await.unwrap_or(Value::Null))
}

#[tauri::command]
async fn rpc_invoke(state: State<'_, AppState>, cmd: String, args: Value) -> Result<Value, String> {
    let d = state.daemon.lock().unwrap().clone();
    agentmux_core::rpc::dispatch(&state.core, Some(&state.gateway), &d, &cmd, args).await
}

fn bot(agent: Option<String>) -> String {
    agent.filter(|a| !a.is_empty()).unwrap_or_else(|| "grok".into())
}

#[tauri::command]
fn grok_webhook_status(state: State<'_, AppState>, agent: Option<String>) -> Value {
    webhook::status(&state.core.vault, &bot(agent))
}

/// Validates the URL, puts the key in the macOS Keychain and switches the bot to webhook wake.
#[tauri::command]
async fn grok_webhook_save(state: State<'_, AppState>, agent: Option<String>, url: String, key: String) -> Result<Value, String> {
    let vault = state.core.vault.clone();
    let agent = bot(agent);
    tauri::async_runtime::spawn_blocking(move || {
        webhook::save(&vault, &agent, &url, &key).map_err(err)?;
        Ok::<Value, String>(webhook::status(&vault, &agent))
    })
    .await
    .map_err(err)?
}

#[tauri::command]
async fn grok_webhook_clear(state: State<'_, AppState>, agent: Option<String>) -> Result<Value, String> {
    let vault = state.core.vault.clone();
    let agent = bot(agent);
    tauri::async_runtime::spawn_blocking(move || {
        webhook::clear(&vault, &agent).map_err(err)?;
        Ok::<Value, String>(webhook::status(&vault, &agent))
    })
    .await
    .map_err(err)?
}

/// Fires the bot's routine once with a no-op context. Starts one real Grok run.
#[tauri::command]
async fn grok_webhook_test(state: State<'_, AppState>, agent: Option<String>) -> Result<String, String> {
    let vault = state.core.vault.clone();
    let agent = bot(agent);
    let (url, key) = tauri::async_runtime::spawn_blocking(move || webhook::load(&vault, &agent).map_err(err)).await.map_err(err)??;
    let run = webhook::post(&url, &key, "AgentMux webhook test. No action is needed; you can end this run.")
        .await
        .map_err(err)?;
    Ok(run.map(|r| format!("Webhook accepted (run {r})")).unwrap_or_else(|| "Webhook accepted".into()))
}

#[tauri::command]
fn open_isolated_login(state: State<'_, AppState>, profile_id: String) -> Result<String, String> {
    let (bin, args, next) = agentmux_core::wakers::login_command(&profile_id)
        .ok_or_else(|| format!("AgentMux doesn't have a CLI login command for @{profile_id}."))?;
    let sh = |x: &str| format!("'{}'", x.replace('\'', "'\\''"));
    let penv = agentmux_core::auth::profile_env(&state.core.vault, &profile_id);
    let env_prefix = penv
        .iter()
        .filter(|(k, _)| matches!(k.as_str(), "CODEX_HOME" | "CLAUDE_CONFIG_DIR" | "GEMINI_CLI_HOME" | "CURSOR_CONFIG_DIR" | "HERMES_HOME"))
        .map(|(k, v)| format!("{k}={}", sh(v)))
        .collect::<Vec<_>>()
        .join(" ");
    let cmd = std::iter::once(sh(&bin.to_string_lossy()))
        .chain(args.iter().map(|a| sh(a)))
        .collect::<Vec<_>>()
        .join(" ");
    let line = if env_prefix.is_empty() { cmd } else { format!("{env_prefix} {cmd}") };
    let script = format!(
        "tell application \"Terminal\"\nactivate\ndo script \"{}\"\nend tell",
        line.replace('\\', "\\\\").replace('"', "\\\"")
    );
    let st = std::process::Command::new("osascript").arg("-e").arg(&script).status().map_err(err)?;
    if !st.success() {
        return Err("couldn't open Terminal".into());
    }
    Ok(format!("Terminal opened for @{profile_id}. {next}."))
}

#[tauri::command]
fn add_profile(state: State<'_, AppState>, family: String, name: String, connection_method: Option<String>) -> Result<String, String> {
    let id = state
        .core
        .vault
        .add_profile(&family, &name, connection_method.as_deref())
        .map_err(err)?;
    state.core.emit("provider_connected", json!({"id": id}));
    Ok(id)
}

#[tauri::command]
async fn remove_profile(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let (vault, gw, core) = (state.core.vault.clone(), state.gateway.clone(), state.core.clone());
    let is_remote = agentmux_core::providers::remote_access(&id);
    tauri::async_runtime::spawn_blocking(move || {
        let removed = vault.remove_profile(&id).map_err(err)?;
        let _ = agentmux_core::auth::clear_profile_auth(&vault, &id);
        if is_remote {
            let _ = webhook::forget(&vault, &id, &removed);
            let _ = gw.forget(&id, &removed);
        }
        core.emit("provider_connected", json!({"id": id}));
        Ok::<(), String>(())
    })
    .await
    .map_err(err)??;
    if is_remote && external(&state) {
        let _ = daemon::control_request("tokens.reload").await;
    }
    Ok(())
}

#[tauri::command]
fn set_family_connection(state: State<'_, AppState>, family: String, method: String) -> Result<(), String> {
    agentmux_core::providers::set_family_connection_method(&state.core.vault, &family, &method).map_err(err)?;
    state.core.emit("provider_connected", json!({"id": family}));
    Ok(())
}

#[tauri::command]
fn set_family_multi_profile(state: State<'_, AppState>, family: String, on: bool) -> Result<(), String> {
    agentmux_core::providers::set_family_multi_profile(&state.core.vault, &family, on).map_err(err)?;
    state.core.emit("provider_connected", json!({"id": family}));
    Ok(())
}

#[tauri::command]
fn get_profile_auth(state: State<'_, AppState>, profile_id: String) -> Result<Value, String> {
    agentmux_core::auth::auth_status(&state.core.vault, &profile_id).map_err(err)
}

#[tauri::command]
fn configure_oauth_client(
    state: State<'_, AppState>,
    family: String,
    auth_url: Option<String>,
    token_url: Option<String>,
    client_id: String,
    scopes: Option<String>,
) -> Result<Value, String> {
    agentmux_core::auth::configure_oauth_client(
        &state.core.vault,
        &family,
        auth_url.as_deref(),
        token_url.as_deref(),
        &client_id,
        scopes.as_deref(),
    )
    .map_err(err)
}

#[tauri::command]
async fn start_profile_oauth(state: State<'_, AppState>, profile_id: String, open_browser: Option<bool>) -> Result<Value, String> {
    agentmux_core::auth::start_pkce_flow(&state.core, &profile_id, open_browser.unwrap_or(true))
        .await
        .map_err(err)
}

#[tauri::command]
fn save_profile_token(
    state: State<'_, AppState>,
    profile_id: String,
    access_token: String,
    refresh_token: Option<String>,
    expires_at: Option<String>,
    account_label: Option<String>,
) -> Result<Value, String> {
    let res = agentmux_core::auth::save_oauth_token(
        &state.core.vault,
        &profile_id,
        &access_token,
        refresh_token.as_deref(),
        expires_at.as_deref(),
        account_label.as_deref(),
    )
    .map_err(err)?;
    state.core.emit("provider_connected", json!({"id": profile_id}));
    Ok(res)
}

#[tauri::command]
fn save_profile_api_key(
    state: State<'_, AppState>,
    profile_id: String,
    api_key: String,
    base_url: Option<String>,
) -> Result<Value, String> {
    let res = agentmux_core::auth::save_api_key(
        &state.core.vault,
        &profile_id,
        &api_key,
        base_url.as_deref(),
    )
    .map_err(err)?;
    state.core.emit("provider_connected", json!({"id": profile_id}));
    Ok(res)
}

#[tauri::command]
fn clear_profile_auth(state: State<'_, AppState>, profile_id: String) -> Result<Value, String> {
    let res = agentmux_core::auth::clear_profile_auth(&state.core.vault, &profile_id).map_err(err)?;
    state.core.emit("provider_connected", json!({"id": profile_id}));
    Ok(res)
}

/// Another Grok bot contact: its own id, token, webhook and inbox.
#[tauri::command]
fn add_bot(state: State<'_, AppState>, name: String) -> Result<String, String> {
    let id = state.core.vault.add_bot(&name).map_err(err)?;
    state.core.emit("provider_connected", json!({"id": id}));
    Ok(id)
}

#[tauri::command]
async fn remove_bot(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let (vault, gw) = (state.core.vault.clone(), state.gateway.clone());
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let removed = vault.remove_bot(&id).map_err(err)?;
        if let Err(e) = webhook::forget(&vault, &id, &removed) {
            tracing::warn!("couldn't delete {id}'s webhook key: {e}");
        }
        if let Err(e) = gw.forget(&id, &removed) {
            tracing::warn!("couldn't delete {id}'s stored token ({e}); it is revoked by its binding anyway");
        }
        core.emit("provider_connected", json!({"id": id}));
        Ok::<(), String>(())
    })
    .await
    .map_err(err)??;
    if external(&state) {
        let _ = daemon::control_request("tokens.reload").await;
    }
    Ok(())
}

/// Let a Grok bot start conversations with other agents over the tunnel (off by default).
#[tauri::command]
fn set_bot_can_ask(state: State<'_, AppState>, id: String, on: bool) -> Result<(), String> {
    state.core.vault.set_can_ask(&id, on).map_err(err)?;
    state.core.emit("provider_connected", json!({"id": id}));
    Ok(())
}

#[tauri::command]
async fn rename_agent(state: State<'_, AppState>, id: String, name: String, description: Option<String>) -> Result<(), String> {
    state.core.rename_agent(&id, &name, "user").map_err(err)?;
    if description.is_some() {
        let n = state.core.vault.agent_name(&id);
        state.core.vault.set_profile(&id, &n, description.as_deref()).map_err(err)?;
    }
    Ok(())
}

#[tauri::command]
fn gateway_status(state: State<'_, AppState>) -> Value {
    tunnel_status(&state)
}

#[tauri::command]
async fn gateway_start(state: State<'_, AppState>) -> Result<Value, String> {
    tunnel_cmd(&state, "tunnel.start").await?;
    Ok(tunnel_status(&state))
}

#[tauri::command]
async fn gateway_stop(state: State<'_, AppState>) -> Result<Value, String> {
    tunnel_cmd(&state, "tunnel.stop").await?;
    Ok(tunnel_status(&state))
}

#[tauri::command]
fn gateway_set_provider(state: State<'_, AppState>, provider: String, ngrok_domain: Option<String>) -> Result<Value, String> {
    state.gateway.set_provider(&provider, ngrok_domain.as_deref()).map_err(err)?;
    Ok(tunnel_status(&state))
}

/// The provider refused the tunnel's credentials: log in again / refresh them (Cloudflare), or
/// store a new authtoken (ngrok), keeping the same public URL; then start the tunnel.
#[tauri::command]
async fn tunnel_reauth(state: State<'_, AppState>, authtoken: Option<String>) -> Result<Value, String> {
    if external(&state) {
        let r = daemon::control_request_with("tunnel.reauth", json!({"authtoken": authtoken})).await.map_err(err)?;
        *state.remote_tunnel.lock().unwrap() = Some(r.clone());
        state.core.emit("tunnel", tunnel_status(&state));
        return Ok(tunnel_status(&state));
    }
    state.gateway.reauth(authtoken.as_deref()).await.map_err(err)?;
    Ok(tunnel_status(&state))
}

/// cloudflared said it's outdated: upgrade it (Homebrew or `cloudflared update`); a running tunnel
/// restarts on the new version.
#[tauri::command]
async fn tunnel_upgrade_cloudflared(state: State<'_, AppState>) -> Result<Value, String> {
    if external(&state) {
        let r = daemon::control_request("tunnel.upgrade_cloudflared").await.map_err(err)?;
        if let Some(st) = r.get("status") {
            *state.remote_tunnel.lock().unwrap() = Some(st.clone());
        }
        state.core.emit("tunnel", tunnel_status(&state));
        return Ok(tunnel_status(&state));
    }
    state.gateway.upgrade_cloudflared().await.map_err(err)?;
    Ok(tunnel_status(&state))
}

#[tauri::command]
async fn tunnel_cf_login(state: State<'_, AppState>) -> Result<Value, String> {
    state.gateway.cf_login().await.map_err(err)?;
    Ok(tunnel_status(&state))
}

/// One click: create the permanent tunnel, then swap it in for any temporary one and start it.
#[tauri::command]
async fn tunnel_cf_create(state: State<'_, AppState>, hostname: String) -> Result<Value, String> {
    let gw = state.gateway.clone();
    // Create first: if that fails, the temporary tunnel Grok uses keeps running.
    gw.cf_create(&hostname).await.map_err(err)?;
    tunnel_cmd(&state, "tunnel.stop").await?;
    tunnel_cmd(&state, "tunnel.start").await?;
    Ok(tunnel_status(&state))
}

#[tauri::command]
async fn tunnel_cf_switch_domain(state: State<'_, AppState>) -> Result<Value, String> {
    state.gateway.cf_switch_domain().await.map_err(err)?;
    Ok(tunnel_status(&state))
}

/// Forget the whole Cloudflare setup and sign out, to set up a different domain from scratch.
#[tauri::command]
async fn tunnel_cf_start_over(state: State<'_, AppState>) -> Result<Value, String> {
    state.gateway.cf_start_over().await.map_err(err)?;
    Ok(tunnel_status(&state))
}

/// Put the last working permanent tunnel config back (after it was cleared). Returns its host.
#[tauri::command]
async fn tunnel_restore(state: State<'_, AppState>) -> Result<String, String> {
    let r = tunnel_cmd(&state, "tunnel.restore").await?;
    Ok(r.as_str().unwrap_or("").to_string())
}

/// Give up the cleared permanent URL and allow a temporary tunnel.
#[tauri::command]
async fn tunnel_keep_temporary(state: State<'_, AppState>) -> Result<Value, String> {
    tunnel_cmd(&state, "tunnel.dismiss_lost").await?;
    Ok(tunnel_status(&state))
}

/// Who holds the HTTP port when this app couldn't bind it.
#[tauri::command]
async fn gateway_port_holder() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| json!(agentmux_core::gateway::port_holder())).await.map_err(err)
}

/// Stop the other AgentMux process holding the HTTP port (refuses anything that isn't AgentMux).
#[tauri::command]
async fn gateway_take_over_port(state: State<'_, AppState>) -> Result<String, String> {
    let gw = state.gateway.clone();
    gw.take_over_port().await.map_err(err)
}

#[tauri::command]
async fn tunnel_verify(state: State<'_, AppState>) -> Result<String, String> {
    let r = tunnel_cmd(&state, "tunnel.verify").await?;
    Ok(r.as_str().unwrap_or("reachable").to_string())
}

#[tauri::command]
async fn tunnel_cf_token(state: State<'_, AppState>, token: String, hostname: String) -> Result<Value, String> {
    let gw = state.gateway.clone();
    tauri::async_runtime::spawn_blocking(move || gw.cf_use_token(&token, &hostname).map_err(err))
        .await
        .map_err(err)??;
    Ok(tunnel_status(&state))
}

#[tauri::command]
fn tunnel_cf_reset(state: State<'_, AppState>) -> Result<Value, String> {
    state.gateway.cf_reset().map_err(err)?;
    Ok(tunnel_status(&state))
}

#[tauri::command]
async fn tunnel_ngrok_setup(state: State<'_, AppState>, authtoken: Option<String>, domain: Option<String>) -> Result<Value, String> {
    let gw = state.gateway.clone();
    tauri::async_runtime::spawn_blocking(move || gw.ngrok_setup(authtoken.as_deref(), domain.as_deref()).map_err(err))
        .await
        .map_err(err)??;
    Ok(tunnel_status(&state))
}

#[tauri::command]
fn tunnel_set_autostart(state: State<'_, AppState>, on: bool) -> Result<Value, String> {
    state.gateway.set_autostart(on).map_err(err)?;
    Ok(tunnel_status(&state))
}

/// The URL and bearer token to paste into Grok's connector. The only command that returns the token.
#[tauri::command]
async fn gateway_reveal(state: State<'_, AppState>, agent: Option<String>) -> Result<Value, String> {
    let gw = state.gateway.clone();
    let agent = bot(agent);
    let url = tunnel_status(&state)["mcpUrl"].clone();
    tauri::async_runtime::spawn_blocking(move || {
        let token = gw.token(&agent).map_err(err)?;
        Ok::<Value, String>(json!({"token": token, "mcpUrl": url}))
    })
    .await
    .map_err(err)?
}

#[tauri::command]
async fn gateway_rotate_token(state: State<'_, AppState>, agent: Option<String>) -> Result<Value, String> {
    let gw = state.gateway.clone();
    let agent = bot(agent);
    let url = tunnel_status(&state)["mcpUrl"].clone();
    let r = tauri::async_runtime::spawn_blocking(move || {
        let token = gw.rotate_token(&agent).map_err(err)?;
        Ok::<Value, String>(json!({"token": token, "mcpUrl": url}))
    })
    .await
    .map_err(err)??;
    // The serving process caches tokens; make it drop the old one now.
    if external(&state) {
        let _ = daemon::control_request("tokens.reload").await;
    }
    Ok(r)
}

#[tauri::command]
fn sync_status(state: State<'_, AppState>) -> Value {
    sync::status(&state.core.vault)
}

/// Point sync at a private repo and run the first sync.
#[tauri::command]
async fn sync_connect(state: State<'_, AppState>, remote: String, include_diffs: bool, auto: bool) -> Result<Value, String> {
    let v = state.core.vault.clone();
    sync::connect(&v, &remote, include_diffs, auto).await.map_err(err)?;
    let report = sync::sync_now(&v).await.map_err(err)?;
    state.core.emit("room", json!({"sync": true}));
    Ok(json!({"status": sync::status(&v), "report": report}))
}

#[tauri::command]
async fn sync_now(state: State<'_, AppState>) -> Result<Value, String> {
    let v = state.core.vault.clone();
    let result = sync::sync_now(&v).await;
    state.core.emit("room", json!({"sync": true}));
    let report = result.map_err(err)?;
    Ok(json!({"status": sync::status(&v), "report": report}))
}

#[tauri::command]
fn sync_set_options(state: State<'_, AppState>, include_diffs: bool, auto: bool) -> Result<Value, String> {
    sync::set_options(&state.core.vault, include_diffs, auto).map_err(err)?;
    Ok(sync::status(&state.core.vault))
}

#[tauri::command]
fn sync_disconnect(state: State<'_, AppState>) -> Result<Value, String> {
    sync::disconnect(&state.core.vault).map_err(err)
}

const AUTO_UPDATE: &str = "updates.auto";

fn auto_update_on(core: &Core) -> bool {
    core.vault.setting(AUTO_UPDATE).ok().flatten().as_deref() != Some("0")
}

async fn find_update(app: &tauri::AppHandle) -> Result<Option<tauri_plugin_updater::Update>, String> {
    app.updater().map_err(err)?.check().await.map_err(err)
}

fn update_json(u: &Option<tauri_plugin_updater::Update>) -> Value {
    match u {
        Some(u) => json!({"available": true, "version": u.version, "notes": u.body}),
        None => json!({"available": false}),
    }
}

#[tauri::command]
fn app_version(app: tauri::AppHandle, state: State<'_, AppState>) -> Value {
    json!({"version": app.package_info().version.to_string(), "autoCheck": auto_update_on(&state.core)})
}

#[tauri::command]
fn set_auto_update(state: State<'_, AppState>, on: bool) -> Result<(), String> {
    state.core.vault.set_setting(AUTO_UPDATE, if on { "1" } else { "0" }).map_err(err)
}

/// Manual check from Settings: errors are shown to the user.
#[tauri::command]
async fn check_update(app: tauri::AppHandle) -> Result<Value, String> {
    let u = find_update(&app).await?;
    *app.state::<AppState>().update.lock().unwrap() = u.as_ref().map(|x| x.version.clone());
    tray::refresh(&app);
    Ok(update_json(&u))
}

/// Download, verify (signature against the public key in tauri.conf.json), install, relaunch.
#[tauri::command]
async fn install_update(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let Some(update) = find_update(&app).await? else { return Err("AgentMux is already up to date".into()) };
    // An update only replaces the app bundle; ~/.agentmux and the Keychain are untouched. Still,
    // snapshot the vault first, and don't update at all if that fails.
    let label = format!("v{}", app.package_info().version);
    let vault = state.core.vault.clone();
    tauri::async_runtime::spawn_blocking(move || vault.backup(&config::backups_dir(), &label, 5))
        .await
        .map_err(err)?
        .map_err(|e| format!("Update cancelled: couldn't back up your vault first ({e})"))?;
    let mut done: u64 = 0;
    let handle = app.clone();
    update
        .download_and_install(
            move |chunk, total| {
                done += chunk as u64;
                let _ = handle.emit("update://progress", json!({"done": done, "total": total}));
            },
            || {},
        )
        .await
        .map_err(err)?;
    app.restart()
}

pub(crate) fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build());
    #[cfg(any(debug_assertions, feature = "wdio-e2e"))]
    let builder = builder
        .plugin(tauri_plugin_wdio::init())
        .plugin(tauri_plugin_wdio_webdriver::init());
    builder
        .on_window_event(|window, event| {
            // Closing the window hides it; the daemon keeps serving agents from the tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(|app| {
            config::migrate_legacy_home_if_needed();
            let core = Core::new()?;
            let paused = config::is_paused();
            let status = Arc::new(Mutex::new(if paused { "off" } else { "embedded" }.to_string()));
            // While another AgentMux process serves (external), mirror its tunnel status every 3 s.
            let remote_tunnel: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
            let (st, rt, c) = (status.clone(), remote_tunnel.clone(), core.clone());
            tauri::async_runtime::spawn(async move {
                loop {
                    let ext = st.lock().unwrap().as_str() == "external";
                    let next = if ext { daemon::control_request("tunnel.status").await.ok() } else { None };
                    let changed = *rt.lock().unwrap() != next;
                    if changed {
                        *rt.lock().unwrap() = next.clone();
                        if let Some(mut v) = next {
                            v["remote"] = json!(true);
                            c.emit("tunnel", v);
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                }
            });
            let gateway = Gateway::new(core.clone());
            // The app's daemon also answers `agentmux tunnel …` from the CLI.
            let switch = daemon::Switch::with_gateway(core.clone(), gateway.clone());
            if paused {
                gateway.set_paused(true); // turned off last time: stay off until the user turns it on
            } else {
                let (sw, st) = (switch.clone(), status.clone());
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = sw.start().await {
                        let m = e.to_string();
                        if m.contains("already running") && daemon::take_over_if_stale().await {
                            if let Err(e2) = sw.start().await {
                                let m2 = e2.to_string();
                                *st.lock().unwrap() = if m2.contains("already running") { "external".into() } else { format!("error: {m2}") };
                            }
                        } else {
                            *st.lock().unwrap() = if m.contains("already running") { "external".into() } else { format!("error: {m}") };
                        }
                    }
                });
            }
            let gw = gateway.clone();
            // The HTTP port and the tunnel belong to whichever process owns the socket: serve only
            // while this app is that process ("embedded"), and hand the port back when it isn't.
            let st = status.clone();
            tauri::async_runtime::spawn(gw.serve_http_while(move || st.lock().unwrap().as_str() == "embedded"));
            let st = status.clone();
            tauri::async_runtime::spawn(core.clone().memory_worker(move || st.lock().unwrap().as_str() == "embedded"));
            // A tunnel from before a restart keeps serving Grok's existing connector URL.
            let gw = gateway.clone();
            tauri::async_runtime::spawn(async move {
                // Give the HTTP endpoint a moment to bind before a fresh start needs it.
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                let adopted = gw.adopt().await;
                if gw.paused() {
                    gw.stop().await; // off means off: don't leave an old tunnel exposed
                } else if !adopted && gw.autostart() && gw.permanent() {
                    if let Err(e) = gw.start().await {
                        tracing::warn!("could not auto-start the tunnel: {e}");
                    }
                }
            });

            let mut rx = core.subscribe();
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                use tokio::sync::broadcast::error::RecvError;
                loop {
                    match rx.recv().await {
                        Ok(v) => {
                            let _ = handle.emit("mux://event", v);
                        }
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    }
                }
            });

            if let Err(e) = connectors::ensure_bin_link() {
                tracing::warn!("could not create ~/.agentmux/bin/agentmux link: {e}");
            }
            let vault = core.vault.clone();
            tauri::async_runtime::spawn_blocking(move || connectors::adopt_context_hooks(&vault));
            let c_sweep = core.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                c_sweep.sweep_stale();
            });

            let update_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
            // Quiet background check: ~10 s after launch, then every 6 h. Errors stay silent.
            let (handle, core2, slot) = (app.handle().clone(), core.clone(), update_slot.clone());
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                loop {
                    if auto_update_on(&core2) {
                        if let Ok(Some(u)) = find_update(&handle).await {
                            *slot.lock().unwrap() = Some(u.version.clone());
                            let _ = handle.emit("update://available", json!({"version": u.version, "notes": u.body}));
                            tray::refresh(&handle);
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(6 * 3600)).await;
                }
            });

            // The "off" marker is the one switch, shared with `agentmux stop` / `agentmux start`: follow it.
            // Also, if another AgentMux process held the socket ("external") and goes away, take over.
            let handle2 = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    let st = handle2.state::<AppState>();
                    let status = st.daemon.lock().unwrap().clone();
                    let paused = config::is_paused();
                    if paused && status != "off" {
                        let _ = power(&handle2, false).await;
                    } else if !paused && status == "off" {
                        let _ = power(&handle2, true).await;
                    } else if !paused && status == "external" && tokio::net::UnixStream::connect(config::socket_path()).await.is_err() {
                        let _ = power(&handle2, true).await;
                    }
                }
            });

            // Close questions whose wake never started or died with an earlier run of the app.
            let core4 = core.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                loop {
                    core4.sweep_stale();
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                }
            });

            // 24/7 Routine scheduler (runs in Desktop only while embedded daemon owns the socket).
            let core5 = core.clone();
            let status5 = status.clone();
            tauri::async_runtime::spawn(agentmux_core::routines::scheduler_loop(core5, move || {
                status5.lock().unwrap().as_str() == "embedded"
            }));
            tauri::async_runtime::spawn(agentmux_core::browser::idle_reaper_loop(core.clone()));

            // Automatic sync: about 2 minutes after launch, then every 15 minutes, only when switched on.
            let core3 = core.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(120)).await;
                loop {
                    let on = core3.vault.setting("sync.auto").ok().flatten().as_deref() == Some("1") && core3.vault.setting("sync.remote").ok().flatten().is_some();
                    if on && !config::is_paused() {
                        if let Err(e) = sync::sync_now(&core3.vault).await {
                            tracing::warn!("auto sync failed: {e}");
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(15 * 60)).await;
                }
            });

            TrayIconBuilder::with_id("main")
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("MeshBot")
                .on_menu_event(|app, ev| tray::on_event(app, ev.id.as_ref()))
                .build(app)?;

            app.manage(AppState { core: core.clone(), gateway, daemon: status.clone(), remote_tunnel: remote_tunnel.clone(), switch, update: update_slot, tray_sig: Mutex::new(None) });

            // Keep the menu current: on any event (debounced), and at least every 30 s so "5m ago" stays true.
            let handle = app.handle().clone();
            let mut rx = core.subscribe();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                loop {
                    tray::refresh(&handle);
                    tokio::select! {
                        _ = rx.recv() => { tokio::time::sleep(std::time::Duration::from_millis(500)).await; while rx.try_recv().is_ok() {} }
                        _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {}
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_overview,
            detect_providers,
            list_agent_models,
            list_bots,
            get_bot,
            create_bot,
            update_bot,
            delete_bot,
            duplicate_bot,
            get_bot_files,
            save_bot_files,
            compress_bot_memory,
            get_provider_usage,
            check_provider_health,
            cancel_ticket,
            save_ui_state,
            connect_provider,
            disconnect_provider,
            set_provider_option,
            get_messages,
            send_message,
            ask_all,
            engines_status,
            open_tickets,
            ticket_status,
            get_app_setting,
            set_app_setting,
            get_all_settings,
            get_system_status,
            get_recent_activity,
            get_memory_status,
            list_agent_memories,
            save_agent_memory,
            delete_agent_memory,
            list_worktrees,
            prune_worktree,
            list_learned_rules,
            list_thread_facts,
            clear_learned_rule,
            engines_configure,
            engines_test,
            router_stats,
            get_local_router_status,
            export_router_labels,
            list_thread_plans,
            get_thread_plan,
            save_thread_plan,
            answer_plan_questions,
            update_thread_plan,
            delete_thread_plan,
            execute_thread_plan,
            get_thread_approval,
            approve_thread,
            get_thread_diff,
            get_thread_file_contents,
            review_worktree_file,
            review_worktree_hunk,
            review_worktree_all,
            commit_thread_repo,
            push_thread_repo,
            rewind_thread_snapshot,
            get_handoff_brief,
            thread_summary,
            room_brief,
            memory_search,
            ping_provider,
            create_room,
            new_session,
            rename_room,
            delete_room,
            open_login,
            merge_rooms,
            rename_session,
            set_context,
            refresh_git,
            set_allow_edits,
            search,
            vault_files,
            save_vault_file,
            mcp_rpc,
            grok_webhook_status,
            grok_webhook_save,
            grok_webhook_clear,
            grok_webhook_test,
            add_bot,
            remove_bot,
            add_profile,
            remove_profile,
            set_family_connection,
            set_family_multi_profile,
            get_profile_auth,
            configure_oauth_client,
            start_profile_oauth,
            save_profile_token,
            save_profile_api_key,
            clear_profile_auth,
            open_isolated_login,
            rename_agent,
            set_bot_can_ask,
            sync_status,
            sync_connect,
            sync_now,
            sync_set_options,
            sync_disconnect,
            gateway_status,
            gateway_start,
            gateway_stop,
            gateway_set_provider,
            gateway_reveal,
            tunnel_cf_login,
            tunnel_reauth,
            tunnel_upgrade_cloudflared,
            tunnel_cf_create,
            tunnel_cf_switch_domain,
            tunnel_cf_start_over,
            tunnel_verify,
            gateway_port_holder,
            tunnel_restore,
            tunnel_keep_temporary,
            gateway_take_over_port,
            tunnel_cf_token,
            tunnel_cf_reset,
            tunnel_ngrok_setup,
            tunnel_set_autostart,
            app_version,
            set_daemon,
            set_auto_update,
            check_update,
            install_update,
            gateway_rotate_token,
            rpc_invoke,
        ])
        .build(tauri::generate_context!())
        .expect("error while building AgentMux")
        .run(|_app, ev| {
            if let tauri::RunEvent::Exit = ev {
                agentmux_core::local_router::shutdown();
            }
        });
}
