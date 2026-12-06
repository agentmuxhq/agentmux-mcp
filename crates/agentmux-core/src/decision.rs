//! The decision point for a question arriving over MCP (milestone 2). Every question gets one
//! recorded decision, Continue / StartNew / Ask, before anything is created:
//!
//!  1. a redelivered request (same `request_id` from the same caller) returns its first receipt;
//!  2. an answer to an earlier "which thread?" (`choice` + `pick`) resolves that durable choice,
//!     once (compare-and-set), even after a restart;
//!  3. explicit: a verified thread handle, or a session named by an agent on this Mac;
//!  4. routing: a cloud bot's recent conversation with the same agent, a product for an agent outside
//!     a project folder, the router for a topic (its scores are candidates and evidence only);
//!  5. otherwise `Core::decide`. Unclear means Ask, never a silent guess or a silent new thread.
//!
//! Ask stores the question in `am_pending`; the caller asks its user and calls back with the
//! choice id and a pick. It never has to repeat the question.
use crate::core::{AskOpts, CallerCtx, Core, Pick, Started};
use crate::vault::{Ingress, PendingClaim};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;

/// A question as it arrives (`mux_ask_peer`), already parsed and authenticated.
#[derive(Clone, Debug, Default)]
pub struct AskRequest {
    pub to: String,
    pub question: String,
    pub topic: Option<String>,
    /// A room named by the caller (created on the fly for agents on this Mac).
    pub room: Option<String>,
    /// A thread named explicitly: from a verified handle, or a session id from a local agent.
    pub session: Option<String>,
    pub via_handle: bool,
    pub new_session: bool,
    pub then: Option<String>,
    /// Attachments already stored (`media::save`).
    pub attachments: Vec<String>,
    /// The caller's idempotency key: a redelivery returns the first receipt.
    pub request_id: Option<String>,
    /// Answering an earlier Ask: (choice id, pick = "1".."n", a listed session id, or "new").
    pub choice: Option<(String, String)>,
    /// Optional per-task / per-plan model override.
    pub model: Option<String>,
    /// True once a `choiceKind: "profile"` prompt has already selected a concrete profile (even a primary id without `:`).
    pub profile_confirmed: bool,
    /// True when asking an agent to author a structured Plan Mode `.plan.md`.
    pub plan_mode: bool,
}

#[derive(Clone, Debug)]
pub enum AskResult {
    Ticket(String),
    /// "Is it fixed?": answered from the thread's record (milestone 3). No ticket, no one woken.
    Status(Value),
    /// Status first, then the requested work, once.
    Rerun { ticket: String, status: Value },
    /// Which thread? Nothing was created; the value is the response to show (`needs_choice`).
    Choice(Value),
}

impl Core {
    pub async fn handle_ask(self: &Arc<Self>, ctx: &CallerCtx, req: AskRequest) -> Result<AskResult> {
        let t0 = Instant::now();
        let rid = req.request_id.clone().map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
        if let Some(r) = &rid {
            if r.len() > 128 {
                bail!("request_id is too long (128 characters at most)");
            }
            match self.vault.ingress_claim(&ctx.agent, r)? {
                Ingress::New => {}
                Ingress::Done(receipt) => return self.receipt(&receipt),
                Ingress::InFlight => bail!("request {r} is already being handled; call again in a moment"),
            }
        }
        let out = if req.choice.is_some() { self.resolve_choice(ctx, &req, t0).await } else { self.route_ask(ctx, &req, t0).await };
        if let Some(r) = &rid {
            match &out {
                Ok(AskResult::Ticket(t)) | Ok(AskResult::Rerun { ticket: t, .. }) => self.vault.ingress_done(&ctx.agent, r, t)?,
                Ok(AskResult::Status(v)) => self.vault.ingress_done(&ctx.agent, r, &format!("st:{}", v["session"].as_str().unwrap_or("")))?,
                Ok(AskResult::Choice(v)) => self.vault.ingress_done(&ctx.agent, r, v["choice"].as_str().unwrap_or(""))?,
                Err(_) => self.vault.ingress_release(&ctx.agent, r)?,
            }
        }
        out
    }

    /// What a redelivered request gets back: its ticket, or its still-open choice.
    fn receipt(&self, receipt: &str) -> Result<AskResult> {
        // A status answer is recomputed: the record may have moved on since.
        if let Some(session) = receipt.strip_prefix("st:") {
            return Ok(AskResult::Status(self.status_of(session)?));
        }
        if receipt.starts_with("pc-") {
            let p = self.vault.pending(receipt)?.ok_or_else(|| anyhow!("unknown choice {receipt}"))?;
            if let Some(t) = p["consumedBy"].as_str().filter(|t| !t.starts_with("claim:")) {
                return self.receipt(t);
            }
            if p["request"]["kind"] == "profile" || p["request"]["kind"] == "bot" {
                return Ok(AskResult::Choice(profile_choice_view(&p, &p["options"])));
            }
            return Ok(AskResult::Choice(choice_view(&p, &p["options"], p["request"]["suggestNew"] == true)));
        }
        Ok(AskResult::Ticket(receipt.to_string()))
    }

    async fn route_ask(self: &Arc<Self>, ctx: &CallerCtx, req: &AskRequest, t0: Instant) -> Result<AskResult> {
        let local = !crate::providers::remote_access(&ctx.agent);
        let topic = req.topic.as_deref().map(str::trim).filter(|t| !t.is_empty());
        let mut evidence = json!({});
        let mut preset: Option<Pick> = req.session.clone().map(|s| Pick::Continue { session: s, reason: if req.via_handle { "handle" } else { "explicit" } });
        if preset.is_none() && !req.new_session && topic.is_none() && req.room.is_none() {
            if let Some(p) = ctx.parent.as_deref().filter(|p| !p.is_empty()) {
                if let Some(pt) = self.vault.ticket(p)? {
                    if let Some(ps) = pt["sessionId"].as_str().filter(|s| !s.is_empty()) {
                        preset = Some(Pick::Continue { session: ps.to_string(), reason: "parent-thread" });
                    }
                }
            }
        }
        let context_session = match &preset {
            Some(Pick::Continue { session, .. }) => Some(session.clone()),
            _ => None,
        };
        // Smart multi-profile family resolution: when the caller asks a generic family name
        // (e.g. `"grok"`, `"claude"`, `"chatgpt"`) and multiple profiles of that family exist:
        //   - if 1 profile of that family is in this thread -> auto-route to that profile;
        //   - if 0 or 2+ profiles are in this thread -> return structured `needs_choice` listing
        //     which profile to ask so the user/caller picks cleanly instead of guessing wrong!
        let want_fam = req.to.trim().trim_start_matches('@');
        let exact_custom_bot = !want_fam.is_empty()
            && self.vault.resolve_bot(want_fam).ok().flatten().is_some_and(|b| !b.is_default || want_fam.contains(':'));
        if !req.profile_confirmed && !exact_custom_bot && !want_fam.is_empty() && !want_fam.contains(':') {
            let providers = self.vault.providers()?;
            let fam_profiles: Vec<Value> = providers
                .into_iter()
                .filter(|p| {
                    let id = p["id"].as_str().unwrap_or("");
                    let fam = p["family"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| crate::providers::family_of(id));
                    fam.eq_ignore_ascii_case(want_fam)
                })
                .collect();
            if fam_profiles.len() > 1 {
                let in_thread: Vec<&Value> = match context_session.as_deref() {
                    Some(sess) => {
                        let members = self.vault.session_members(sess).unwrap_or_default();
                        fam_profiles
                            .iter()
                            .filter(|b| b["id"].as_str().is_some_and(|id| members.iter().any(|m| m == id)))
                            .collect()
                    }
                    None => vec![],
                };
                if in_thread.len() != 1 {
                    let candidates: Vec<&Value> = if in_thread.len() > 1 { in_thread } else { fam_profiles.iter().collect() };
                    let room_for_choice = match context_session.as_deref() {
                        Some(s) => self.vault.session_room(s)?.ok_or_else(|| anyhow!("unknown session '{s}'"))?,
                        None => self.resolve_room(ctx, req.room.as_deref())?,
                    };
                    let prof_options: Vec<Value> = candidates
                        .iter()
                        .map(|b| {
                            json!({
                                "profile": b["id"],
                                "bot": b["id"],
                                "name": b["name"],
                                "connectionMethod": b["connectionMethod"],
                                "description": b["description"],
                                "inThread": context_session.is_some() && candidates.len() < fam_profiles.len(),
                            })
                        })
                        .collect();
                    let stored_req = json!({
                        "kind": "profile",
                        "family": want_fam.to_lowercase(),
                        "to": req.to,
                        "question": req.question,
                        "topic": topic,
                        "session": context_session,
                        "newSession": req.new_session,
                        "then": req.then,
                        "model": req.model,
                        "attachments": req.attachments,
                        "planMode": req.plan_mode,
                    });
                    let decision_id = self.vault.record_decision(
                        &ctx.agent,
                        Some(&room_for_choice),
                        context_session.as_deref(),
                        "ask",
                        "ambiguous-profile",
                        &json!({"to": req.to, "family": want_fam, "candidates": prof_options.len()}),
                        t0.elapsed().as_millis() as i64,
                        None,
                        None,
                    )?;
                    let pid = self.vault.pending_create(&ctx.agent, &room_for_choice, &stored_req, &json!(prof_options), None)?;
                    self.vault.decision_set_pending(decision_id, &pid)?;
                    let p = self.vault.pending(&pid)?.ok_or_else(|| anyhow!("choice {pid} vanished"))?;
                    return Ok(AskResult::Choice(profile_choice_view(&p, &p["options"])));
                }
            }
        }
        let mut room_hint: Option<String> = None;
        let inferred_repo = crate::router::extract_repo_path(&req.question);
        let inferred_product = crate::router::infer_product_identity(topic, &req.question, inferred_repo.as_deref());
        let has_project_signal = inferred_repo.is_some() || inferred_product.is_some();

        // A cloud bot asking someone it has just been talking with goes back to that conversation and
        // its product — unless that pair was in Inbox or the new message names a different product.
        let pair = if !local && preset.is_none() && req.room.is_none() && !self.in_project(ctx) {
            match self.resolve_agent_in(&req.to, context_session.as_deref()) {
                Ok(peer) => self.vault.recent_pair_session(&ctx.agent, &peer, 7)?.filter(|(_, r)| {
                    if !has_project_signal {
                        return true;
                    }
                    let room_title = self
                        .vault
                        .room(r)
                        .ok()
                        .flatten()
                        .and_then(|v| v["title"].as_str().map(String::from))
                        .unwrap_or_default();
                    if room_title.eq_ignore_ascii_case("Inbox") {
                        return false;
                    }
                    match &inferred_product {
                        Some(prod) => room_title.to_lowercase().contains(&prod.to_lowercase()),
                        None => true,
                    }
                }),
                Err(_) => None,
            }
        } else {
            None
        };
        if let Some((s, r)) = &pair {
            room_hint = Some(r.clone());
            if topic.is_none() && !req.new_session {
                preset = Some(Pick::Continue { session: s.clone(), reason: "recent-pair" });
            }
        } else if let Some(r) = &req.room {
            if local {
                room_hint = Some(match self.vault.find_room(r)? {
                    Some(id) => id,
                    None => self.vault.create_room(r)?,
                });
            } else {
                // Cloud bot provided a room hint: resolve existing product room or create a clean product room
                // (never allowing Inbox or path-like names).
                let clean = crate::router::infer_product_identity(Some(r), &req.question, inferred_repo.as_deref())
                    .unwrap_or_else(|| r.trim().to_string());
                if !clean.eq_ignore_ascii_case("Inbox") && !clean.contains('/') && !clean.contains('\\') {
                    let id = match self.vault.find_room(&clean)? {
                        Some(existing) => {
                            if let Some(rp) = &inferred_repo {
                                let _ = self.vault.attach_workspace_if_empty(&existing, rp);
                            }
                            existing
                        }
                        None => {
                            let created = self.vault.create_room_with_workspace(&clean, inferred_repo.as_deref())?;
                            self.emit("room", json!({"id": created}));
                            created
                        }
                    };
                    room_hint = Some(id);
                }
            }
        } else if preset.is_none() && !self.in_project(ctx) && (local || has_project_signal) {
            // An agent outside a project folder (or a cloud bot referencing a real product/repo):
            // route into the matching product room, or initialize one using standard product naming.
            let recent = if local {
                self.vault.setting(&format!("agent.{}.room", ctx.agent))?.filter(|r| self.vault.room(r).ok().flatten().is_some())
            } else {
                None
            };
            if topic.is_some() || recent.is_none() || !local {
                match crate::router::route_product(&self.vault, &ctx.agent, topic, &req.question, local).await? {
                    crate::router::ProductRoute::Use { room, repo_path, .. } => {
                        if let Some(rp) = repo_path {
                            let _ = self.vault.attach_workspace_if_empty(&room, &rp);
                        }
                        room_hint = Some(room);
                    }
                    crate::router::ProductRoute::New { name, repo_path } => {
                        let id = match self.vault.find_room(&name)? {
                            Some(existing) => {
                                if let Some(rp) = repo_path {
                                    let _ = self.vault.attach_workspace_if_empty(&existing, &rp);
                                }
                                existing
                            }
                            None => {
                                let created = self.vault.create_room_with_workspace(&name, repo_path.as_deref())?;
                                self.emit("room", json!({"id": created}));
                                created
                            }
                        };
                        room_hint = Some(id);
                    }
                    crate::router::ProductRoute::Ask { options, suggested } => {
                        return Ok(AskResult::Choice(json!({"status": "needs_choice", "choice": "product", "topic": topic, "products": options, "suggestedNewProduct": suggested,
                            "note": "AgentMux isn't sure which product this is about. Ask the user which one (or the suggested new name, or a name of their own), then call mux_ask_peer again with the same question and `room` set to that product's name."})));
                    }
                }
            }
        }
        // A topic with no thread named: the router proposes, the decision disposes.
        if let (Some(t), None, false) = (topic, &preset, req.new_session) {
            if let Some(room) = self.lookup_room(ctx, room_hint.as_deref())? {
                match crate::router::route_with_context(
                    &self.vault,
                    &ctx.agent,
                    &room,
                    t,
                    &req.question,
                    &ctx.cwd,
                    context_session.as_deref(),
                )
                .await?
                {
                    crate::router::Route::Use { session, method, confidence } => {
                        evidence = json!({"router": method, "confidence": confidence});
                        // A bot only continues threads it took part in: a match on another's thread is no match.
                        if local || self.vault.took_part(&session, &ctx.agent)? {
                            preset = Some(Pick::Continue { session, reason: "routed" });
                        } else if let Some((s, _)) = &pair {
                            preset = Some(Pick::Continue { session: s.clone(), reason: "recent-pair" });
                        }
                    }
                    // A bot in a recent conversation with this agent stays in it unless the topic
                    // clearly names another of its threads: that conversation is its bound chat.
                    crate::router::Route::Ask { log_id, .. } if pair.is_some() => {
                        evidence = json!({"router": "unsure", "routeLogId": log_id, "kept": "recent-pair"});
                        preset = pair.as_ref().map(|(s, _)| Pick::Continue { session: s.clone(), reason: "recent-pair" });
                    }
                    crate::router::Route::Ask { options, log_id, suggest_new } => {
                        let options = self.visible_options(ctx, options)?;
                        evidence = json!({"router": "asked", "routeLogId": log_id});
                        if !options.is_empty() {
                            preset = Some(Pick::Ask { options, reason: "router-unsure", route_log_id: Some(log_id), suggest_new });
                        }
                    }
                    crate::router::Route::New if pair.is_some() => {
                        preset = pair.as_ref().map(|(s, _)| Pick::Continue { session: s.clone(), reason: "recent-pair" });
                    }
                    // No thread in the room to confuse it with: `decide` starts one.
                    crate::router::Route::New => {}
                }
            }
        }
        let opts = AskOpts { topic: topic.map(String::from), new_session: req.new_session, attachments: req.attachments.clone(), evidence: Some(evidence), t0: Some(t0), intent_check: true, model: req.model.clone(), note: false, profile_confirmed: req.profile_confirmed, plan_mode: req.plan_mode };
        let hint = room_hint.as_deref().or(req.room.as_deref());
        if !matches!(preset, Some(Pick::Ask { .. })) {
            let sess_hint = match &preset {
                Some(Pick::Continue { session, .. }) => Some(session.as_str()),
                _ => None,
            };
            self.preflight_ping(&req.to, req.profile_confirmed, sess_hint).await?;
        }
        match self.start_ticket_decided(ctx, hint, preset, &req.to, &req.question, req.then.clone(), &opts)? {
            Started::Ticket(t) => Ok(AskResult::Ticket(t)),
            Started::Status { view, .. } => Ok(AskResult::Status(view)),
            Started::Rerun { ticket, status } => Ok(AskResult::Rerun { ticket, status }),
            Started::Ask { room, options, route_log_id, suggest_new, decision_id } => {
                let options = self.visible_options(ctx, options)?;
                // The question needs a room to wait in; asking writes nothing else.
                let room = match room {
                    Some(r) => r,
                    None => self.resolve_room(ctx, hint)?,
                };
                let request = json!({"to": req.to, "question": req.question, "topic": topic, "then": req.then,
                                     "attachments": req.attachments, "suggestNew": suggest_new,
                                     "profileConfirmed": req.profile_confirmed, "model": req.model, "planMode": req.plan_mode});
                let id = self.vault.pending_create(&ctx.agent, &room, &request, &json!(options), route_log_id)?;
                self.vault.decision_set_pending(decision_id, &id)?;
                let p = self.vault.pending(&id)?.ok_or_else(|| anyhow!("choice {id} vanished"))?;
                Ok(AskResult::Choice(choice_view(&p, &p["options"], suggest_new)))
            }
        }
    }

    /// The caller answers an earlier Ask. One resolution per choice (a double tap gets the same
    /// ticket); the stored question is used, so the caller doesn't repeat it.
    async fn resolve_choice(self: &Arc<Self>, ctx: &CallerCtx, req: &AskRequest, t0: Instant) -> Result<AskResult> {
        let (id, pick) = req.choice.clone().unwrap_or_default();
        let token = match self.vault.pending_claim(&id, &ctx.agent)? {
            PendingClaim::Claimed(t) => t,
            PendingClaim::Done(receipt) => return self.receipt(&receipt),
            PendingClaim::InFlight => bail!("choice {id} is being resolved right now"),
            PendingClaim::Expired => bail!("choice {id} has expired (24 hours); ask again"),
            PendingClaim::NotFound => bail!("unknown choice '{id}'"),
        };
        let out = async {
            let p = self.vault.pending(&id)?.ok_or_else(|| anyhow!("unknown choice '{id}'"))?;
            let r = &p["request"];
            let options = p["options"].as_array().cloned().unwrap_or_default();
            let pick = pick.trim();

            if r["kind"] == "profile" || r["kind"] == "bot" {
                let by_index = pick.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|i| options.get(i));
                let o = by_index
                    .or_else(|| {
                        options.iter().find(|o| {
                            o["profile"].as_str().is_some_and(|b| b.eq_ignore_ascii_case(pick))
                                || o["bot"].as_str().is_some_and(|b| b.eq_ignore_ascii_case(pick))
                                || o["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(pick))
                        })
                    })
                    .ok_or_else(|| anyhow!("pick must be one of 1..{} (or a listed profile id/name)", options.len()))?;
                let chosen_profile = o["profile"]
                    .as_str()
                    .or_else(|| o["bot"].as_str())
                    .unwrap_or("")
                    .to_string();
                let next_req = AskRequest {
                    to: chosen_profile,
                    question: r["question"].as_str().unwrap_or("").to_string(),
                    topic: r["topic"].as_str().map(String::from),
                    room: p["room"].as_str().map(String::from),
                    session: r["session"].as_str().map(String::from),
                    via_handle: false,
                    new_session: r["newSession"] == true,
                    then: r["then"].as_str().map(String::from),
                    attachments: r["attachments"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                        .unwrap_or_default(),
                    request_id: None,
                    choice: None,
                    model: r["model"].as_str().map(String::from),
                    profile_confirmed: true,
                    plan_mode: r["planMode"] == true,
                };
                return match Box::pin(self.route_ask(ctx, &next_req, t0)).await? {
                    AskResult::Ticket(t) => Ok((t.clone(), AskResult::Ticket(t))),
                    AskResult::Rerun { ticket, status } => Ok((ticket.clone(), AskResult::Rerun { ticket, status })),
                    AskResult::Status(view) => {
                        let s = view["session"].as_str().unwrap_or("").to_string();
                        Ok((format!("st:{s}"), AskResult::Status(view)))
                    }
                    AskResult::Choice(v) => {
                        let cid = v["choice"].as_str().unwrap_or("").to_string();
                        Ok((cid, AskResult::Choice(v)))
                    }
                };
            }

            let chosen = if pick.eq_ignore_ascii_case("new") {
                None
            } else {
                let by_index = pick.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|i| options.get(i));
                let o = by_index.or_else(|| options.iter().find(|o| o["session"] == pick)).ok_or_else(|| anyhow!("pick must be one of 1..{} (or a listed session id), or \"new\"", options.len()))?;
                Some(o["session"].as_str().unwrap_or("").to_string())
            };
            if let Some(log) = p["routeLogId"].as_i64() {
                crate::router::resolve_id(&self.vault, log, chosen.as_deref().unwrap_or("new"))?;
            }
            let topic = r["topic"].as_str().map(String::from);
            let preset = match chosen {
                Some(s) => Pick::Continue { session: s, reason: "choice" },
                None => {
                    let title = topic.clone().unwrap_or_default();
                    let title = if title.is_empty() { format!("{} ↔ {}", self.vault.agent_name(&ctx.agent), self.vault.agent_name(r["to"].as_str().unwrap_or(""))) } else { title };
                    Pick::StartNew { title, reason: "choice-new" }
                }
            };
            let attachments = r["attachments"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let opts = AskOpts { topic: topic.clone(), attachments, evidence: Some(json!({"choice": id, "pick": pick, "topic": topic})), t0: Some(t0), intent_check: true, model: r["model"].as_str().map(String::from), profile_confirmed: r["profileConfirmed"] == true, plan_mode: r["planMode"] == true, ..Default::default() };
            let to_str = r["to"].as_str().unwrap_or("");
            let sess_hint = match &preset {
                Pick::Continue { session, .. } => Some(session.as_str()),
                _ => None,
            };
            self.preflight_ping(to_str, opts.profile_confirmed, sess_hint).await?;
            match self.start_ticket_decided(ctx, p["room"].as_str(), Some(preset), to_str, r["question"].as_str().unwrap_or(""), r["then"].as_str().map(String::from), &opts)? {
                Started::Ticket(t) => Ok((t.clone(), AskResult::Ticket(t))),
                Started::Rerun { ticket, status } => Ok((ticket.clone(), AskResult::Rerun { ticket, status })),
                Started::Status { session, view } => Ok((format!("st:{session}"), AskResult::Status(view))),
                Started::Ask { .. } => bail!("internal error: a chosen thread was not accepted"),
            }
        }
        .await;
        match out {
            Ok((receipt, result)) => {
                self.vault.pending_finish(&id, &token, &receipt)?;
                Ok(result)
            }
            Err(e) => {
                self.vault.pending_release(&id, &token)?;
                Err(e)
            }
        }
    }

    /// The options a caller may see: a cloud bot only its own threads (titles and state of other
    /// threads are not its to read).
    fn visible_options(&self, ctx: &CallerCtx, options: Vec<Value>) -> Result<Vec<Value>> {
        if !crate::providers::remote_access(&ctx.agent) {
            return Ok(options);
        }
        let mut out = vec![];
        for o in options {
            if self.vault.took_part(o["session"].as_str().unwrap_or(""), &ctx.agent)? {
                out.push(o);
            }
        }
        Ok(out)
    }
}

/// The `needs_choice` response for a pending choice row.
fn choice_view(p: &Value, options: &Value, suggest_new: bool) -> Value {
    let mut opts: Vec<Value> = options
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(i, mut o)| {
            o["pick"] = json!((i + 1).to_string());
            o
        })
        .collect();
    opts.push(json!({"pick": "new", "thread": "A new thread"}));
    json!({"status": "needs_choice", "choice": p["id"], "topic": p["request"]["topic"], "options": opts,
           "suggested": if suggest_new { json!("new") } else { Value::Null }, "expiresAt": p["expiresAt"],
           "note": "AgentMux isn't sure which thread this belongs to. Ask the user which one (show them the options), then call mux_ask_peer with `choice` set to this id and `pick` set to their answer (an option's number, or \"new\"). You don't need to repeat the question."})
}

/// The `needs_choice` response when a provider family name is ambiguous across multiple profiles.
fn profile_choice_view(p: &Value, options: &Value) -> Value {
    let opts: Vec<Value> = options
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(i, mut o)| {
            o["pick"] = json!((i + 1).to_string());
            o
        })
        .collect();
    let family = p["request"]["family"].as_str().unwrap_or("provider");
    json!({
        "status": "needs_choice",
        "choiceKind": "profile",
        "family": family,
        "choice": p["id"],
        "options": opts,
        "expiresAt": p["expiresAt"],
        "note": format!("Several {family} profiles exist and it isn't clear which profile you mean. Ask the user which profile to use (show them the numbered options), then call mux_ask_peer with `choice` set to this id and `pick` set to their answer (1..N or the profile id). You don't need to repeat the question.")
    })
}
