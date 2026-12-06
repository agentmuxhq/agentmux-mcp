//! Restart-safe 24/7 Routine Engine: cron schedules, deduplicated webhooks, and hop-bounded
//! bot-to-bot event triggers.

use crate::core::{CallerCtx, Core};
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub const MAX_CHAIN_HOPS: i64 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Routine {
    pub id: String,
    pub name: String,
    pub bot_id: String,
    pub room_id: String,
    pub session_topic: String,
    pub trigger_kind: String, // "cron" | "webhook" | "event"
    pub cron_expr: String,
    pub webhook_secret: Option<String>,
    pub event_filter: Value,
    pub prompt_template: String,
    pub enabled: bool,
    pub max_chain_hops: i64,
    pub last_run_at: Option<String>,
    pub next_run_at: Option<String>,
    pub last_status: Option<String>,
    pub last_ticket_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineRun {
    pub id: String,
    pub routine_id: String,
    pub occurrence_id: String,
    pub trigger_source: String,
    pub session_id: Option<String>,
    pub ticket_id: Option<String>,
    pub chain_hop: i64,
    pub status: String,
    pub payload_summary: Option<String>,
    pub error: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchOutcome {
    Started { run_id: String, ticket_id: String, occurrence_id: String },
    Duplicate { occurrence_id: String },
    ChainLimitReached { hop: i64 },
}

fn parse_field(field: &str, min: u32, max: u32) -> Result<Vec<u32>> {
    let f = field.trim();
    if f.is_empty() {
        bail!("empty cron field");
    }
    let mut vals = Vec::new();
    for part in f.split(',') {
        let part = part.trim();
        let (range_part, step) = if let Some((l, r)) = part.split_once('/') {
            let s: u32 = r.parse().map_err(|_| anyhow!("invalid step '{r}'"))?;
            if s == 0 {
                bail!("cron step cannot be 0");
            }
            (l, s)
        } else {
            (part, 1)
        };
        let (start, end) = if range_part == "*" {
            (min, max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let sa: u32 = a.parse().map_err(|_| anyhow!("invalid range start '{a}'"))?;
            let sb: u32 = b.parse().map_err(|_| anyhow!("invalid range end '{b}'"))?;
            if sa < min || sb > max || sa > sb {
                bail!("cron range {sa}-{sb} out of bounds {min}-{max}");
            }
            (sa, sb)
        } else {
            let single: u32 = range_part.parse().map_err(|_| anyhow!("invalid cron value '{range_part}'"))?;
            if single < min || single > max {
                bail!("cron value {single} out of bounds {min}-{max}");
            }
            (single, if step > 1 { max } else { single })
        };
        let mut v = start;
        while v <= end {
            if !vals.contains(&v) {
                vals.push(v);
            }
            v = v.saturating_add(step);
            if v == end && step == 0 {
                break;
            }
        }
    }
    vals.sort_unstable();
    if vals.is_empty() {
        bail!("empty cron field values");
    }
    Ok(vals)
}

/// Compute the next UTC timestamp strictly after `after` matching `expr`.
/// Supports `@every <N>m` / `@every <N>h`, `@hourly`, `@daily`, `@weekly`, and standard 5-field cron.
pub fn next_cron_utc(expr: &str, after: DateTime<Utc>) -> Result<DateTime<Utc>> {
    let raw = expr.trim();
    if let Some(rest) = raw.strip_prefix("@every ") {
        let rest = rest.trim();
        let mins: i64 = if let Some(m) = rest.strip_suffix('m') {
            m.trim().parse::<i64>().map_err(|_| anyhow!("invalid @every minutes"))?
        } else if let Some(h) = rest.strip_suffix('h') {
            h.trim().parse::<i64>().map_err(|_| anyhow!("invalid @every hours"))? * 60
        } else {
            bail!("@every expects Nm or Nh (e.g. @every 15m)");
        };
        if mins < 1 {
            bail!("@every interval must be >= 1m");
        }
        return Ok(after + ChronoDuration::minutes(mins));
    }
    let normalized = match raw {
        "@hourly" => "0 * * * *",
        "@daily" | "@midnight" => "0 0 * * *",
        "@weekly" => "0 0 * * 0",
        _ => raw,
    };
    let parts: Vec<&str> = normalized.split_whitespace().collect();
    if parts.len() != 5 {
        bail!("cron expression must have 5 fields or @hourly/@daily/@every Nm");
    }
    let mins = parse_field(parts[0], 0, 59)?;
    let hours = parse_field(parts[1], 0, 23)?;
    let doms = parse_field(parts[2], 1, 31)?;
    let months = parse_field(parts[3], 1, 12)?;
    let dows = parse_field(parts[4], 0, 7)?
        .into_iter()
        .map(|d| if d == 7 { 0 } else { d })
        .collect::<Vec<_>>();

    // Step minute-by-minute starting at the next whole minute (up to 366 days).
    let mut cur = after
        .with_second(0)
        .and_then(|d| d.with_nanosecond(0))
        .unwrap_or(after)
        + ChronoDuration::minutes(1);

    for _ in 0..(366 * 24 * 60) {
        if !months.contains(&cur.month()) {
            cur += ChronoDuration::days(1);
            cur = cur.with_hour(0).and_then(|d| d.with_minute(0)).unwrap_or(cur);
            continue;
        }
        let dow = cur.weekday().num_days_from_sunday();
        if !doms.contains(&cur.day()) || !dows.contains(&dow) {
            cur += ChronoDuration::days(1);
            cur = cur.with_hour(0).and_then(|d| d.with_minute(0)).unwrap_or(cur);
            continue;
        }
        if !hours.contains(&cur.hour()) {
            cur += ChronoDuration::hours(1);
            cur = cur.with_minute(0).unwrap_or(cur);
            continue;
        }
        if !mins.contains(&cur.minute()) {
            cur += ChronoDuration::minutes(1);
            continue;
        }
        return Ok(cur);
    }
    bail!("no matching cron time within 366 days for '{expr}'")
}

/// Enqueue one durable routine occurrence.
/// Guaranteed at-most-once per `occurrence_id` (across restarts and duplicate webhook deliveries).
pub fn enqueue_occurrence(
    core: &Arc<Core>,
    routine: &Routine,
    occurrence_id: &str,
    trigger_source: &str,
    payload_summary: Option<&str>,
    chain_hop: i64,
) -> Result<DispatchOutcome> {
    let max_hops = routine.max_chain_hops.clamp(1, MAX_CHAIN_HOPS);
    if chain_hop > max_hops {
        return Ok(DispatchOutcome::ChainLimitReached { hop: chain_hop });
    }

    let Some(run) = core.vault.claim_routine_occurrence(
        &routine.id,
        occurrence_id,
        trigger_source,
        chain_hop,
        payload_summary,
    )? else {
        return Ok(DispatchOutcome::Duplicate {
            occurrence_id: occurrence_id.to_string(),
        });
    };

    let ws = core
        .vault
        .room(&routine.room_id)?
        .and_then(|r| r["workspacePath"].as_str().map(String::from))
        .unwrap_or_else(|| ".".to_string());

    let topic = if routine.session_topic.trim().is_empty() {
        format!("Routine: {}", routine.name)
    } else {
        routine.session_topic.clone()
    };

    let target_session = match core.vault.find_session_by_topic(&routine.room_id, &topic)? {
        Some(sid) => sid,
        None => core.vault.new_session(&routine.room_id, &topic)?,
    };

    let prompt = match payload_summary.filter(|s| !s.trim().is_empty()) {
        Some(extra) => format!("{}\n\n[Trigger payload ({trigger_source}, occurrence {occurrence_id})]:\n{extra}", routine.prompt_template),
        None => routine.prompt_template.clone(),
    };

    let caller = CallerCtx {
        agent: format!("routine:{}", routine.id),
        cwd: ws,
        hop: chain_hop,
        parent: None,
    };
    let opts = crate::AskOpts {
        topic: Some(topic),
        profile_confirmed: true,
        ..Default::default()
    };

    match core.start_ticket_with(&caller, Some(&routine.room_id), Some(&target_session), &routine.bot_id, &prompt, None, &opts) {
        Ok(ticket_id) => {
            let sess = core
                .vault
                .ticket(&ticket_id)?
                .and_then(|t| t["sessionId"].as_str().map(String::from));
            let _ = core.vault.attach_routine_run_ticket(&run.id, &ticket_id, sess.as_deref());
            let _ = core.vault.mark_routine_dispatched(&routine.id, &ticket_id, "running");
            core.emit(
                "routine",
                json!({
                    "action": "triggered",
                    "routineId": routine.id,
                    "runId": run.id,
                    "occurrenceId": occurrence_id,
                    "ticketId": ticket_id,
                }),
            );
            Ok(DispatchOutcome::Started {
                run_id: run.id,
                ticket_id,
                occurrence_id: occurrence_id.to_string(),
            })
        }
        Err(e) => {
            let msg = e.to_string();
            let _ = core.vault.finish_routine_run(&run.id, "failed", Some(&msg));
            let _ = core.vault.mark_routine_status(&routine.id, "failed");
            Err(e)
        }
    }
}

/// Reconcile interrupted routine runs after a daemon restart so one occurrence leaves exactly one
/// logical job and visible outcome.
pub fn recover_interrupted_runs(core: &Arc<Core>) -> Result<usize> {
    let mut reconciled = 0usize;
    let active = core.vault.active_routine_runs()?;
    for run in active {
        if let Some(tid) = run.ticket_id.as_deref() {
            if let Some(t) = core.vault.ticket(tid)? {
                let st = t["status"].as_str().unwrap_or("");
                match st {
                    "answered" => {
                        core.vault.finish_routine_run(&run.id, "completed", None)?;
                        core.vault.mark_routine_status(&run.routine_id, "completed")?;
                        reconciled += 1;
                    }
                    "failed" | "cancelled" | "expired" => {
                        let err = t["error"].as_str().or(Some("ticket ended without reply"));
                        core.vault.finish_routine_run(&run.id, "failed", err)?;
                        core.vault.mark_routine_status(&run.routine_id, "failed")?;
                        reconciled += 1;
                    }
                    _ => {}
                }
            } else {
                core.vault.finish_routine_run(&run.id, "failed", Some("ticket missing after restart"))?;
                core.vault.mark_routine_status(&run.routine_id, "failed")?;
                reconciled += 1;
            }
        } else {
            core.vault.finish_routine_run(&run.id, "failed", Some("interrupted before ticket creation"))?;
            core.vault.mark_routine_status(&run.routine_id, "failed")?;
            reconciled += 1;
        }
    }
    Ok(reconciled)
}

/// Called when a ticket completes (`answered` or `failed`): finalizes its `am_routine_run` row
/// AND fires any matching `event` routines (up to `MAX_CHAIN_HOPS`).
pub fn on_ticket_finished(core: &Arc<Core>, ticket_id: &str, outcome: &str, agent: &str) {
    if let Ok(Some(run)) = core.vault.routine_run_by_ticket(ticket_id) {
        let final_st = if outcome == "answered" || outcome == "fixed" || outcome == "passed" {
            "completed"
        } else {
            "failed"
        };
        let err = if final_st == "failed" { Some(outcome) } else { None };
        let _ = core.vault.finish_routine_run(&run.id, final_st, err);
        let _ = core.vault.mark_routine_status(&run.routine_id, final_st);
        core.emit(
            "routine",
            json!({
                "action": final_st,
                "routineId": run.routine_id,
                "runId": run.id,
                "ticketId": ticket_id,
            }),
        );
    }

    let parent_hop = core
        .vault
        .ticket(ticket_id)
        .ok()
        .flatten()
        .and_then(|t| t["hop"].as_i64())
        .unwrap_or(0);
    let next_hop = parent_hop + 1;

    if let Ok(routines) = core.vault.list_routines(None) {
        for r in routines {
            if !r.enabled || r.trigger_kind != "event" {
                continue;
            }
            if let Some(src_bot) = r.event_filter.get("sourceBot").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                if src_bot != agent {
                    continue;
                }
            }
            if let Some(want_outcome) = r.event_filter.get("outcome").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                if want_outcome != outcome {
                    continue;
                }
            }
            let occ_id = format!("ev:{}:{}", r.id, ticket_id);
            let summary = format!("sourceAgent={agent}, sourceTicket={ticket_id}, outcome={outcome}");
            let _ = enqueue_occurrence(core, &r, &occ_id, "event", Some(&summary), next_hop);
        }
    }
}

/// Evaluate all enabled cron routines whose `next_run_at <= now`.
pub fn tick_due_cron_routines(core: &Arc<Core>) -> Result<usize> {
    let now_utc = Utc::now();
    let now_iso = now_utc.to_rfc3339();
    let epoch_min = now_utc.timestamp() / 60;
    let mut fired = 0usize;

    for r in core.vault.list_routines(None)? {
        if !r.enabled || r.trigger_kind != "cron" {
            continue;
        }
        let due = r
            .next_run_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc) <= now_utc)
            .unwrap_or(false);
        if !due {
            continue;
        }
        // Always advance `next_run_at` first so an error doesn't hot-loop every 15s.
        if let Ok(next_dt) = next_cron_utc(&r.cron_expr, now_utc) {
            let _ = core.vault.set_routine_next_run(&r.id, &next_dt.to_rfc3339(), Some(&now_iso));
        }
        let occ_id = format!("cron:{}:{}", r.id, epoch_min);
        match enqueue_occurrence(core, &r, &occ_id, "cron", None, 0) {
            Ok(DispatchOutcome::Started { .. }) => fired += 1,
            Ok(_) => {}
            Err(e) => tracing::warn!("cron routine {} failed to enqueue: {e}", r.id),
        }
    }
    Ok(fired)
}

pub async fn scheduler_loop(core: Arc<Core>, owns: impl Fn() -> bool + Send + Sync + 'static) {
    let mut recovered = false;
    loop {
        if owns() {
            if !recovered {
                let _ = recover_interrupted_runs(&core);
                recovered = true;
            }
            if let Err(e) = tick_due_cron_routines(&core) {
                tracing::warn!("routine scheduler tick error: {e}");
            }
            let _ = recover_interrupted_runs(&core);
        } else {
            recovered = false;
        }
        tokio::time::sleep(Duration::from_secs(15)).await;
    }
}

pub fn spawn_scheduler(core: Arc<Core>, owns: impl Fn() -> bool + Send + Sync + 'static) {
    if let Ok(h) = tokio::runtime::Handle::try_current() {
        h.spawn(scheduler_loop(core, owns));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn cron_parser_computes_next_minute_and_every_intervals() {
        let base = Utc.with_ymd_and_hms(2026, 12, 6, 14, 22, 10).unwrap();
        let n1 = next_cron_utc("*/15 * * * *", base).unwrap();
        assert_eq!(n1, Utc.with_ymd_and_hms(2026, 12, 6, 14, 30, 0).unwrap());

        let n2 = next_cron_utc("0 3 * * *", base).unwrap();
        assert_eq!(n2, Utc.with_ymd_and_hms(2026, 12, 7, 3, 0, 0).unwrap());

        let n3 = next_cron_utc("@every 10m", base).unwrap();
        assert_eq!(n3, base + ChronoDuration::minutes(10));
    }
}
