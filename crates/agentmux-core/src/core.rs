use crate::{config, context, vault::Vault, wakers, webhook};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Notify};

/// How a question chooses its session (see `Core::decide`).
#[derive(Clone, Debug, Default)]
pub struct AskOpts {
    /// What the conversation is about, e.g. "release plan". Same topic → same session.
    pub topic: Option<String>,
    /// Start a fresh session even if one on this topic exists.
    pub new_session: bool,
    /// Attachments already stored (`media::save`), linked to the question's message.
    pub attachments: Vec<String>,
    /// What led to the decision (router scores, the pending choice answered), for `am_decision`.
    pub evidence: Option<Value>,
    /// When handling of this request began, for the decision's `elapsed_ms`.
    pub t0: Option<Instant>,
    /// Check the message's intent on an existing thread (milestone 3): a status question is
    /// answered from the record without a ticket; "status + do it again" gets both. Set for agents'
    /// questions (MCP); the app's own messages always go to the agent.
    pub intent_check: bool,
    /// A thread note (`notes.rs`): addressed to a thread, not an agent. Its owner may be the asking
    /// agent itself (another chat of it, in another folder); the caller's own chat binding, current
    /// product and git snapshot are left alone; one open note per target thread.
    pub note: bool,
}

/// Where a question goes: the one decision every new question gets before anything is created.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    /// Continue this thread (`reason`: explicit, handle, choice, topic, bound-chat, pair, …).
    Continue { session: String, reason: &'static str },
    /// Start a new thread with this title. Only for an explicit request, a confirmed choice, the
    /// human in the app, or a room with no thread to confuse it with.
    StartNew { title: String, reason: &'static str },
    /// Not clear: ask which thread (`options`, plus "new"). Nothing is created.
    Ask { options: Vec<Value>, reason: &'static str, route_log_id: Option<i64>, suggest_new: bool },
}

/// What `Core::start_ticket_decided` did.
#[derive(Clone, Debug)]
pub enum Started {
    Ticket(String),
    /// A status question answered from the thread's record: nothing created, no one woken.
    Status { session: String, view: Value },
    /// Status first, then the work it asked for, once.
    Rerun { ticket: String, status: Value },
    /// Nothing was created; `room` is where the question would go (None: no room yet).
    Ask { room: Option<String>, options: Vec<Value>, route_log_id: Option<i64>, suggest_new: bool, decision_id: i64 },
}

/// Who is calling: set once per connection from the shim's hello line.
#[derive(Clone, Debug, Default)]
pub struct CallerCtx {
    pub agent: String,
    pub cwd: String,
    pub hop: i64,
    /// The ticket whose woken run is making this call (`AGENTMUX_TICKET`), if any. Questions it asks
    /// inherit that ticket's read-only flag.
    pub parent: Option<String>,
}

/// This process, as the owner of the outbox effects it drives (leases name it).
fn owner() -> &'static str {
    static OWNER: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    OWNER.get_or_init(|| format!("{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()))
}

pub struct Core {
    pub vault: Arc<Vault>,
    notifiers: Mutex<HashMap<String, Arc<Notify>>>,
    events: broadcast::Sender<Value>,
}

impl Core {
    pub fn new() -> Result<Arc<Self>> {
        Ok(Self::with_vault(Arc::new(Vault::open()?)))
    }

    pub fn with_vault(vault: Arc<Vault>) -> Arc<Self> {
        let (events, _) = broadcast::channel(256);
        Arc::new(Core { vault, notifiers: Mutex::new(HashMap::new()), events })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    pub fn emit(&self, kind: &str, data: Value) {
        let _ = self.events.send(json!({"kind": kind, "data": data}));
    }

    /// A thread is a group chat: everyone who took part hears about each new question, answer or
    /// note, except the two agents it's between (they already have it). Shown in mux_updates and
    /// the Claude Code hook.
    pub fn notify_thread(&self, session: &str, room: &str, actor: &str, partner: Option<&str>, text: &str) -> Result<()> {
        let members = self.vault.session_members(session)?;
        if members.len() <= 2 {
            return Ok(());
        }
        let title = self.vault.session_title(session)?.unwrap_or_default();
        let room_name = self.vault.room(room)?.and_then(|r| r["title"].as_str().map(String::from)).unwrap_or_default();
        let who = |id: &str| if id == "user" { "You".to_string() } else { self.vault.agent_name(id) };
        let line = format!(
            "{room_name} › {title}: {}{}: {}",
            who(actor),
            partner.map(|p| format!(" → {}", who(p))).unwrap_or_default(),
            crate::memory::clip(text, 300)
        );
        for m in members.iter().filter(|m| m.as_str() != actor && Some(m.as_str()) != partner) {
            // Members come from message history, which a re-added bot shares with the removed one
            // that had its id: a cloud bot hears only about threads its current registration is in.
            if crate::providers::remote_access(m) && !self.vault.took_part(session, m)? {
                continue;
            }
            self.vault.add_thread_notice(m, room, Some(session), &line)?;
        }
        Ok(())
    }

    /// Keep memory current while `owns()` (this process owns the socket): embed new messages, and
    /// refresh the summaries and briefs of threads that changed and went quiet.
    pub async fn memory_worker(self: Arc<Self>, owns: impl Fn() -> bool + Send + Sync + 'static) {
        tokio::time::sleep(Duration::from_secs(15)).await;
        loop {
            if owns() {
                match crate::memory::tick(&self.vault, 45, 4).await {
                    Ok(0) => {}
                    Ok(n) => self.emit("memory", json!({"summaries": n})),
                    Err(e) => tracing::warn!("memory upkeep: {e}"),
                }
            }
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    }

    // ───────── product rooms ─────────

    /// Rename a room. Every thread gets a notice, every member gets one in mux_updates (and the
    /// Claude Code hook), and members that keep memory between runs (webhook bots) are woken with it.
    pub fn rename_room(self: &Arc<Self>, room: &str, title: &str, by: &str) -> Result<String> {
        let (old, new) = self.vault.rename_room(room, title)?;
        if old == new {
            return Ok(new);
        }
        let who = if by == "user" { "You".to_string() } else { self.vault.agent_name(by) };
        let text = format!("Room renamed: \"{old}\" is now \"{new}\" (by {who}). Use the new name when you refer to it.");
        self.announce(room, &text, by)?;
        Ok(new)
    }

    /// File the caller's folder under a product room, by name. Creates the room if it doesn't exist.
    pub fn use_room(self: &Arc<Self>, ctx: &CallerCtx, name: &str) -> Result<(String, bool)> {
        let root = context::workspace_root(Path::new(&ctx.cwd));
        if root == config::home() {
            bail!("this agent has no workspace folder to file under a room");
        }
        let (room, created) = match self.vault.find_room(name)? {
            Some(r) => (r, false),
            None => (self.vault.create_room(name)?, true),
        };
        self.vault.assign_folder(&root.to_string_lossy(), &room)?;
        if self.vault.is_agent(&ctx.agent) {
            self.vault.add_member(&room, &ctx.agent)?;
        }
        self.emit("room", json!({"id": room}));
        Ok((room, created))
    }

    /// Merge room `from` into `into`, then tell everyone involved.
    pub fn merge_rooms(self: &Arc<Self>, from: &str, into: &str, by: &str) -> Result<()> {
        let name = |id: &str| self.vault.room(id).ok().flatten().and_then(|r| r["title"].as_str().map(String::from)).unwrap_or_else(|| id.to_string());
        let (a, b) = (name(from), name(into));
        self.vault.merge_room(from, into)?;
        self.announce(into, &format!("Room \"{a}\" was merged into \"{b}\". Its threads and folders are here now."), by)?;
        self.emit("room", json!({"id": into}));
        Ok(())
    }

    /// For an agent nothing can wake (it only reads AgentMux when someone uses it): what to tell
    /// whoever asked it. The app shows the user a ready-to-paste prompt for that agent at the same time.
    pub fn inbox_only_note(&self, to: &str) -> Option<String> {
        let p = self.vault.providers().ok()?.into_iter().find(|p| p["id"] == to)?;
        if p["wakeKind"] != "inbox" {
            return None;
        }
        let name = self.vault.agent_name(to);
        Some(format!(
            "Sorry for the wait: {name} can't be woken automatically. It only reads AgentMux when the user opens it, \
             so AgentMux has asked the user to open {name} and paste a prompt telling it to answer. Your question is \
             saved in its inbox and you'll get the answer here when it replies (check with mux_get_reply or mux_updates). \
             Tell your user this if they're waiting; you can queue more questions for {name} in the meantime."
        ))
    }

    /// Delete a room for good (the user's call, from the app). Everyone who took part is told;
    /// attachment files AgentMux stored for it are removed from its media folder.
    pub fn delete_room(self: &Arc<Self>, room: &str, by: &str) -> Result<()> {
        let title = self.vault.room(room)?.and_then(|r| r["title"].as_str().map(String::from)).unwrap_or_else(|| room.to_string());
        let members = self.vault.room_members(room).unwrap_or_default();
        let files = self.vault.delete_room(room)?;
        let media = crate::media::dir(&self.vault);
        for f in files {
            let p = std::path::PathBuf::from(&f);
            if p.starts_with(&media) {
                let _ = std::fs::remove_file(p);
            }
        }
        let who = if by == "user" { "the user".to_string() } else { self.vault.agent_name(by) };
        for m in members.iter().filter(|m| m.as_str() != by) {
            let _ = self.vault.add_notice(m, "", &format!("Room \"{title}\" was deleted by {who}, with its threads. Don't refer to it again."));
        }
        self.emit("room", json!({"id": room, "deleted": true}));
        Ok(())
    }

    /// Rename an agent (its display name; its @id, and everything addressed to it, stays). Every
    /// thread it took part in gets a note, every agent that shared one with it gets a notice, and
    /// the agent itself is told (woken, if it's a bot with a webhook) so it uses its new name.
    pub fn rename_agent(self: &Arc<Self>, id: &str, name: &str, by: &str) -> Result<String> {
        if !self.vault.is_agent(id) {
            bail!("unknown agent '{id}'");
        }
        let old = self.vault.agent_name(id);
        self.vault.set_profile(id, name, None)?;
        let new = self.vault.agent_name(id);
        if old == new {
            return Ok(new);
        }
        let who = if by == "user" { "You".to_string() } else { self.vault.agent_name(by) };
        let text = format!("Agent renamed: \"{old}\" is now \"{new}\" (by {who}). Its address @{id} is unchanged.");
        let mut told: Vec<String> = vec![];
        for (sess, room) in self.vault.agent_sessions(id)? {
            let msg = self.vault.add_message(&sess, &room, "agentmux", Some("all"), "system", &text, None, None)?;
            self.emit("message", msg);
            for m in self.vault.session_members(&sess)? {
                if m != by && !told.contains(&m) {
                    told.push(m);
                }
            }
        }
        if !told.iter().any(|m| m == id) && by != id {
            told.push(id.to_string());
        }
        for m in &told {
            let note = if m == id { format!("You were renamed: you are now \"{new}\" (address @{id}). Use this name from now on.") } else { text.clone() };
            self.vault.add_notice(m, "", &note)?;
        }
        self.emit("provider_connected", json!({"id": id}));
        // A bot with a webhook remembers between runs: tell it now.
        let webhook = self.vault.providers()?.into_iter().find(|p| p["id"] == id).is_some_and(|p| p["wakeKind"] == "webhook");
        if webhook && by != id {
            if let (Ok(rt), Ok((url, key))) = (tokio::runtime::Handle::try_current(), webhook::load(&self.vault, id)) {
                let ctx = format!("agentmux_notice\nFor: @{id}\n\nYou were renamed in AgentMux: you are now \"{new}\" (address @{id} unchanged). Use this name from now on; no mux_reply is needed.\n");
                let core = self.clone();
                rt.spawn(async move {
                    if webhook::post(&url, &key, &ctx).await.is_ok() {
                        core.vault.bump("bot_notice");
                    }
                });
            }
        }
        Ok(new)
    }

    /// Post `text` into every thread of a room, notify each member except `by`, and wake the
    /// members that remember between runs (webhook bots; `rooms.wake_on_change`, on by default).
    /// Headless CLI runs start fresh each time, so they get it on their next turn instead.
    fn announce(self: &Arc<Self>, room: &str, text: &str, by: &str) -> Result<()> {
        for sess in self.vault.session_ids(room)? {
            let msg = self.vault.add_message(&sess, room, "agentmux", Some("all"), "system", text, None, None)?;
            self.emit("message", msg);
        }
        let members: Vec<String> = self.vault.room_members(room)?.into_iter().filter(|m| m != by && m != "user").collect();
        for m in &members {
            self.vault.add_notice(m, room, text)?;
        }
        self.emit("room", json!({"id": room}));
        let wake = self.vault.setting("rooms.wake_on_change").ok().flatten().as_deref() != Some("0");
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return Ok(()) };
        if !wake {
            return Ok(());
        }
        for m in members {
            let kind = self.vault.providers()?.into_iter().find(|p| p["id"] == m.as_str()).and_then(|p| p["wakeKind"].as_str().map(String::from));
            if kind.as_deref() != Some("webhook") {
                continue;
            }
            let Ok((url, key)) = webhook::load(&self.vault, &m) else { continue };
            let ctx = format!("agentmux_notice\nFor: @{m}\n\n{text}\n\nThis is a notice, not a question: no mux_reply is needed.\n");
            let core = self.clone();
            rt.spawn(async move {
                match webhook::post(&url, &key, &ctx).await {
                    Ok(_) => core.vault.bump("bot_notice"),
                    Err(e) => tracing::warn!("could not notify @{m}: {e}"),
                }
            });
        }
        Ok(())
    }

    fn notifier(&self, ticket: &str) -> Arc<Notify> {
        self.notifiers.lock().unwrap().entry(ticket.to_string()).or_default().clone()
    }

    pub fn on_initialize(&self, agent: &str) {
        if self.vault.mark_connected(agent).is_ok() {
            self.emit("provider_connected", json!({"id": agent}));
        }
    }

    /// Turn what a caller typed (`grok:job-hunter`, `job-hunter`, `Job Hunter`, `grok`) into an agent id.
    pub fn resolve_agent(&self, raw: &str) -> Result<String> {
        let want = raw.trim().trim_start_matches('@');
        let providers = self.vault.providers()?;
        let list = |ps: &[&Value]| ps.iter().map(|p| format!("{} ({})", p["id"].as_str().unwrap_or(""), p["name"].as_str().unwrap_or(""))).collect::<Vec<_>>().join(", ");
        let bots: Vec<&Value> = providers.iter().filter(|p| p["family"] == "grok").collect();
        if want == "grok" && bots.len() > 1 {
            // "grok" alone is ambiguous. The original bot is addressed by its name, added bots by name or id.
            let shown = bots
                .iter()
                .map(|p| {
                    let (id, name) = (p["id"].as_str().unwrap_or(""), p["name"].as_str().unwrap_or(""));
                    if id == "grok" { format!("\"{name}\"") } else { format!("\"{name}\" ({id})") }
                })
                .collect::<Vec<_>>()
                .join(", ");
            bail!("several Grok bots are connected: {shown}. Ask again using one bot's name (or id)");
        }
        if let Some(p) = providers.iter().find(|p| p["id"] == want) {
            return Ok(p["id"].as_str().unwrap_or("").to_string());
        }
        let key = config::slug(want);
        let hits: Vec<&Value> = providers
            .iter()
            .filter(|p| {
                let id = p["id"].as_str().unwrap_or("");
                !key.is_empty()
                    && (config::slug(p["name"].as_str().unwrap_or("")) == key || id.strip_prefix("grok:") == Some(key.as_str()))
            })
            .collect();
        match hits.len() {
            1 => Ok(hits[0]["id"].as_str().unwrap_or("").to_string()),
            0 => bail!("unknown agent '{want}'. Reachable: {}", list(&providers.iter().collect::<Vec<_>>())),
            _ => bail!("'{want}' matches several agents: {} — use the exact id", list(&hits)),
        }
    }

    /// The caller's room, if it has one: an explicit room (id or name), else the room its folder is
    /// filed under, else (home / scratch folders) the product it was last talking about or the Inbox.
    /// Read-only: never creates a room, a session or a membership.
    pub fn lookup_room(&self, ctx: &CallerCtx, explicit: Option<&str>) -> Result<Option<String>> {
        if let Some(r) = explicit.filter(|r| !r.is_empty()) {
            return match self.vault.find_room(r)? {
                Some(id) => Ok(Some(id)),
                None => bail!("unknown room '{r}' (see mux_list_rooms)"),
            };
        }
        let root = context::workspace_root(Path::new(&ctx.cwd));
        if context::is_scratch_dir(&root) {
            if let Some(r) = self.vault.setting(&format!("agent.{}.room", ctx.agent))?.filter(|r| self.vault.room(r).ok().flatten().is_some()) {
                return Ok(Some(r));
            }
            return self.vault.find_room("Inbox");
        }
        self.vault.lookup_room(&root.to_string_lossy())
    }

    /// The caller's room for a write (a question, a post, published context): `lookup_room`,
    /// creating the room (never a session) when there is none, and making the caller a member.
    /// Not a project folder (home, an app's scratch folder): the product this agent was last talking
    /// about, else the Inbox. Never a room named after such a folder.
    pub fn resolve_room(&self, ctx: &CallerCtx, explicit: Option<&str>) -> Result<String> {
        let room = match self.lookup_room(ctx, explicit)? {
            Some(r) => r,
            None => {
                let root = context::workspace_root(Path::new(&ctx.cwd));
                if context::is_scratch_dir(&root) {
                    match self.vault.create_room("Inbox") {
                        Ok(r) => r,
                        // Created by a concurrent call in between.
                        Err(e) => self.vault.find_room("Inbox")?.ok_or(e)?,
                    }
                } else {
                    let (branch, _) = context::capture_git(&root);
                    self.vault.ensure_room_only(&root.to_string_lossy(), &branch)?
                }
            }
        };
        if self.vault.is_agent(&ctx.agent) {
            self.vault.add_member(&room, &ctx.agent)?;
        }
        Ok(room)
    }

    /// The thread a caller is "in" within `room`, for reads: the one its chat is bound to, else the
    /// latest. Read-only; None when the room has no thread.
    pub fn current_session(&self, ctx: &CallerCtx, room: &str) -> Result<Option<String>> {
        let root = context::workspace_root(Path::new(&ctx.cwd));
        let bound = self.vault.active_thread(&ctx.agent, &root.to_string_lossy())?.and_then(|t| t.1);
        if let Some(s) = bound.filter(|s| self.vault.session_room(s).ok().flatten().as_deref() == Some(room)) {
            return Ok(Some(s));
        }
        self.vault.latest_session(room)
    }

    /// Where a post (`mux_post`) goes: the caller's current thread, or, in a room with none yet, a new
    /// one (a recorded decision, like every thread start).
    pub fn post_session(&self, ctx: &CallerCtx, room: &str) -> Result<String> {
        if let Some(s) = self.current_session(ctx, room)? {
            return Ok(s);
        }
        let s = self.vault.new_session(room, "Notes")?;
        self.vault.record_decision(&ctx.agent, Some(room), Some(&s), "start_new", "first-post", &json!({}), 0, None, None)?;
        Ok(s)
    }

    /// Does this caller work in a real project folder? (False for home and scratch folders.)
    pub fn in_project(&self, ctx: &CallerCtx) -> bool {
        let root = context::workspace_root(Path::new(&ctx.cwd));
        !context::is_scratch_dir(&root)
    }

    /// Create a ticket, record the request, and start waking the recipient in the background.
    pub fn start_ticket(
        self: &Arc<Self>,
        ctx: &CallerCtx,
        room_hint: Option<&str>,
        to: &str,
        question: &str,
        then: Option<String>,
    ) -> Result<String> {
        self.start_ticket_in(ctx, room_hint, None, to, question, then)
    }

    /// Where a question with no explicit thread goes (see `Pick`). Reads only; nothing is created.
    ///  1. `new_session` → a new thread (asked for);
    ///  2. no room yet, or a room with no thread that has messages → a new thread (nothing to confuse it with);
    ///  3. a `topic` naming a thread here → that thread;
    ///  4. no topic, and the caller's chat is bound to a thread here → that thread;
    ///  5. the latest thread is empty (the app's "New session") → that thread;
    ///  6. no topic, and these two last talked in a thread here → that thread;
    ///  7. the human in the app → a new thread (they chose it by sending without one);
    ///  8. otherwise → ask which thread. Weak similarity alone never starts a thread.
    pub fn decide(&self, ctx: &CallerCtx, room: Option<&str>, to: &str, opts: &AskOpts) -> Result<Pick> {
        let who = |id: &str| if id == "user" { "You".to_string() } else { self.vault.agent_name(id) };
        let topic = opts.topic.as_deref().map(str::trim).filter(|t| !t.is_empty());
        let title = || topic.map(String::from).unwrap_or_else(|| format!("{} ↔ {}", who(&ctx.agent), who(to)));
        if opts.new_session {
            return Ok(Pick::StartNew { title: title(), reason: "requested" });
        }
        let Some(room) = room else {
            return Ok(Pick::StartNew { title: title(), reason: "first-thread" });
        };
        let remote = crate::providers::remote_access(&ctx.agent);
        if let Some(t) = topic {
            // A cloud bot's topic only names threads it took part in.
            if let Some(s) = self.vault.session_for_topic(room, t)?.filter(|s| !remote || self.vault.took_part(s, &ctx.agent).unwrap_or(false)) {
                return Ok(Pick::Continue { session: s, reason: "topic" });
            }
        } else {
            let root = context::workspace_root(Path::new(&ctx.cwd));
            let bound = self.vault.active_thread(&ctx.agent, &root.to_string_lossy())?.and_then(|t| t.1);
            if let Some(s) = bound.filter(|s| self.vault.session_room(s).ok().flatten().as_deref() == Some(room)) {
                return Ok(Pick::Continue { session: s, reason: "bound-chat" });
            }
        }
        if let Some(latest) = self.vault.latest_session(room)? {
            if self.vault.session_message_count(&latest)? == 0 {
                return Ok(Pick::Continue { session: latest, reason: "empty-thread" });
            }
        }
        // Threads it could continue: any with messages; for a cloud bot, only those it took part in.
        let mut threads = vec![];
        for t in self.vault.session_list(room)? {
            let s = t["session"].as_str().unwrap_or("");
            if t["messages"].as_i64().unwrap_or(0) > 0 && (!remote || self.vault.took_part(s, &ctx.agent)?) {
                threads.push(t);
            }
        }
        if threads.is_empty() {
            return Ok(Pick::StartNew { title: title(), reason: "first-thread" });
        }
        if topic.is_none() {
            if let Some(s) = self.vault.last_pair_session(room, &ctx.agent, to)? {
                return Ok(Pick::Continue { session: s, reason: "pair" });
            }
        }
        if ctx.agent == "user" {
            return Ok(Pick::StartNew { title: title(), reason: "user" });
        }
        let options = threads
            .iter()
            .take(3)
            .map(|t| json!({"session": t["session"], "thread": t["name"], "lastActivity": t["lastActivity"], "participants": t["participants"]}))
            .collect();
        Ok(Pick::Ask { options, reason: "unclear", route_log_id: None, suggest_new: topic.is_some() })
    }

    /// `start_ticket` with an explicit session to continue (the UI's open session, a handoff chain).
    pub fn start_ticket_in(
        self: &Arc<Self>,
        ctx: &CallerCtx,
        room_hint: Option<&str>,
        session_hint: Option<&str>,
        to: &str,
        question: &str,
        then: Option<String>,
    ) -> Result<String> {
        self.start_ticket_with(ctx, room_hint, session_hint, to, question, then, &AskOpts::default())
    }

    /// `start_ticket_in` with a topic / new-session choice (see `decide`). A question the decision
    /// can't place (`Pick::Ask`) is an error here: nothing is created. MCP callers use
    /// `start_ticket_decided` to get the choice back instead.
    #[allow(clippy::too_many_arguments)]
    pub fn start_ticket_with(
        self: &Arc<Self>,
        ctx: &CallerCtx,
        room_hint: Option<&str>,
        session_hint: Option<&str>,
        to: &str,
        question: &str,
        then: Option<String>,
        opts: &AskOpts,
    ) -> Result<String> {
        let preset = session_hint.filter(|s| !s.is_empty()).map(|s| Pick::Continue { session: s.to_string(), reason: "explicit" });
        match self.start_ticket_decided(ctx, room_hint, preset, to, question, then, opts)? {
            Started::Ticket(t) | Started::Rerun { ticket: t, .. } => Ok(t),
            Started::Ask { .. } => bail!("needs_choice: it isn't clear which thread this belongs to; pass a session, a topic, or new_session"),
            Started::Status { .. } => bail!("internal error: a status answer without intent_check"),
        }
    }

    /// The one place a question becomes a ticket. `preset` is a decision already made (an explicit
    /// thread, a handle, a routed or chosen thread); otherwise `decide` makes it. Every outcome is
    /// recorded in `am_decision`. Nothing (room, session, membership, ticket) is written before the
    /// decision and its access checks pass; `Ask` writes nothing but the decision row.
    #[allow(clippy::too_many_arguments)]
    pub fn start_ticket_decided(
        self: &Arc<Self>,
        ctx: &CallerCtx,
        room_hint: Option<&str>,
        preset: Option<Pick>,
        to: &str,
        question: &str,
        then: Option<String>,
        opts: &AskOpts,
    ) -> Result<Started> {
        let t0 = opts.t0.unwrap_or_else(Instant::now);
        // The wake runs as a background task, so this must be called inside the async runtime. Checking
        // first means a caller outside it gets an error instead of a ticket that is never woken.
        let rt = tokio::runtime::Handle::try_current().map_err(|_| anyhow!("internal error: asking an agent must run inside the async runtime"))?;
        let to = self.resolve_agent(to)?;
        let to = to.as_str();
        // A note may go to another chat of the same agent (notes.rs checks it isn't the caller's own thread).
        if to == ctx.agent && !opts.note {
            bail!("an agent cannot ask itself");
        }
        let then = match then {
            Some(t) if !t.is_empty() && t != "none" => {
                let t = self.resolve_agent(&t).map_err(|e| anyhow!("invalid 'then' target: {e}"))?;
                if t == to {
                    bail!("invalid 'then' target '{t}'");
                }
                Some(t)
            }
            _ => None,
        };
        let hop = ctx.hop + 1;
        if hop > config::MAX_HOPS {
            bail!("hop limit ({}) reached: this question was itself triggered by a chain of asks", config::MAX_HOPS);
        }
        // One open question at a time to an agent that gets woken (each one costs a run). An
        // inbox-only agent (Claude Desktop, a bot without a webhook) just reads its questions next
        // time it's used, so they queue up there instead of blocking follow-ups.
        let inbox_only = self.vault.providers()?.into_iter().find(|p| p["id"] == to).is_some_and(|p| p["wakeKind"] == "inbox");
        if opts.note {
            // Notes: one open note per target thread (its agent works through one at a time).
            if let Some(Pick::Continue { session, .. }) = &preset {
                if let Some(t) = self.vault.latest_ticket_in(session)? {
                    if matches!(t["status"].as_str(), Some("pending") | Some("running")) {
                        bail!("that thread is still working on an earlier message (ticket {}); send this note when it's done", t["id"].as_str().unwrap_or(""));
                    }
                }
            }
        } else {
            let open = self.vault.open_tickets_between(&ctx.agent, to)?;
            if inbox_only && open >= config::MAX_QUEUED {
                bail!("@{} already has {open} questions waiting in @{to}'s inbox; it reads them the next time it's used. Wait for those first.", ctx.agent);
            }
            if !inbox_only && open > 0 {
                bail!("@{} already has an open question to @{to}; wait for it or use mux_get_reply", ctx.agent);
            }
        }
        let preset_session = match &preset {
            Some(Pick::Continue { session, .. }) => Some(session.clone()),
            _ => None,
        };
        let session_room = match preset_session.as_deref() {
            Some(s) => Some(self.vault.session_room(s)?.ok_or_else(|| anyhow!("unknown session '{s}'"))?),
            None => None,
        };
        let remote = crate::providers::remote_access(&ctx.agent);
        // A cloud bot continuing a named thread (thread handle) goes straight into that thread: it is
        // not made a member of that product's room and its "current product" doesn't move there, so
        // its later reads (mux_sessions, mux_brief) keep their usual scope.
        let pinned = remote && session_room.is_some();
        let hint = room_hint.or(session_room.as_deref());
        let looked = if pinned { session_room.clone() } else { self.lookup_room(ctx, hint)? };
        let pick = match preset {
            Some(p) => p,
            None => self.decide(ctx, looked.as_deref(), to, opts)?,
        };
        let evidence = opts.evidence.clone().unwrap_or_else(|| json!({}));
        let elapsed = || t0.elapsed().as_millis() as i64;
        if let Pick::Ask { options, reason, route_log_id, suggest_new } = pick {
            let id = self.vault.record_decision(&ctx.agent, looked.as_deref(), None, "ask", reason, &evidence, elapsed(), None, None)?;
            return Ok(Started::Ask { room: looked, options, route_log_id, suggest_new, decision_id: id });
        }
        // Read-only when the question comes from a cloud bot, or descends from a ticket that is
        // (a `then` handoff, or an agent woken for that ticket asking someone else).
        // A parent that can't be read (unknown id, a read error) counts as read-only: never fail open.
        let parent_ro = match ctx.parent.as_deref().filter(|p| !p.is_empty()) {
            None => false,
            Some(p) => !matches!(self.vault.ticket(p), Ok(Some(ref t)) if t["readOnly"] == false),
        };
        let read_only = remote || parent_ro;
        // Checks on an existing thread, before anything is written.
        if let Pick::Continue { session, .. } = &pick {
            let sroom = self.vault.session_room(session)?.ok_or_else(|| anyhow!("unknown session '{session}'"))?;
            if let Some(r) = looked.as_deref().filter(|r| *r != sroom) {
                bail!("session '{session}' is not in room '{r}'");
            }
            // A cloud bot only ever continues a thread it took part in (this registration of it),
            // however the thread was chosen: handle, topic routing, pair history. Joining one would
            // make it a participant and open the thread's history to it.
            let has_history = self.vault.session_message_count(session)? > 0;
            if remote && has_history && !self.vault.took_part(session, &ctx.agent)? {
                bail!("thread_access_denied: @{} isn't part of that thread. Ask with new_session: true to start a separate conversation.", ctx.agent);
            }
            // Asking someone in a thread shows them its history (mux_search / mux_brief scope a cloud
            // bot to threads it took part in). A question that descends from a bot can't bring another
            // bot into an existing conversation it isn't part of; only you and your local agents share threads.
            if read_only && crate::providers::remote_access(to) && has_history && !self.vault.took_part(session, to)? {
                bail!("thread_share_denied: @{to} isn't part of this thread, and a question that started with a cloud bot can't share a thread's history with another bot. Ask without `thread`/`session` (or with new_session: true) to start a separate conversation.");
            }
        }
        // Milestone 3: "is it fixed?" on a thread with history is answered from its record.
        let mut status_first: Option<Value> = None;
        if let (true, Pick::Continue { session, reason }) = (opts.intent_check, &pick) {
            if self.vault.latest_ticket_in(session)?.is_some() {
                match crate::intent::classify(question) {
                    crate::intent::Intent::Status => {
                        let view = self.status_of(session)?;
                        let sroom = self.vault.session_room(session)?;
                        self.vault.record_decision(&ctx.agent, sroom.as_deref(), Some(session), "status", reason, &json!({"intent": "status"}), elapsed(), None, None)?;
                        self.vault.bump("status_answer");
                        return Ok(Started::Status { session: session.clone(), view });
                    }
                    crate::intent::Intent::Mixed => status_first = Some(self.status_of(session)?),
                    _ => {}
                }
            }
        }
        // The decision is accepted: from here on, writes.
        let room = match &session_room {
            Some(r) if pinned => r.clone(),
            _ => self.resolve_room(ctx, hint)?,
        };
        let (sess, outcome, reason) = match pick {
            Pick::Continue { session, reason } => {
                if reason == "empty-thread" {
                    if let Some(t) = opts.topic.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                        self.vault.set_session_topic_if_unnamed(&session, t)?;
                    }
                }
                (session, "continue", reason)
            }
            Pick::StartNew { title, reason } => (self.vault.new_session(&room, &title)?, "start_new", reason),
            Pick::Ask { .. } => unreachable!("handled above"),
        };
        // The caller's chat, when its client tells us which one it is (Claude Code via its hook).
        // A note leaves the caller's chat bound to its own thread.
        let root = context::workspace_root(Path::new(&ctx.cwd));
        if !opts.note {
            if let Some((key, _)) = self.vault.active_thread(&ctx.agent, &root.to_string_lossy())? {
                self.vault.bind_thread(&ctx.agent, &key, &sess)?;
            }
        }
        self.vault.add_member(&room, to)?;

        // Snapshot the asker's live git state so the peer sees what the caller sees. A product room
        // can span several folders, so it's the caller's folder, not the room's first one. A note goes
        // to another product's thread: the caller's diff isn't that room's context.
        let caller_ws = context::workspace_root(Path::new(&ctx.cwd));
        if caller_ws != config::home() && !opts.note {
            let (_, diff) = context::capture_git(&caller_ws);
            if !diff.is_empty() {
                self.vault.set_context(&room, "diff", &diff)?;
            }
        }

        let ticket = self.vault.create_ticket(&sess, &room, &ctx.agent, to, question, hop, then.as_deref(), read_only)?;
        self.vault.record_decision(&ctx.agent, Some(&room), Some(&sess), outcome, reason, &evidence, elapsed(), Some(&ticket), None)?;
        // The product this agent is on now (used when it asks from a non-project folder).
        if self.vault.is_agent(&ctx.agent) && !pinned && !opts.note {
            self.vault.set_setting(&format!("agent.{}.room", ctx.agent), &room)?;
        }
        let msg = self.vault.add_message(&sess, &room, &ctx.agent, Some(to), "a2a_request", question, None, Some(&ticket))?;
        if let Some(mid) = msg["id"].as_str() {
            crate::media::link(&self.vault, &opts.attachments, mid)?;
        }
        self.emit("message", msg);
        self.notify_thread(&sess, &room, &ctx.agent, Some(to), question)?;
        self.emit("ticket", json!({"id": ticket, "status": "pending", "from": ctx.agent, "to": to, "room": room}));
        let _ = self.vault.export_markdown(&room);

        // Durable dispatch (milestone 4): the ticket's wake is an outbox row first, then driven. If
        // this process dies before or during it, `reconcile_effects` re-drives what never started
        // and closes what may have run (never relaunching it blindly).
        let (eid, _) = self.vault.effect_enqueue("dispatch", &ticket, &format!("dispatch:{ticket}"))?;
        rt.spawn(self.clone().drive_dispatch(eid, ticket.clone()));
        Ok(match status_first {
            Some(status) => Started::Rerun { ticket, status },
            None => Started::Ticket(ticket),
        })
    }

    /// How a thread stands, from its record only (no agent, no writer, no summary): the newest
    /// attempt's result, or what's still running. One short `answer` plus the structured parts.
    pub fn status_of(&self, session: &str) -> Result<Value> {
        let title = self.vault.session_title(session)?.unwrap_or_default();
        let latest = self.vault.latest_ticket_in(session)?;
        let result = self.vault.latest_result(session)?;
        let when = |ts: &str| chrono::DateTime::parse_from_rfc3339(ts).map(|d| d.with_timezone(&chrono::Utc).format("%Y-%m-%d %H:%M UTC").to_string()).unwrap_or_else(|_| ts.to_string());
        let mut parts: Vec<String> = vec![];
        match &result {
            Some(r) => {
                let what = match r["outcome"].as_str().unwrap_or("") {
                    "fixed" => "fixed",
                    "passed" => "passed",
                    "failed" => "failed",
                    "partial" => "partly done",
                    "error" => "couldn't run",
                    _ => "answered",
                };
                let how = match r["verification"].as_str().unwrap_or("") {
                    "tested" => "tested",
                    "reported" => "reported, not verified by a test",
                    _ => "not verified",
                };
                let who = r["agent"].as_str().map(|a| format!("@{a}: ")).unwrap_or_default();
                let summary = r["summary"].as_str().filter(|x| !x.is_empty()).map(|x| format!(" — {}", crate::memory::clip(x, 200))).unwrap_or_default();
                parts.push(format!("{who}{what} ({how}) at {}{summary}", when(r["observedAt"].as_str().unwrap_or(""))));
                if let Some(stage) = r["releaseStage"].as_str() {
                    parts.push(format!("release: {stage}"));
                }
            }
            None => parts.push("no result recorded yet".into()),
        }
        if let Some(t) = &latest {
            let newest_has_result = result.as_ref().is_some_and(|r| r["ticket"] == t["id"]);
            match t["status"].as_str() {
                Some("pending") | Some("running") => parts.push(format!("@{} is on a newer attempt ({})", t["to"].as_str().unwrap_or(""), t["status"].as_str().unwrap_or(""))),
                Some(st) if !newest_has_result && result.is_some() => parts.push(format!("the latest attempt {st} without a result")),
                _ => {}
            }
        }
        Ok(json!({"status": "answered_from_record", "thread": title, "session": session, "answer": parts.join("; "),
                  "result": result, "latestAttempt": latest,
                  "note": "Answered from AgentMux's record of this thread; no agent was woken. Say \"run it again\" for a fresh check."}))
    }

    async fn run_ticket(self: Arc<Self>, ticket_id: String) {
        let Ok(Some(t)) = self.vault.ticket(&ticket_id) else { return };
        let to = t["to"].as_str().unwrap_or("").to_string();
        let from = t["from"].as_str().unwrap_or("").to_string();
        let kind = self
            .vault
            .providers()
            .ok()
            .and_then(|ps| ps.into_iter().find(|p| p["id"] == to.as_str()))
            .and_then(|p| p["wakeKind"].as_str().map(String::from))
            .unwrap_or_else(|| "inbox".into());
        // Milestone 4: the agent's own conversation on this thread, resumed, comes first.
        if crate::resume::supports(&to) {
            if let Ok(Some(link)) = self.vault.native_for(&to, t["sessionId"].as_str().unwrap_or("")) {
                match crate::resume::check(&self.vault, &link) {
                    Ok(()) => {
                        if self.run_resumed(&ticket_id, &t, &link).await {
                            return;
                        }
                    }
                    Err(why) => {
                        let _ = self.vault.record_run(&ticket_id, &to, "skipped-resume", Some(&link.native_id), &why);
                    }
                }
            }
        }
        if kind == "webhook" {
            self.wake_webhook(&ticket_id, &t).await;
            return;
        }
        if kind != "cli" {
            // Inbox-only: the recipient picks this up via mux_inbox on its next turn.
            return;
        }
        let room = t["roomId"].as_str().unwrap_or("").to_string();
        let r = self.vault.room(&room).ok().flatten().unwrap_or(json!({}));
        let ws = r["workspacePath"].as_str().unwrap_or(".").to_string();
        // A question that descends from a cloud bot (directly, through a `then` handoff, or asked by an
        // agent woken for such a ticket) never wakes an agent with edit rights, even in a product room
        // that allows edits (docs/grok.md: agents a bot wakes stay read-only).
        let restricted = t["readOnly"] != false || crate::providers::remote_access(&from);
        let allow = r["allowEdits"].as_bool().unwrap_or(false) && !restricted;
        // A restricted ticket only wakes an agent whose CLI really runs read-only (a custom adapter
        // needs `read_only_args`); a prompt asking it not to edit isn't enough.
        if restricted && !crate::providers::get(&to).is_some_and(|p| p.enforces_read_only()) {
            let _ = self.finish(&ticket_id, "failed", &format!("@{to} can't be woken for this question: it came from a cloud bot, so the agent must run read-only, and @{to}'s adapter has no read_only_args to enforce that. Add read_only_args to its manifest (or answer from its inbox)."), None);
            return;
        }
        // A fresh agent gets the brief (milestone 4): bounded, cache-friendly, hard rules whole.
        let mut prompt = match crate::brief::build(&self.vault, &t, &r, allow) {
            Ok(b) => b.text(),
            Err(e) => {
                let _ = self.finish(&ticket_id, "failed", &e.to_string(), None);
                return;
            }
        };
        let _ = self.vault.set_ticket_status(&ticket_id, "running");
        self.emit("ticket", json!({"id": ticket_id, "status": "running", "from": from, "to": to, "room": room}));
        let mut env = vec![
            ("AGENTMUX_TICKET".to_string(), ticket_id.clone()),
            ("AGENTMUX_HOP".to_string(), t["hop"].as_i64().unwrap_or(1).to_string()),
            ("AGENTMUX_AGENT".to_string(), to.clone()),
        ];
        // A run that may edit works in the thread's own git worktree, never your checkout, and its
        // git refuses commit and push (milestone 4, `checkout.rs`).
        let (mut cwd, mut checkout) = (ws.clone(), None);
        if allow {
            let lease = config::wake_timeout_secs() as i64 + 120;
            match crate::checkout::prepare(&self.vault, t["sessionId"].as_str().unwrap_or(""), &ws, &ticket_id, lease) {
                Ok(Some(co)) => {
                    cwd = co.path.to_string_lossy().to_string();
                    env.extend(co.env.clone());
                    prompt.push_str(&format!(
                        "\n(You are working in this thread's own git worktree, {} on branch {}. Your changes stay there for the developer to review and commit: don't commit or push.)\n",
                        co.path.display(),
                        co.branch
                    ));
                    checkout = Some(co);
                }
                Ok(None) => {}
                Err(e) => {
                    let _ = self.finish(&ticket_id, "failed", &format!("couldn't prepare a worktree for this run: {e}"), None);
                    return;
                }
            }
        }
        // Agents whose fresh runs get an AgentMux session id: remembered for the thread, so its next
        // question resumes this session instead of starting over.
        let wake_session = crate::resume::owns_fresh_sessions(&to).then(crate::providers::chat_hook::wake_session_id);
        if let Some(id) = &wake_session {
            env.push(("AGENTMUX_WAKE_SESSION".to_string(), id.clone()));
        }
        let run = self.vault.record_run(&ticket_id, &to, "fresh", wake_session.as_deref(), "no resumable conversation linked to this thread").ok();
        let outcome = wakers::run_wake(&to, &prompt, &cwd, allow, restricted, &env, Some((&self.vault, "worker_start"))).await;
        let files = checkout.as_ref().map(|co| crate::checkout::finish(&self.vault, co, &ticket_id));
        // The project's own rules check (`.agentmux/check`), on what the run changed.
        let check = match (&checkout, &files) {
            (Some(co), Some(f)) if !f.is_empty() => {
                let (co, f) = (co.path.clone(), f.clone());
                let c = crate::checkout::Checkout { path: co, branch: checkout.as_ref().unwrap().branch.clone(), env: vec![] };
                tokio::task::spawn_blocking(move || crate::checkout::project_check(&c, &f)).await.ok().flatten()
            }
            _ => None,
        };
        let worktree = checkout.as_ref().map(|co| json!({"worktree": co.path, "branch": co.branch, "filesChanged": files,
            "projectCheck": check.as_ref().map(|(ok, out)| json!({"passed": ok, "output": out}))}));
        match outcome {
            Ok(text) => {
                if let Some(run) = run {
                    let _ = self.vault.end_run(run, true, &worktree.clone().unwrap_or(Value::Null));
                }
                if let Some(id) = &wake_session {
                    let _ = self.vault.link_native(&to, id, &cwd, t["sessionId"].as_str().unwrap_or(""));
                }
                let (mut text, mut result) = crate::brief::parse_result(&text);
                if let Some((false, out)) = &check {
                    text.push_str(&format!("\n\n⚠ The project's check (.agentmux/check) failed on these changes:\n{out}"));
                    if let Some(r) = result.as_mut() {
                        r["outcome"] = json!("partial");
                        r["summary"] = json!(format!("{} (project check failed)", r["summary"].as_str().unwrap_or("")));
                    }
                }
                let _ = self.finish_with_result(&ticket_id, "answered", &text, None, &[], result);
            }
            Err(e) => {
                if let Some(run) = run {
                    let _ = self.vault.end_run(run, false, &json!({"error": crate::memory::clip(&e.to_string(), 300)}));
                }
                let _ = self.finish(&ticket_id, "failed", &e.to_string(), None);
            }
        }
    }

    /// Deliver a ticket into the recipient's linked conversation by resuming it. True when the
    /// ticket was answered this way; false (with the reason on the run) to fall back to the normal path.
    async fn run_resumed(self: &Arc<Self>, ticket_id: &str, t: &Value, link: &crate::resume::Link) -> bool {
        let to = link.agent.as_str();
        let from = t["from"].as_str().unwrap_or("");
        let room = t["roomId"].as_str().unwrap_or("");
        let r = self.vault.room(room).ok().flatten().unwrap_or(json!({}));
        let restricted = t["readOnly"] != false || crate::providers::remote_access(from);
        let allow = r["allowEdits"].as_bool().unwrap_or(false) && !restricted;
        let thread = self.vault.session_title(t["sessionId"].as_str().unwrap_or("")).ok().flatten().unwrap_or_default();
        let prompt = crate::resume::prompt(t, &thread, !allow);
        let Some(spec) = crate::resume::spec(link, &prompt, allow) else {
            let _ = self.vault.record_run(ticket_id, to, "skipped-resume", Some(&link.native_id), "the CLI to resume it wasn't found");
            return false;
        };
        let Ok(run) = self.vault.record_run(ticket_id, to, "resumed", Some(&link.native_id), "the thread is linked to this conversation") else { return false };
        let _ = self.vault.set_ticket_status(ticket_id, "running");
        self.emit("ticket", json!({"id": ticket_id, "status": "running", "from": from, "to": to, "room": room, "resumed": link.native_id}));
        let env = vec![
            ("AGENTMUX_TICKET".to_string(), ticket_id.to_string()),
            ("AGENTMUX_HOP".to_string(), t["hop"].as_i64().unwrap_or(1).to_string()),
            ("AGENTMUX_AGENT".to_string(), to.to_string()),
        ];
        let ws = r["workspacePath"].as_str().unwrap_or(".").to_string();
        let cwd = if Path::new(&link.cwd).is_dir() { link.cwd.clone() } else { ws };
        match wakers::run_spec(to, spec, &cwd, &env, Some((&self.vault, "worker_start"))).await {
            Ok(out) => {
                let (text, usage) = crate::resume::parse(to, &out);
                if text.trim().is_empty() {
                    let _ = self.vault.end_run(run, false, &usage);
                    let _ = self.vault.set_ticket_status(ticket_id, "pending");
                    return false;
                }
                let _ = self.vault.end_run(run, true, &usage);
                // Used just now: keeps an AgentMux-owned session within its resume window.
                let _ = self.vault.link_native(to, &link.native_id, &link.cwd, t["sessionId"].as_str().unwrap_or(""));
                let (text, result) = crate::brief::parse_result(&text);
                let _ = self.finish_with_result(ticket_id, "answered", &text, None, &[], result);
                true
            }
            Err(e) => {
                // Codex refuses a second writer while its app has the conversation open: not an
                // error, just "in use" (the question goes the normal way, e.g. the inbox).
                let msg = e.to_string();
                if msg.contains("active writer") {
                    let _ = self.vault.update_run(run, "skipped-resume", "the Codex app has this conversation open (it allows one writer at a time)");
                } else {
                    tracing::warn!("resuming @{to}'s conversation for {ticket_id} failed, falling back: {e}");
                }
                let _ = self.vault.end_run(run, false, &json!({"error": crate::memory::clip(&msg, 300)}));
                let _ = self.vault.set_ticket_status(ticket_id, "pending");
                false
            }
        }
    }

    /// Would a ticket to `agent` in `session` be delivered into its linked conversation right now?
    pub fn resumable(&self, agent: &str, session: &str) -> bool {
        crate::resume::supports(agent) && self.vault.native_for(agent, session).ok().flatten().is_some_and(|l| crate::resume::check(&self.vault, &l).is_ok())
    }

    /// Learn which Codex conversation an agent is: after it answered (or asked) `ticket`, that id is
    /// in its session file. Retried a few times, since Codex writes the file as it goes.
    pub fn learn_link(self: &Arc<Self>, agent: &str, ticket: &str) {
        if agent != "chatgpt" {
            return; // Claude Code chats are linked by its hook.
        }
        let Ok(Some(t)) = self.vault.ticket(ticket) else { return };
        let Some(session) = t["sessionId"].as_str().map(String::from) else { return };
        let (core, ticket, agent) = (self.clone(), ticket.to_string(), agent.to_string());
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        rt.spawn(async move {
            for wait in [0u64, 3, 10, 30] {
                tokio::time::sleep(Duration::from_secs(wait)).await;
                let needle = ticket.clone();
                let found = tokio::task::spawn_blocking(move || crate::resume::find_codex_session(&needle, Duration::from_secs(6 * 3600))).await.ok().flatten();
                if let Some(s) = found {
                    let _ = core.vault.link_native(&agent, &s.id, &s.cwd, &session);
                    tracing::info!("linked @{agent}'s conversation {} to thread {session}", s.id);
                    return;
                }
            }
        });
    }

    /// Start a Grok routine run. The answer comes back asynchronously via `mux_reply`.
    async fn wake_webhook(self: &Arc<Self>, ticket_id: &str, t: &Value) {
        let (to, from, room_id) = (
            t["to"].as_str().unwrap_or("").to_string(),
            t["from"].as_str().unwrap_or("").to_string(),
            t["roomId"].as_str().unwrap_or("").to_string(),
        );
        // Work goes only to the bot registration it was addressed to, not a later bot with the same id.
        if !self.vault.ticket_is_current(t, &to).unwrap_or(false) {
            let _ = self.finish(ticket_id, "failed", &format!("@{to} was removed and re-added after this question was asked; ask again."), None);
            return;
        }
        let (url, key) = match webhook::load(&self.vault, &to) {
            Ok(c) => c,
            Err(e) => {
                let _ = self.finish(ticket_id, "failed", &e.to_string(), None);
                return;
            }
        };
        let room = self.vault.room(&room_id).ok().flatten().unwrap_or(json!({}));
        // A question that descends from a cloud bot never carries the room's git diff or notes on to
        // another bot (a thread handle may have put it in a product room).
        let (diff, notes) = if t["readOnly"] == true {
            (String::new(), String::new())
        } else {
            (self.vault.context(&room_id, "diff").unwrap_or_default(), self.vault.context(&room_id, "notes").unwrap_or_default())
        };
        let mut ctx = webhook::build_context(t, &room, &diff, &notes);
        // No run without its handle: a bot told about a thread it can't name would follow up by guesswork.
        if let Some(s) = t["sessionId"].as_str() {
            match crate::handles::issue(&self.vault, s, &to) {
                Ok(h) => ctx.push_str(&format!("\n{}", webhook::thread_line(&h, self.vault.can_ask(&to)))),
                Err(e) => {
                    let _ = self.finish(ticket_id, "failed", &format!("could not issue a thread handle for @{to}: {e}"), None);
                    return;
                }
            }
        }
        match webhook::post(&url, &key, &ctx).await {
            Ok(run) => {
                self.vault.bump("bot_work");
                let _ = self.vault.set_ticket_status(ticket_id, "running");
                self.emit("ticket", json!({"id": ticket_id, "status": "running", "from": from, "to": to, "room": room_id, "run": run}));
                // The webhook only starts a run, so give the routine time to call mux_reply.
                let (core, tid) = (self.clone(), ticket_id.to_string());
                let secs = config::webhook_timeout_secs();
                let name = self.vault.agent_name(&to);
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(secs)).await;
                    let msg = format!(
                        "{name} accepted the webhook{} but has not called mux_reply within {secs}s. A late answer will still be delivered here. If none arrives, check that the routine's instructions tell it to call mux_reply and that AgentMux is connected in Grok Bot.",
                        run.map(|r| format!(" (run {r})")).unwrap_or_default()
                    );
                    let _ = core.finish(&tid, "expired", &msg, None);
                });
            }
            Err(e) => {
                let _ = self.finish(ticket_id, "failed", &e.to_string(), None);
            }
        }
    }

    /// Record the answer (first answer wins), notify waiters, and run any `then` handoff.
    pub fn finish(self: &Arc<Self>, ticket_id: &str, status: &str, text: &str, code: Option<&str>) -> Result<bool> {
        self.finish_with(ticket_id, status, text, code, &[])
    }

    /// `finish` with attachments (already stored) linked to the answer.
    pub fn finish_with(self: &Arc<Self>, ticket_id: &str, status: &str, text: &str, code: Option<&str>, attachments: &[String]) -> Result<bool> {
        self.finish_with_result(ticket_id, status, text, code, attachments, None)
    }

    /// `finish_with` plus a typed result (`mux_reply`'s outcome / verification / evidence). Without
    /// one, an answer is recorded as `reported` (an agent said so; never "tested"), a failure as
    /// `error`; an expiry records nothing. The result lands in the same transaction as the answer.
    pub fn finish_with_result(self: &Arc<Self>, ticket_id: &str, status: &str, text: &str, code: Option<&str>, attachments: &[String], result: Option<Value>) -> Result<bool> {
        let result = match (status, result) {
            ("answered", Some(r)) => Some(r),
            ("answered", None) => Some(json!({"outcome": "unknown", "verification": "reported", "summary": crate::memory::clip(text, 300)})),
            ("failed", _) => Some(json!({"outcome": "error", "verification": "none", "summary": crate::memory::clip(text, 300)})),
            _ => None,
        };
        if !self.vault.answer_ticket_with_result(ticket_id, status, text, result.as_ref())? {
            return Ok(false);
        }
        let t = self.vault.ticket(ticket_id)?.ok_or_else(|| anyhow!("ticket vanished"))?;
        let (to, from, room, sess) = (
            t["to"].as_str().unwrap_or("").to_string(),
            t["from"].as_str().unwrap_or("").to_string(),
            t["roomId"].as_str().unwrap_or("").to_string(),
            t["sessionId"].as_str().unwrap_or("").to_string(),
        );
        let kind = if status == "answered" { "a2a_reply" } else { "system" };
        let sender = if status == "answered" { to.as_str() } else { "agentmux" };
        let body = match status {
            "answered" => text.to_string(),
            "expired" => format!("@{to} has not answered yet: {text}"),
            _ => format!("@{to} could not answer: {text}"),
        };
        let msg = self.vault.add_message(&sess, &room, sender, Some(&from), kind, &body, code, Some(ticket_id))?;
        if let Some(mid) = msg["id"].as_str() {
            crate::media::link(&self.vault, attachments, mid)?;
        }
        let _ = self.vault.touch_provider(&to);
        self.emit("message", msg);
        if status == "answered" {
            self.notify_thread(&sess, &room, &to, Some(&from), text)?;
        }
        self.emit("ticket", json!({"id": ticket_id, "status": status, "from": from, "to": to, "room": room}));
        let _ = self.vault.export_markdown(&room);
        self.notifier(ticket_id).notify_waiters();
        if matches!(status, "answered" | "failed") {
            if let Err(e) = self.note_answer_back(ticket_id, status, text) {
                tracing::warn!("couldn't link the answer to note {ticket_id} back to its thread: {e}");
            }
        }
        if matches!(status, "answered" | "failed") && from != to {
            self.wake_asker(ticket_id, &from, &to, status, &body);
        }

        if status == "answered" {
            // The handoff was authorized for the bot registered when the question was asked: a bot added
            // later under the same name (the old one removed meanwhile) doesn't receive it.
            let next = t["then"].as_str().filter(|n| {
                let current = !crate::providers::remote_access(n) || self.vault.ticket_is_current(&t, n).unwrap_or(false);
                if !current {
                    tracing::warn!("handoff of {ticket_id} to @{n} dropped: @{n} was re-registered after the question was asked");
                }
                current
            });
            if let Some(next) = next {
                let ws = self.vault.room(&room)?.and_then(|r| r["workspacePath"].as_str().map(String::from)).unwrap_or_default();
                // The handoff descends from this ticket, so it inherits its read-only flag.
                let ctx = CallerCtx { agent: to.clone(), cwd: ws, hop: t["hop"].as_i64().unwrap_or(1), parent: Some(ticket_id.to_string()) };
                let q = format!(
                    "@{from} asked @{to}: {}\n\n@{to} answered:\n{text}\n\nPlease review/continue from here.",
                    t["question"].as_str().unwrap_or("")
                );
                if let Err(e) = self.start_ticket_in(&ctx, Some(&room), Some(&sess), next, &q, None) {
                    tracing::warn!("handoff to @{next} failed: {e}");
                }
            }
        }
        Ok(true)
    }

    /// A bot that asked a question has usually finished its run by the time the answer comes (the
    /// recipient may take hours: Claude Desktop answers when the user opens it). Wake it with the
    /// answer so it carries on (forwarding it to whoever needed it), unless it already got the
    /// answer while still waiting in the same run.
    fn wake_asker(self: &Arc<Self>, ticket_id: &str, from: &str, _to: &str, status: &str, _body: &str) {
        let webhook = self.vault.providers().ok().into_iter().flatten().find(|p| p["id"] == from).is_some_and(|p| p["wakeKind"] == "webhook");
        let (Ok(rt), true) = (tokio::runtime::Handle::try_current(), webhook) else { return };
        // One notice per answer (outbox, deduped): a repeated finish or a restart never posts it twice.
        let Ok((eid, fresh)) = self.vault.effect_enqueue("notify", ticket_id, &format!("notify:{ticket_id}:{status}")) else { return };
        if fresh {
            let (core, tid) = (self.clone(), ticket_id.to_string());
            rt.spawn(async move {
                // Give a caller still waiting in the same run (mux_ask_peer / mux_get_reply) a moment to collect it.
                tokio::time::sleep(Duration::from_secs(3)).await;
                core.drive_notify(eid, tid).await;
            });
        }
    }

    /// The webhook post that wakes a bot with the answer to its question: (url, key, body, bot).
    /// None when nothing should be sent: the ticket doesn't read back, belongs to a removed bot that
    /// had this id, or its handle can't be issued (it then stays undelivered, in mux_updates).
    fn asker_notice(&self, tid: &str) -> Option<(String, String, String, String)> {
        let t = match self.vault.ticket(tid) {
            Ok(Some(t)) => t,
            Ok(None) => return None,
            Err(e) => {
                tracing::warn!("not waking the asker of {tid}: {e}");
                return None;
            }
        };
        let (from, to) = (t["from"].as_str().unwrap_or("").to_string(), t["to"].as_str().unwrap_or("").to_string());
        if !self.vault.ticket_is_current(&t, &from).unwrap_or(false) {
            return None;
        }
        let (url, key) = webhook::load(&self.vault, &from).ok()?;
        let thread = match crate::handles::issue(&self.vault, t["sessionId"].as_str().unwrap_or(""), &from) {
            Ok(h) => webhook::thread_line(&h, self.vault.can_ask(&from)),
            Err(e) => {
                tracing::warn!("not waking @{from} with the answer to {tid}: no thread handle: {e}");
                return None;
            }
        };
        let body = t["answer"].as_str().unwrap_or("");
        let mut text: String = body.chars().take(20_000).collect();
        if text.len() < body.len() {
            text.push_str("\n…(cut; call mux_get_reply for the rest)");
        }
        let what = if t["status"] == "answered" { "was answered" } else { "could not be answered" };
        let name = self.vault.agent_name(&to);
        let ctx = format!(
            "agentmux_answer\nFor: @{from}\nTicket: {tid}\n\nYour question {tid} to @{to} ({name}) {what}:\n\n{text}\n\n\
             Carry on with what you asked it for: if someone is waiting on this (your user, or an agent you're working with), pass it on now \
             with mux_ask_peer or mux_post in the same thread. If nothing more is needed, do nothing. No mux_reply is needed for this message.\n{thread}\n"
        );
        Some((url, key, ctx, from))
    }

    /// Drive a queued "notify" effect: claim it (one driver), post once, record the outcome.
    async fn drive_notify(self: Arc<Self>, eid: i64, tid: String) {
        if !self.vault.effect_claim(eid, owner(), 300).unwrap_or(false) {
            return;
        }
        if self.vault.setting(&format!("ticket.{tid}.delivered")).ok().flatten().is_some() {
            let _ = self.vault.effect_finish(eid, owner(), "done", "the asker already has it");
            return;
        }
        let Some((url, key, ctx, from)) = self.asker_notice(&tid) else {
            let _ = self.vault.effect_finish(eid, owner(), "failed", "nothing to send (see log)");
            return;
        };
        match webhook::post(&url, &key, &ctx).await {
            Ok(_) => {
                self.vault.bump("bot_notify");
                let _ = self.vault.effect_finish(eid, owner(), "done", "posted");
                tracing::info!("woke @{from} with the answer to {tid}")
            }
            Err(e) => {
                let _ = self.vault.effect_finish(eid, owner(), "failed", &e.to_string());
                tracing::warn!("could not wake @{from} with the answer to {tid}: {e}")
            }
        }
    }

    /// Drive a queued "dispatch" effect: claim it with a lease covering the longest wake, run the
    /// ticket (resume, webhook, CLI or inbox), and record that it ran.
    async fn drive_dispatch(self: Arc<Self>, eid: i64, ticket: String) {
        let lease = config::wake_timeout_secs().max(config::webhook_timeout_secs()) as i64 + 120;
        if !self.vault.effect_claim(eid, owner(), lease).unwrap_or(false) {
            return;
        }
        self.clone().run_ticket(ticket).await;
        let _ = self.vault.effect_finish(eid, owner(), "done", "");
    }

    /// The outbox after a restart (or a driver that died): an effect whose driver vanished before
    /// starting anything is driven again; one that may have run (a dispatch whose agent run started,
    /// a notify that may have posted) is closed, never repeated blindly; its ticket says so.
    pub fn reconcile_effects(self: &Arc<Self>) -> usize {
        self.reconcile_effects_after(10)
    }

    /// `reconcile_effects`, treating effects queued for more than `queued_secs` as never picked up.
    pub fn reconcile_effects_after(self: &Arc<Self>, queued_secs: i64) -> usize {
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return 0 };
        // Request and choice claims of a process that died mid-request (handling one takes seconds).
        let mut n = self.vault.release_stale_claims(queued_secs.max(0) * 30).unwrap_or(0);
        for (id, kind, ticket, state, old) in self.vault.effects_stale(queued_secs).unwrap_or_default() {
            match (kind.as_str(), state.as_str()) {
                ("dispatch", "queued") => {
                    rt.spawn(self.clone().drive_dispatch(id, ticket));
                }
                ("notify", "queued") => {
                    rt.spawn(self.clone().drive_notify(id, ticket));
                }
                ("dispatch", _) => {
                    let started = self.vault.runs(&ticket).unwrap_or_default().iter().any(|r| r["mode"] != "skipped-resume")
                        || self.vault.ticket(&ticket).ok().flatten().is_some_and(|t| t["status"] == "running");
                    if !started {
                        if self.vault.effect_requeue(id, old.as_deref()).unwrap_or(false) {
                            rt.spawn(self.clone().drive_dispatch(id, ticket));
                        }
                    } else if self.vault.effect_abandon(id, old.as_deref(), "AgentMux stopped while this run was in progress; its result is unknown").unwrap_or(false) {
                        let _ = self.finish(&ticket, "expired", "AgentMux stopped while this was being worked on, so the result is unknown. Ask again (a late answer is still accepted).", None);
                    }
                }
                _ => {
                    let _ = self.vault.effect_abandon(id, old.as_deref(), "AgentMux stopped while sending this; not sent again in case it went out");
                }
            }
            n += 1;
        }
        n
    }

    /// Close questions that were never going to be answered: the recipient is woken by AgentMux (CLI or
    /// webhook), the wake window has long passed, and nothing finished the ticket (the app was restarted
    /// or the wake never started). Without this they stay open and block the next question to that agent.
    pub fn sweep_stale(self: &Arc<Self>) -> usize {
        self.reconcile_effects();
        self.sweep_stale_after(60)
    }

    pub fn sweep_stale_after(self: &Arc<Self>, grace_secs: i64) -> usize {
        let kinds: std::collections::HashMap<String, String> = self
            .vault
            .providers()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| Some((p["id"].as_str()?.to_string(), p["wakeKind"].as_str()?.to_string())))
            .collect();
        let now = chrono::Utc::now();
        let mut n = 0;
        for t in self.vault.open_tickets().unwrap_or_default() {
            let (Some(id), Some(to), Some(made)) = (t["id"].as_str(), t["to"].as_str(), t["createdAt"].as_str()) else { continue };
            let window = match kinds.get(to).map(String::as_str) {
                Some("cli") => config::wake_timeout_secs(),
                Some("webhook") => config::webhook_timeout_secs(),
                _ => continue, // inbox-only agents answer whenever they next look
            };
            let Ok(made) = chrono::DateTime::parse_from_rfc3339(made) else { continue };
            if (now - made.with_timezone(&chrono::Utc)).num_seconds() > window as i64 + grace_secs {
                let msg = "No answer arrived and the wake isn't running (AgentMux may have restarted). Ask again.";
                if self.finish(id, "expired", msg, None).unwrap_or(false) {
                    n += 1;
                }
            }
        }
        n
    }

    /// The asker has this ticket's final answer now: don't wake it later with the same answer.
    pub fn mark_delivered(&self, t: &Value) -> Result<()> {
        if !matches!(t["status"].as_str(), Some("pending") | Some("running")) {
            if let Some(id) = t["id"].as_str() {
                self.vault.set_setting(&format!("ticket.{id}.delivered"), "1")?;
            }
        }
        Ok(())
    }

    /// Wait up to `wait_s` for a ticket to leave pending/running; returns its final or current state.
    pub async fn wait_ticket(&self, ticket_id: &str, wait_s: u64) -> Result<Value> {
        let n = self.notifier(ticket_id);
        let deadline = Instant::now() + Duration::from_secs(wait_s.min(110));
        loop {
            let t = self.vault.ticket(ticket_id)?.ok_or_else(|| anyhow!("unknown ticket {ticket_id}"))?;
            if !matches!(t["status"].as_str(), Some("pending") | Some("running")) {
                // The caller marks it delivered (`mark_delivered`) once its response is built.
                return Ok(t);
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Ok(t);
            }
            // Poll at least once a second: notify_waiters() stores no permit.
            let _ = tokio::time::timeout(rem.min(Duration::from_secs(1)), n.notified()).await;
        }
    }
}
