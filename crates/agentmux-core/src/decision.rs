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
            return Ok(AskResult::Choice(choice_view(&p, &p["options"], p["request"]["suggestNew"] == true)));
        }
        Ok(AskResult::Ticket(receipt.to_string()))
    }

    async fn route_ask(self: &Arc<Self>, ctx: &CallerCtx, req: &AskRequest, t0: Instant) -> Result<AskResult> {
        let local = !crate::providers::remote_access(&ctx.agent);
        let topic = req.topic.as_deref().map(str::trim).filter(|t| !t.is_empty());
        let mut evidence = json!({});
        let mut preset: Option<Pick> = req.session.clone().map(|s| Pick::Continue { session: s, reason: if req.via_handle { "handle" } else { "explicit" } });
        let mut room_hint: Option<String> = None;
        // A cloud bot asking someone it has just been talking with goes back to that conversation and
        // its product (a topic can still pick another of its threads there).
        let pair = if !local && preset.is_none() && req.room.is_none() && !self.in_project(ctx) {
            match self.resolve_agent(&req.to) {
                Ok(peer) => self.vault.recent_pair_session(&ctx.agent, &peer, 7)?,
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
            room_hint = Some(match self.vault.find_room(r)? {
                Some(id) => id,
                None if local => self.vault.create_room(r)?,
                None => bail!("unknown room '{r}'"),
            });
        } else if preset.is_none() && local && !self.in_project(ctx) {
            // An agent outside a project folder: which product, from the conversation.
            let recent = self.vault.setting(&format!("agent.{}.room", ctx.agent))?.filter(|r| self.vault.room(r).ok().flatten().is_some());
            if topic.is_some() || recent.is_none() {
                match crate::router::route_product(&self.vault, &ctx.agent, topic, &req.question, true).await? {
                    crate::router::ProductRoute::Use { room, .. } => room_hint = Some(room),
                    crate::router::ProductRoute::New { name } => {
                        room_hint = Some(match self.vault.find_room(&name)? {
                            Some(id) => id,
                            None => self.vault.create_room(&name)?,
                        })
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
                match crate::router::route(&self.vault, &ctx.agent, &room, t, &req.question).await? {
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
        let opts = AskOpts { topic: topic.map(String::from), new_session: req.new_session, attachments: req.attachments.clone(), evidence: Some(evidence), t0: Some(t0), intent_check: true, note: false };
        let hint = room_hint.as_deref().or(req.room.as_deref());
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
                                     "attachments": req.attachments, "suggestNew": suggest_new});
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
            let opts = AskOpts { topic, attachments, evidence: Some(json!({"choice": id, "pick": pick})), t0: Some(t0), intent_check: true, ..Default::default() };
            match self.start_ticket_decided(ctx, p["room"].as_str(), Some(preset), r["to"].as_str().unwrap_or(""), r["question"].as_str().unwrap_or(""), r["then"].as_str().map(String::from), &opts)? {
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
