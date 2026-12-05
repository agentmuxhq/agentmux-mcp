//! Multi-task chore orchestration (Phase 3): `am_job` fan-out / fan-in & single Grok wake.
//!
//! - `mode = "plan"` (default): fans out all tasks in parallel in read-only `--plan` mode.
//! - `mode = "execute"`: requires an approved thread (`am_approval`), runs tasks sequentially in the
//!   thread's isolated worktree (avoiding `am_lease` contention so later tasks see earlier edits),
//!   and reverts `am_approval.state` back to `plan_only` when the job settles.
//! - Intermediate per-ticket webhook wakes are suppressed whenever a ticket carries `job_id`; when
//!   the final task settles, AgentMux builds one consolidated report (including native session IDs,
//!   `am_result` evidence, and worktree diff stats) and triggers a single wake to the asker.

use crate::core::{CallerCtx, Core};
use crate::vault::Vault;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct JobTaskSpec {
    pub to: String,
    pub title: String,
    pub question: String,
    pub model: Option<String>,
}

pub async fn dispatch_job(
    core: &Arc<Core>,
    ctx: &CallerCtx,
    room_hint: Option<&str>,
    thread_ref: Option<&str>,
    topic: Option<&str>,
    mode: &str,
    title: Option<&str>,
    tasks: Vec<JobTaskSpec>,
    wait_s: u64,
) -> Result<Value> {
    if tasks.is_empty() {
        bail!("tasks must contain at least one task");
    }
    if !matches!(mode, "plan" | "execute") {
        bail!("mode must be 'plan' or 'execute'");
    }
    let hop = ctx.hop + 1;
    if hop > crate::config::MAX_HOPS {
        bail!("hop limit ({}) reached", crate::config::MAX_HOPS);
    }

    // Resolve or create the thread/room up front.
    let (room, sess) = if let Some(tr) = thread_ref.map(str::trim).filter(|s| !s.is_empty()) {
        let s = core.resolve_thread_ref(&ctx.agent, tr)?;
        let r = core.vault.session_room(&s)?.ok_or_else(|| anyhow!("session {s} has no room"))?;
        (r, s)
    } else {
        let r = core.resolve_room(ctx, room_hint)?;
        let s = if let Some(t) = topic.map(str::trim).filter(|s| !s.is_empty()) {
            match core.vault.session_for_topic(&r, t)? {
                Some(existing) => existing,
                None => core.vault.new_session(&r, t)?,
            }
        } else {
            let label = title
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Multi-task chore");
            core.vault.new_session(&r, label)?
        };
        (r, s)
    };

    if mode == "execute" {
        let ok = core
            .vault
            .approval(&sess)?
            .and_then(|a| a["state"].as_str().map(|s| matches!(s, "approved_worktree" | "approved_inplace")))
            .unwrap_or(false);
        if !ok {
            bail!("execute mode requires an approved thread — dispatch in 'plan' mode first, then call mux_approve");
        }
    } else if core.vault.approval(&sess)?.is_none() {
        let _ = core.vault.set_approval(&sess, "plan_only", None, None, None, None);
    }

    // Resolve all target agents before writing anything.
    let mut resolved = Vec::with_capacity(tasks.len());
    for t in tasks {
        if t.question.trim().is_empty() {
            bail!("every task requires a non-empty question");
        }
        let agent = core.resolve_agent(&t.to)?;
        resolved.push((agent, t.title, t.question, t.model));
    }

    let job_id = crate::vault::new_id("job");
    core.vault.create_job(&job_id, &sess, &room, &ctx.agent, mode, title.or(topic))?;

    let read_only = mode != "execute";
    let approved = mode == "execute";
    let mut ticket_ids = Vec::with_capacity(resolved.len());

    for (idx, (agent, task_title, question, task_model)) in resolved.into_iter().enumerate() {
        let ticket = core
            .vault
            .create_ticket(&sess, &room, &ctx.agent, &agent, &question, hop, None, read_only)?;
        if let Some(m) = task_model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            core.vault.set_ticket_model(&ticket, Some(m))?;
        }
        if approved {
            core.vault.set_ticket_approved(&ticket, true)?;
        }
        core.vault.set_ticket_job(&ticket, &job_id)?;
        core.vault.add_job_task(&job_id, &ticket, &agent, &task_title, idx as i64)?;
        core.vault.add_member(&room, &agent)?;
        let msg = core
            .vault
            .add_message_with_model(&sess, &room, &ctx.agent, Some(&agent), "a2a_request", &question, None, Some(&ticket), task_model.as_deref())?;
        core.emit("message", msg);
        core.notify_thread(&sess, &room, &ctx.agent, Some(&agent), &question)?;
        core.emit(
            "ticket",
            json!({"id": ticket, "status": "pending", "from": ctx.agent, "to": agent, "room": room, "jobId": job_id}),
        );
        ticket_ids.push(ticket);
    }
    let _ = core.vault.export_markdown(&room);

    let rt = tokio::runtime::Handle::try_current().map_err(|_| anyhow!("AgentMux requires an async runtime"))?;
    if mode == "plan" {
        // Fan out all read-only plan tasks in parallel.
        for ticket in &ticket_ids {
            let (eid, _) = core.vault.effect_enqueue("dispatch", ticket, &format!("dispatch:{ticket}"))?;
            rt.spawn(core.clone().drive_dispatch(eid, ticket.clone()));
        }
    } else {
        // Execute tasks sequentially in the thread's worktree so each agent acquires/releases the
        // worktree lease cleanly and subsequent tasks see earlier file edits.
        let core_bg = core.clone();
        let tickets_bg = ticket_ids.clone();
        rt.spawn(async move {
            for ticket in tickets_bg {
                if let Ok((eid, _)) = core_bg.vault.effect_enqueue("dispatch", &ticket, &format!("dispatch:{ticket}")) {
                    core_bg.clone().drive_dispatch(eid, ticket.clone()).await;
                }
                // Wait until the ticket settles (local CLI or remote webhook/inbox reply) before
                // starting the next edit task in the same worktree.
                loop {
                    match core_bg.vault.ticket(&ticket) {
                        Ok(Some(t)) if !matches!(t["status"].as_str(), Some("pending") | Some("running")) => break,
                        Ok(None) | Err(_) => break,
                        _ => tokio::time::sleep(Duration::from_millis(150)).await,
                    }
                }
            }
        });
    }

    if wait_s == 0 {
        let job = core.vault.job(&job_id)?.ok_or_else(|| anyhow!("job vanished"))?;
        return Ok(json!({
            "status": "job_running",
            "jobId": job_id,
            "sessionId": sess,
            "roomId": room,
            "mode": mode,
            "tasks": job["tasks"],
        }));
    }

    let deadline = Instant::now() + Duration::from_secs(wait_s.min(110));
    loop {
        if let Some((_, job)) = core.vault.sync_job_from_tickets(&job_id)? {
            if job["finishedAt"].is_string() {
                // Caller receives the consolidated result inline; mark tickets delivered so the
                // background webhook doesn't double-wake it.
                for tid in &ticket_ids {
                    if let Ok(Some(t)) = core.vault.ticket(tid) {
                        let _ = core.mark_delivered(&t);
                    }
                }
                core.vault.set_setting(&format!("job.{job_id}.delivered"), "1")?;
                return Ok(format_job_report(&core.vault, &job));
            }
        }
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            let job = core.vault.job(&job_id)?.ok_or_else(|| anyhow!("job vanished"))?;
            return Ok(json!({
                "status": "job_running",
                "jobId": job_id,
                "sessionId": sess,
                "roomId": room,
                "mode": mode,
                "tasks": job["tasks"],
                "note": "Job is still running; AgentMux will wake you once when all tasks finish."
            }));
        }
        tokio::time::sleep(rem.min(Duration::from_millis(200))).await;
    }
}

/// Build the structured JSON job report returned to `mux_dispatch_job` / `mux_approve` callers.
pub fn format_job_report(v: &Vault, job: &Value) -> Value {
    let sess = job["sessionId"].as_str().unwrap_or("");
    let worktree = crate::checkout::for_session(v, sess).ok().flatten().and_then(|(path, _)| {
        crate::worktree::worktree_diff_summary(Path::new(&path)).ok()
    });
    let approval = v
        .approval(sess)
        .ok()
        .flatten()
        .and_then(|a| a["state"].as_str().map(String::from));

    let mut report = job.clone();
    if let Some(wt) = worktree {
        report["worktree"] = wt;
    }
    if let Some(st) = approval {
        report["approvalState"] = json!(st);
    }
    report
}

/// Render the single consolidated webhook notification text when all tasks in an `am_job` settle.
pub fn job_webhook_notice(core: &Core, job: &Value, bot: &str) -> Option<(String, String, String, String)> {
    let job_id = job["jobId"].as_str()?;
    let sess = job["sessionId"].as_str()?;
    let room = job["roomId"].as_str()?;
    if core.vault.setting(&format!("job.{job_id}.delivered")).ok().flatten().is_some() {
        return None;
    }
    let (url, key) = crate::webhook::load(&core.vault, bot).ok()?;
    let thread_line = match crate::handles::issue(&core.vault, sess, bot) {
        Ok(h) => crate::webhook::thread_line(&h, core.vault.can_ask(bot)),
        Err(e) => {
            tracing::warn!("not waking @{bot} for job {job_id}: no thread handle: {e}");
            return None;
        }
    };
    let room_name = core
        .vault
        .room(room)
        .ok()
        .flatten()
        .and_then(|r| r["title"].as_str().map(String::from))
        .unwrap_or_else(|| room.to_string());
    let thread_title = core.vault.session_title(sess).ok().flatten().unwrap_or_default();
    let mode = job["mode"].as_str().unwrap_or("plan");
    let status = job["status"].as_str().unwrap_or("done");

    let mut body = format!(
        "[AgentMux] Job {job_id} ({mode} mode) finished with status `{status}` in \"{room_name}\" — thread \"{thread_title}\":\n\n"
    );
    if let Some(tasks) = job["tasks"].as_array() {
        for (i, t) in tasks.iter().enumerate() {
            let agent = t["agent"].as_str().unwrap_or("");
            let title = t["title"].as_str().unwrap_or("");
            let st = t["status"].as_str().unwrap_or("");
            let native = core
                .vault
                .native_for(agent, sess)
                .ok()
                .flatten()
                .map(|l| format!(" [native: {}]", l.native_id))
                .unwrap_or_default();
            let reply = crate::memory::clip(t["reply"].as_str().unwrap_or("(no reply)"), 3000);
            body.push_str(&format!("### {}. {} (@{}, status: {}){}\n{}\n\n", i + 1, title, agent, st, native, reply));
        }
    }
    if let Ok(Some((wt_path, _branch))) = crate::checkout::for_session(&core.vault, sess) {
        if let Ok(diff) = crate::worktree::worktree_diff_summary(Path::new(&wt_path)) {
            body.push_str(&format!(
                "Worktree: {} (branch {})\nChanged files: {}\n{}\n\n",
                diff["worktree"].as_str().unwrap_or(""),
                diff["branch"].as_str().unwrap_or(""),
                diff["filesChanged"],
                diff["diffStat"].as_str().unwrap_or("")
            ));
        }
    }
    if status == "awaiting_approval" {
        body.push_str("All plans are ready. Call `mux_approve` with this thread handle and `action: \"approve\"` once the user approves execution in a worktree.\n");
    }
    body.push_str(&format!("{thread_line}\n"));
    Some((url, key, body, bot.to_string()))
}
