//! Thread-to-thread notes (release 2, step A). From any thread: "send this to the Suchok auth thread
//! and have it prepare a plan". A note is addressed to a THREAD, not an agent:
//!
//!  1. the target thread is a handle (`wsh_…`), a session id (agents on this Mac), or a description
//!     matched against "room › thread" titles. One clear winner is used; otherwise the caller gets a
//!     one-tap `needs_choice` (stored in `am_pending`, answered with `choice` + `pick`). Never a guess,
//!     never a new thread created silently;
//!  2. the thread's owner is woken: the agent whose chat is most recently bound to it (it may be the
//!     sender itself, in another folder), else the agent that last worked there, else the sender;
//!  3. the note's text is the instruction. No modes: the agent does what it says, with the
//!     permissions that thread normally has (Fahim, 2026-11-30);
//!  4. when it answers, a short summary lands in the sender's thread and the sender gets a notice
//!     (`mux_updates`). Nothing interrupts the sender.
use crate::core::{AskOpts, CallerCtx, Core, Pick, Started};
use crate::vault::{Ingress, PendingClaim};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

/// A note as it arrives (`mux_send_note`).
#[derive(Clone, Debug, Default)]
pub struct NoteRequest {
    /// `wsh_…` handle, session id, or a description ("Suchok auth").
    pub to_thread: String,
    pub text: String,
    /// Already stored (`media::save`).
    pub attachments: Vec<String>,
    pub request_id: Option<String>,
    /// Answering an earlier needs_choice: (choice id, pick = "1".."n" or a listed session id).
    pub choice: Option<(String, String)>,
}

#[derive(Clone, Debug)]
pub enum NoteResult {
    /// Delivered: the ticket that carries it, and the thread it went to.
    Sent { ticket: String, session: String },
    /// Which thread? Nothing was created; the value is the response to show.
    Choice(Value),
}

const STOP: &[&str] = &["the", "thread", "threads", "send", "to", "a", "an", "of", "for", "in", "on", "note", "this", "that", "and", "my", "chat", "conversation"];

fn words(s: &str) -> HashSet<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 2 && !STOP.contains(w))
        .map(String::from)
        .collect()
}

impl Core {
    /// "Room › thread", how threads are named to people and agents.
    pub fn thread_label(&self, session: &str) -> String {
        let title = self.vault.session_title(session).ok().flatten().unwrap_or_default();
        let room = self.vault.session_room(session).ok().flatten().and_then(|r| self.vault.room(&r).ok().flatten()).and_then(|r| r["title"].as_str().map(String::from)).unwrap_or_default();
        match (room.is_empty(), title.is_empty()) {
            (false, false) => format!("{room} › {title}"),
            (false, true) => room,
            _ => title,
        }
    }

    /// The thread the caller is working in: the woken run's ticket, else its bound chat in this folder.
    fn caller_session(&self, ctx: &CallerCtx) -> Option<String> {
        if let Some(p) = ctx.parent.as_deref().filter(|p| !p.is_empty()) {
            if let Ok(Some(t)) = self.vault.ticket(p) {
                return t["sessionId"].as_str().map(String::from);
            }
        }
        let root = crate::context::workspace_root(Path::new(&ctx.cwd));
        self.vault.active_thread(&ctx.agent, &root.to_string_lossy()).ok().flatten().and_then(|(_, s)| s)
    }

    pub async fn handle_note(self: &Arc<Self>, ctx: &CallerCtx, req: NoteRequest) -> Result<NoteResult> {
        let t0 = Instant::now();
        let rid = req.request_id.clone().map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
        if let Some(r) = &rid {
            if r.len() > 128 {
                bail!("request_id is too long (128 characters at most)");
            }
            match self.vault.ingress_claim(&ctx.agent, &format!("note:{r}"))? {
                Ingress::New => {}
                Ingress::Done(receipt) => return self.note_receipt(&receipt),
                Ingress::InFlight => bail!("request {r} is already being handled; call again in a moment"),
            }
        }
        let out = if req.choice.is_some() { self.note_choice(ctx, &req, t0) } else { self.note_route(ctx, &req, t0) };
        if let Some(r) = &rid {
            let key = format!("note:{r}");
            match &out {
                Ok(NoteResult::Sent { ticket, .. }) => self.vault.ingress_done(&ctx.agent, &key, ticket)?,
                Ok(NoteResult::Choice(v)) => self.vault.ingress_done(&ctx.agent, &key, v["choice"].as_str().unwrap_or(""))?,
                Err(_) => self.vault.ingress_release(&ctx.agent, &key)?,
            }
        }
        out
    }

    fn note_receipt(&self, receipt: &str) -> Result<NoteResult> {
        if receipt.starts_with("pc-") {
            let p = self.vault.pending(receipt)?.ok_or_else(|| anyhow!("unknown choice {receipt}"))?;
            if let Some(t) = p["consumedBy"].as_str().filter(|t| !t.starts_with("claim:")) {
                return self.note_receipt(t);
            }
            return Ok(NoteResult::Choice(note_choice_view(&p)));
        }
        let t = self.vault.ticket(receipt)?.ok_or_else(|| anyhow!("unknown ticket {receipt}"))?;
        Ok(NoteResult::Sent { ticket: receipt.to_string(), session: t["sessionId"].as_str().unwrap_or("").to_string() })
    }

    /// Threads the caller may send to: everything for agents on this Mac; a cloud bot only threads it took part in.
    fn note_candidates(&self, ctx: &CallerCtx) -> Result<Vec<Value>> {
        let remote = crate::providers::remote_access(&ctx.agent);
        let mut out = vec![];
        for room in self.vault.room_ids()? {
            let rtitle = self.vault.room(&room)?.and_then(|r| r["title"].as_str().map(String::from)).unwrap_or_default();
            for s in self.vault.session_list(&room)? {
                let sid = s["session"].as_str().unwrap_or("").to_string();
                if remote && !self.vault.took_part(&sid, &ctx.agent)? {
                    continue;
                }
                let name = s["name"].as_str().unwrap_or("");
                out.push(json!({"session": sid, "room": room, "thread": if name.is_empty() { rtitle.clone() } else { format!("{rtitle} › {name}") },
                                "lastActivity": s["lastActivity"]}));
            }
        }
        Ok(out)
    }

    fn note_route(self: &Arc<Self>, ctx: &CallerCtx, req: &NoteRequest, t0: Instant) -> Result<NoteResult> {
        if req.text.trim().is_empty() {
            bail!("text is required: what the note says (it is the instruction for that thread's agent)");
        }
        let target = req.to_thread.trim();
        if target.is_empty() {
            bail!("to_thread is required: a thread handle (wsh_…) or a description like \"Suchok auth\"");
        }
        let local = !crate::providers::remote_access(&ctx.agent);
        // Exact: a handle, or a session id from an agent on this Mac.
        if target.starts_with("wsh_") {
            let s = crate::handles::verify(&self.vault, target, &ctx.agent)?;
            return self.note_deliver(ctx, &s, req, t0, "handle");
        }
        if local && self.vault.session_room(target)?.is_some() {
            return self.note_deliver(ctx, target, req, t0, "explicit");
        }
        // A description: score "room › thread" titles by the words they share with it.
        let want = words(target);
        if want.is_empty() {
            bail!("say which thread, e.g. \"Suchok auth\" (mux_sessions lists threads)");
        }
        let mine = self.caller_session(ctx);
        let mut scored: Vec<(usize, Value)> = self
            .note_candidates(ctx)?
            .into_iter()
            .filter(|c| mine.as_deref() != c["session"].as_str())
            .map(|c| (words(c["thread"].as_str().unwrap_or("")).intersection(&want).count(), c))
            .filter(|(n, _)| *n > 0)
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1["lastActivity"].as_str().cmp(&a.1["lastActivity"].as_str())));
        let Some((top, best)) = scored.first().cloned() else {
            bail!("no thread matches \"{target}\" (mux_sessions lists threads; a note goes to an existing thread)");
        };
        let second = scored.get(1).map(|(n, _)| *n).unwrap_or(0);
        // A clear winner: covers at least half the description's words, and beats every other thread.
        if top * 2 >= want.len() && top > second {
            let s = best["session"].as_str().unwrap_or("").to_string();
            return self.note_deliver(ctx, &s, req, t0, "matched");
        }
        let options: Vec<Value> = scored.into_iter().take(5).map(|(_, c)| c).collect();
        let room = options[0]["room"].as_str().unwrap_or("").to_string();
        let request = json!({"kind": "note", "toThread": target, "text": req.text, "attachments": req.attachments});
        let id = self.vault.pending_create(&ctx.agent, &room, &request, &json!(options), None)?;
        self.vault.record_decision(&ctx.agent, Some(&room), None, "ask", "note-unclear", &json!({"note": true, "toThread": target}), t0.elapsed().as_millis() as i64, None, Some(&id))?;
        let p = self.vault.pending(&id)?.ok_or_else(|| anyhow!("choice {id} vanished"))?;
        Ok(NoteResult::Choice(note_choice_view(&p)))
    }

    fn note_choice(self: &Arc<Self>, ctx: &CallerCtx, req: &NoteRequest, t0: Instant) -> Result<NoteResult> {
        let (id, pick) = req.choice.clone().unwrap_or_default();
        let token = match self.vault.pending_claim(&id, &ctx.agent)? {
            PendingClaim::Claimed(t) => t,
            PendingClaim::Done(receipt) => return self.note_receipt(&receipt),
            PendingClaim::InFlight => bail!("choice {id} is being resolved right now"),
            PendingClaim::Expired => bail!("choice {id} has expired (24 hours); send the note again"),
            PendingClaim::NotFound => bail!("unknown choice '{id}'"),
        };
        let out = (|| {
            let p = self.vault.pending(&id)?.ok_or_else(|| anyhow!("unknown choice '{id}'"))?;
            let r = &p["request"];
            if r["kind"] != "note" {
                bail!("choice {id} is for mux_ask_peer, not a note");
            }
            let options = p["options"].as_array().cloned().unwrap_or_default();
            let pick = pick.trim();
            let by_index = pick.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|i| options.get(i));
            let o = by_index
                .or_else(|| options.iter().find(|o| o["session"] == pick))
                .ok_or_else(|| anyhow!("pick must be one of 1..{} (or a listed session id); a note goes to an existing thread", options.len()))?;
            let session = o["session"].as_str().unwrap_or("").to_string();
            let stored = NoteRequest {
                to_thread: session.clone(),
                text: r["text"].as_str().unwrap_or("").to_string(),
                attachments: r["attachments"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
                ..Default::default()
            };
            self.note_deliver(ctx, &session, &stored, t0, "choice")
        })();
        match out {
            Ok(NoteResult::Sent { ticket, session }) => {
                self.vault.pending_finish(&id, &token, &ticket)?;
                Ok(NoteResult::Sent { ticket, session })
            }
            Ok(other) => {
                self.vault.pending_release(&id, &token)?;
                Ok(other)
            }
            Err(e) => {
                self.vault.pending_release(&id, &token)?;
                Err(e)
            }
        }
    }

    /// Deliver into `session`: a ticket for its owner, framed with where the note came from.
    fn note_deliver(self: &Arc<Self>, ctx: &CallerCtx, session: &str, req: &NoteRequest, t0: Instant, reason: &'static str) -> Result<NoteResult> {
        let to_room = self.vault.session_room(session)?.ok_or_else(|| anyhow!("unknown thread '{session}'"))?;
        let from_session = self.caller_session(ctx);
        if from_session.as_deref() == Some(session) {
            bail!("that's the thread you're in; a note goes to another thread");
        }
        // Owner: the chat bound to that thread, else whoever last worked there, else the sender.
        let owner = match self.vault.thread_owner(session)? {
            Some(a) => a,
            None => match self.vault.latest_ticket_in(session)? {
                Some(t) => t["to"].as_str().filter(|a| *a != "user").unwrap_or(&ctx.agent).to_string(),
                None => ctx.agent.clone(),
            },
        };
        let from_room = from_session.as_deref().and_then(|s| self.vault.session_room(s).ok().flatten());
        let from_label = match from_session.as_deref() {
            Some(s) => format!("the thread {}", self.thread_label(s)),
            None => "another thread".to_string(),
        };
        let question = format!("Note from {from_label} (@{}):\n\n{}", ctx.agent, req.text.trim());
        let opts = AskOpts {
            attachments: req.attachments.clone(),
            evidence: Some(json!({"note": true, "from": from_session, "how": reason})),
            t0: Some(t0),
            intent_check: false,
            note: true,
            ..Default::default()
        };
        let preset = Pick::Continue { session: session.to_string(), reason: "note" };
        let ticket = match self.start_ticket_decided(ctx, Some(&to_room), Some(preset), &owner, &question, None, &opts)? {
            Started::Ticket(t) | Started::Rerun { ticket: t, .. } => t,
            other => bail!("internal error: a note wasn't delivered ({other:?})"),
        };
        self.vault.note_create(&ticket, &ctx.agent, from_session.as_deref(), from_room.as_deref(), session, &to_room, req.text.trim())?;
        Ok(NoteResult::Sent { ticket, session: session.to_string() })
    }

    /// A note's thread answered: a short summary into the sender's thread and a notice for the sender.
    pub(crate) fn note_answer_back(self: &Arc<Self>, ticket_id: &str, status: &str, text: &str) -> Result<()> {
        let Some(n) = self.vault.note_for_ticket(ticket_id)? else { return Ok(()) };
        if !self.vault.note_answered(ticket_id)? {
            return Ok(()); // already linked back (a repeated finish)
        }
        let label = self.thread_label(n["toSession"].as_str().unwrap_or(""));
        let by = n["by"].as_str().unwrap_or("");
        let line = match status {
            "answered" => format!("{label} answered your note: {}", crate::memory::clip(text, 600)),
            _ => format!("{label} couldn't act on your note: {}", crate::memory::clip(text, 300)),
        };
        if let (Some(fs), Some(fr)) = (n["fromSession"].as_str(), n["fromRoom"].as_str()) {
            let msg = self.vault.add_message(fs, fr, "agentmux", Some(by), "system", &line, None, Some(ticket_id))?;
            self.emit("message", msg);
            self.vault.add_thread_notice(by, fr, Some(fs), &line)?;
            let _ = self.vault.export_markdown(fr);
        } else {
            self.vault.add_thread_notice(by, n["toRoom"].as_str().unwrap_or(""), n["toSession"].as_str(), &line)?;
        }
        Ok(())
    }
}

/// The `needs_choice` response for a note's pending choice.
fn note_choice_view(p: &Value) -> Value {
    let opts: Vec<Value> = p["options"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(i, o)| json!({"pick": (i + 1).to_string(), "thread": o["thread"], "session": o["session"], "lastActivity": o["lastActivity"]}))
        .collect();
    json!({"status": "needs_choice", "choice": p["id"], "options": opts, "expiresAt": p["expiresAt"],
           "note": "AgentMux isn't sure which thread this note is for. Show the user the options, then call mux_send_note with `choice` set to this id and `pick` set to their answer (an option's number). You don't need to repeat the note."})
}
