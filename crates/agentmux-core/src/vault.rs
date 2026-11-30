use crate::config;
use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::collections::HashMap;
use std::sync::Mutex;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS providers(
  id TEXT PRIMARY KEY, name TEXT, wake_kind TEXT,
  connected_at TEXT, last_seen TEXT, calls INTEGER DEFAULT 0);
CREATE TABLE IF NOT EXISTS rooms(
  id TEXT PRIMARY KEY, title TEXT, kind TEXT, workspace_path TEXT,
  branch TEXT, allow_edits INTEGER DEFAULT 0, updated_at TEXT);
CREATE TABLE IF NOT EXISTS room_members(
  room_id TEXT, provider_id TEXT, PRIMARY KEY(room_id, provider_id));
CREATE TABLE IF NOT EXISTS sessions(
  id TEXT PRIMARY KEY, room_id TEXT, title TEXT, status TEXT, started_at TEXT);
CREATE TABLE IF NOT EXISTS messages(
  id TEXT PRIMARY KEY, session_id TEXT, room_id TEXT, sender TEXT, recipient TEXT,
  kind TEXT, text TEXT, code TEXT, ticket_id TEXT, created_at TEXT);
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(text, content='messages', content_rowid='rowid');
CREATE TRIGGER IF NOT EXISTS messages_ai AFTER INSERT ON messages BEGIN
  INSERT INTO messages_fts(rowid, text) VALUES (new.rowid, new.text);
END;
CREATE TABLE IF NOT EXISTS tickets(
  id TEXT PRIMARY KEY, session_id TEXT, room_id TEXT, sender TEXT, recipient TEXT,
  question TEXT, status TEXT, hop INTEGER, then_to TEXT, answer TEXT,
  created_at TEXT, answered_at TEXT);
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE IF NOT EXISTS context(
  room_id TEXT, kind TEXT, content TEXT, captured_at TEXT, PRIMARY KEY(room_id, kind));
CREATE TABLE IF NOT EXISTS room_folders(path TEXT PRIMARY KEY, room_id TEXT);
CREATE TABLE IF NOT EXISTS embeddings(
  message_id TEXT PRIMARY KEY, session_id TEXT, room_id TEXT, model TEXT, vec BLOB);
CREATE TABLE IF NOT EXISTS summaries(
  session_id TEXT PRIMARY KEY, room_id TEXT, content TEXT, msg_count INTEGER, engine TEXT, updated_at TEXT,
  model TEXT, vec BLOB);
CREATE TABLE IF NOT EXISTS briefs(room_id TEXT PRIMARY KEY, content TEXT, updated_at TEXT);
CREATE TABLE IF NOT EXISTS route_log(
  id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT, agent TEXT, room_id TEXT, topic TEXT, method TEXT,
  chosen TEXT, top TEXT, confidence REAL, engine TEXT, options TEXT, resolved TEXT);
CREATE TABLE IF NOT EXISTS agent_threads(
  agent TEXT, thread_key TEXT, cwd TEXT, session_id TEXT, last_seen TEXT, PRIMARY KEY(agent, thread_key));
CREATE TABLE IF NOT EXISTS attachments(
  id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, room_id TEXT, name TEXT, mime TEXT, size INTEGER,
  path TEXT, caption TEXT, created_at TEXT);
CREATE TABLE IF NOT EXISTS notices(
  id INTEGER PRIMARY KEY AUTOINCREMENT, agent TEXT, room_id TEXT, text TEXT, created_at TEXT);
CREATE TABLE IF NOT EXISTS am_revoked(
  agent TEXT NOT NULL, since TEXT NOT NULL, at TEXT NOT NULL, PRIMARY KEY(agent, since));
CREATE TABLE IF NOT EXISTS am_counter(
  name TEXT PRIMARY KEY, n INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS am_ingress(
  key TEXT PRIMARY KEY, agent TEXT NOT NULL, receipt TEXT, created_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS am_decision(
  id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL, agent TEXT NOT NULL, room_id TEXT, session_id TEXT,
  outcome TEXT NOT NULL, reason TEXT NOT NULL, evidence TEXT, elapsed_ms INTEGER, ticket_id TEXT, pending_id TEXT);
CREATE TABLE IF NOT EXISTS am_result(
  seq INTEGER PRIMARY KEY AUTOINCREMENT, ticket_id TEXT NOT NULL, session_id TEXT, room_id TEXT, agent TEXT,
  attempt_at TEXT NOT NULL, outcome TEXT NOT NULL, verification TEXT NOT NULL, release_stage TEXT, summary TEXT,
  evidence TEXT, head_oid TEXT, observed_at TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS am_result_session ON am_result(session_id, attempt_at, seq);
CREATE TABLE IF NOT EXISTS am_run(
  id INTEGER PRIMARY KEY AUTOINCREMENT, ticket_id TEXT NOT NULL, agent TEXT NOT NULL, mode TEXT NOT NULL,
  native_id TEXT, reason TEXT, started_at TEXT NOT NULL, ended_at TEXT, ok INTEGER, usage TEXT);
CREATE TABLE IF NOT EXISTS am_effect(
  id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, ticket_id TEXT NOT NULL, dedupe TEXT NOT NULL UNIQUE,
  state TEXT NOT NULL, owner TEXT, lease_until TEXT, attempts INTEGER NOT NULL DEFAULT 0, note TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS am_effect_state ON am_effect(state, lease_until);
CREATE TABLE IF NOT EXISTS am_note(
  ticket_id TEXT PRIMARY KEY, by_agent TEXT NOT NULL, from_session TEXT, from_room TEXT,
  to_session TEXT NOT NULL, to_room TEXT NOT NULL, text TEXT NOT NULL, created_at TEXT NOT NULL, answered_at TEXT);
CREATE INDEX IF NOT EXISTS am_note_from ON am_note(from_session);
CREATE TABLE IF NOT EXISTS am_pending(
  id TEXT PRIMARY KEY, agent TEXT NOT NULL, room_id TEXT NOT NULL, request TEXT NOT NULL, options TEXT NOT NULL,
  route_log_id INTEGER, created_at TEXT NOT NULL, expires_at TEXT NOT NULL, consumed_by TEXT, consumed_at TEXT);
"#;

/// Settings that travel with a sync. Webhook URLs, tokens and tunnel ids are deliberately absent:
/// they belong to one machine's Keychain and Cloudflare login.
pub const SYNC_SETTINGS: &[&str] = &[
    "tunnel.provider",
    "tunnel.cf_hostname",
    "tunnel.cf_zone",
    "tunnel.cf_mode",
    "tunnel.ngrok_domain",
    "tunnel.autostart",
    "updates.auto",
];

/// Result of claiming a request key (`Vault::ingress_claim`).
#[derive(Debug, Clone, PartialEq)]
pub enum Ingress {
    New,
    Done(String),
    InFlight,
}

/// Result of claiming a pending choice (`Vault::pending_claim`).
#[derive(Debug, Clone, PartialEq)]
pub enum PendingClaim {
    /// Ours to resolve; finish or release with this token.
    Claimed(String),
    /// Already resolved into this ticket.
    Done(String),
    /// Being resolved right now by another call.
    InFlight,
    Expired,
    NotFound,
}

pub struct Vault {
    conn: Mutex<Connection>,
    threads_dir: PathBuf,
}

pub fn now() -> String {
    Utc::now().to_rfc3339()
}

pub fn new_id(prefix: &str) -> String {
    format!("{}-{}", prefix, &uuid::Uuid::new_v4().simple().to_string()[..12])
}

fn secure_dir(p: &Path) -> Result<()> {
    std::fs::create_dir_all(p)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Atomic write: tmp file (0600) + fsync + rename.
pub fn atomic_write(path: &Path, content: &str) -> Result<()> {
    // A private temp file per write, so two writers (processes or threads) never share one.
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.tmp-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

impl Vault {
    pub fn open() -> Result<Self> {
        Self::open_at(&config::db_path(), &config::threads_dir())
    }

    pub fn open_at(db: &Path, threads_dir: &Path) -> Result<Self> {
        if let Some(parent) = db.parent() {
            secure_dir(parent)?;
        }
        secure_dir(threads_dir)?;
        let conn = Connection::open(db).context("open vault.db")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(db, std::fs::Permissions::from_mode(0o600));
        }
        let v = Vault { conn: Mutex::new(conn), threads_dir: threads_dir.to_path_buf() };
        v.seed_providers()?;
        Ok(v)
    }

    // ---------- providers ----------

    /// Make sure every registered provider (built-in or manifest) has a row. Cheap; safe to repeat.
    pub fn seed_providers(&self) -> Result<()> {
        for p in crate::providers::all() {
            let i = p.info();
            self.conn.lock().unwrap().execute(
                "INSERT OR IGNORE INTO providers(id, name, wake_kind, calls, family) VALUES(?1, ?2, ?3, 0, ?4)",
                params![i.id, i.name, default_wake_kind(&i.id), family_of(&i.id)],
            )?;
        }
        Ok(())
    }

    /// AgentMux was removed from the agent's config: it is no longer connected until its next handshake.
    pub fn clear_connection(&self, id: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("UPDATE providers SET connected_at = NULL WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Mark a provider as having completed a real MCP handshake.
    pub fn mark_connected(&self, id: &str) -> Result<()> {
        let t = now();
        self.conn.lock().unwrap().execute(
            "UPDATE providers SET connected_at = COALESCE(connected_at, ?2), last_seen = ?2 WHERE id = ?1",
            params![id, t],
        )?;
        Ok(())
    }

    pub fn touch_provider(&self, id: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE providers SET last_seen = ?2, calls = calls + 1 WHERE id = ?1",
            params![id, now()],
        )?;
        Ok(())
    }

    pub fn set_wake_kind(&self, id: &str, kind: &str) -> Result<()> {
        self.conn
            .lock()
            .unwrap()
            .execute("UPDATE providers SET wake_kind = ?2 WHERE id = ?1", params![id, kind])?;
        Ok(())
    }

    pub fn providers(&self) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, name, wake_kind, connected_at, last_seen, calls, description, family, registered FROM providers ORDER BY rowid",
        )?;
        let rows = st.query_map([], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?,
                "wakeKind": r.get::<_, Option<String>>(2)?,
                "connectedAt": r.get::<_, Option<String>>(3)?,
                "lastSeen": r.get::<_, Option<String>>(4)?,
                "calls": r.get::<_, i64>(5)?,
                "description": r.get::<_, Option<String>>(6)?,
                "family": r.get::<_, Option<String>>(7)?,
                "registered": r.get::<_, Option<i64>>(8)?.unwrap_or(0) != 0,
            }))
        })?;
        let mut out: Vec<Value> = rows.collect::<std::result::Result<_, _>>()?;
        drop(st);
        drop(c);
        for p in out.iter_mut() {
            let id = p["id"].as_str().unwrap_or("").to_string();
            p["canAsk"] = json!(self.can_ask(&id));
        }
        Ok(out)
    }

    /// May this Grok bot start conversations with other agents over the tunnel? On unless switched off.
    pub fn can_ask(&self, id: &str) -> bool {
        config::is_grok_family(id) && self.setting(&format!("bot.{id}.can_ask")).ok().flatten().as_deref() != Some("0")
    }

    pub fn set_can_ask(&self, id: &str, on: bool) -> Result<()> {
        if !config::is_grok_family(id) {
            anyhow::bail!("only Grok bots use this setting");
        }
        if !self.is_agent(id) {
            anyhow::bail!("unknown bot '{id}'");
        }
        let key = format!("bot.{id}.can_ask");
        self.set_setting(&key, if on { "1" } else { "0" })
    }

    /// A fixed agent or a bot that exists in `providers`.
    pub fn is_agent(&self, id: &str) -> bool {
        config::is_known_agent(id)
            || self
                .conn
                .lock()
                .unwrap()
                .query_row("SELECT 1 FROM providers WHERE id = ?1", params![id], |_| Ok(()))
                .optional()
                .ok()
                .flatten()
                .is_some()
    }

    pub fn agent_name(&self, id: &str) -> String {
        self.conn
            .lock()
            .unwrap()
            .query_row("SELECT name FROM providers WHERE id = ?1", params![id], |r| r.get::<_, String>(0))
            .optional()
            .ok()
            .flatten()
            .unwrap_or_else(|| config::agent_name(id))
    }

    /// Create another Grok bot contact; returns its id (`grok:<slug>`).
    pub fn add_bot(&self, name: &str) -> Result<String> {
        let name = name.trim();
        let base = config::slug(name);
        if base.is_empty() {
            anyhow::bail!("give the bot a name (letters or numbers)");
        }
        // One write transaction (also across processes): the provider and its registration start
        // appear together, or not at all.
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut id = format!("grok:{base}");
        let mut n = 2;
        while tx.query_row("SELECT 1 FROM providers WHERE id = ?1", params![id], |_| Ok(())).optional()?.is_some() {
            id = format!("grok:{base}-{n}");
            n += 1;
        }
        tx.execute(
            "INSERT INTO providers(id, name, wake_kind, calls, family, registered) VALUES(?1, ?2, 'inbox', 0, 'grok', 1)",
            params![id, name],
        )?;
        // When this registration began: a bot added later under a reused name doesn't inherit the
        // old bot's threads (`took_part`, `participant_sessions`). A leftover pre-upgrade mark under
        // this id never applies to a new registration.
        tx.execute("INSERT OR REPLACE INTO settings(key, value) VALUES(?1, ?2)", params![format!("bot.{id}.since"), now()])?;
        tx.execute("DELETE FROM settings WHERE key = ?1", params![format!("bot.{id}.legacy_token")])?;
        tx.commit()?;
        Ok(id)
    }

    /// Delete a bot contact. The fixed agents (including the original `grok`) cannot be removed.
    /// Returns the removed registration's start, so cleanup outside the vault (its stored token) can
    /// be scoped to that registration. Provider and registration data go in one transaction.
    pub fn remove_bot(&self, id: &str) -> Result<String> {
        if !id.starts_with("grok:") {
            anyhow::bail!("only added Grok bots can be removed");
        }
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let since: String = tx.query_row("SELECT value FROM settings WHERE key = ?1", params![format!("bot.{id}.since")], |r| r.get(0)).optional()?.unwrap_or_default();
        // The removed registration is revoked for good: a stale sync can't bring it (or its token) back.
        // If its start is missing, the registration its token binding names is revoked instead, and the
        // binding is dropped: whatever is left can only be used after fresh authorization.
        if !since.is_empty() {
            tx.execute("INSERT OR IGNORE INTO am_revoked(agent, since, at) VALUES(?1,?2,?3)", params![id, since, now()])?;
        } else {
            let bind: Option<String> = tx.query_row("SELECT value FROM settings WHERE key = ?1", params![format!("bot.{id}.token_bind")], |r| r.get(0)).optional()?;
            if let Some(bound_since) = bind.as_deref().and_then(|b| b.split_once('|')).map(|(s, _)| s.to_string()).filter(|s| !s.is_empty()) {
                tx.execute("INSERT OR IGNORE INTO am_revoked(agent, since, at) VALUES(?1,?2,?3)", params![id, bound_since, now()])?;
            }
            tx.execute("DELETE FROM settings WHERE key = ?1", params![format!("bot.{id}.token_bind")])?;
        }
        let c = &tx;
        c.execute("DELETE FROM providers WHERE id = ?1", params![id])?;
        c.execute("DELETE FROM room_members WHERE provider_id = ?1", params![id])?;
        c.execute("DELETE FROM settings WHERE key = ?1", params![format!("bot.{id}.can_ask")])?;
        // Its thread handles die with it: a new bot added under the same name gets a new salt.
        c.execute("DELETE FROM settings WHERE key = ?1", params![format!("handles.salt.{id}")])?;
        // Nothing of its state carries over to a bot added later under the same name.
        // Its token binding stays (a retained copy of its token can never match a new registration),
        // and a bot re-added later is not a pre-upgrade bot that may adopt an unbound token.
        // Its webhook URL goes too (in this transaction; its key outside the vault, scoped to this
        // registration: `webhook::forget`). Its wake mode goes with the provider row.
        for key in [format!("bot.{id}.since"), format!("bot.{id}.legacy_token"), format!("agent.{id}.room"), format!("updates.{id}.seen"), format!("webhook.{id}.url")] {
            c.execute("DELETE FROM settings WHERE key = ?1", params![key])?;
        }
        tx.commit()?;
        Ok(since)
    }

    /// The agent describes itself (or the user renames it).
    pub fn set_profile(&self, id: &str, name: &str, description: Option<&str>) -> Result<()> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 60 {
            anyhow::bail!("name must be 1-60 characters");
        }
        let desc: Option<String> = description.map(|d| d.trim().chars().take(240).collect()).filter(|d: &String| !d.is_empty());
        // Names identify agents to people and to other agents, so no two share one.
        let clash: Option<String> = self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT id FROM providers WHERE lower(name) = lower(?1) AND id != ?2", params![name, id], |r| r.get(0))
            .optional()?;
        if let Some(other) = clash {
            anyhow::bail!("'{name}' is already the name of @{other}; pick another");
        }
        self.conn.lock().unwrap().execute(
            "UPDATE providers SET name = ?2, description = COALESCE(?3, description), registered = 1 WHERE id = ?1",
            params![id, name, desc],
        )?;
        Ok(())
    }

    // ---------- rooms / sessions ----------

    /// The room a workspace folder is filed under, if any. Read-only.
    pub fn lookup_room(&self, workspace: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT f.room_id FROM room_folders f JOIN rooms r ON r.id = f.room_id WHERE f.path = ?1", params![workspace], |r| r.get(0))
            .optional()?)
    }

    /// Find or create the room for a workspace. Creates no session: threads are only started by an
    /// accepted decision (`Core::start_ticket_decided`) or the UI's explicit "New session".
    pub fn ensure_room_only(&self, workspace: &str, branch: &str) -> Result<String> {
        // A folder assigned to a product room (`assign_folder`) goes there.
        if let Some(room) = self.lookup_room(workspace)? {
            return Ok(room);
        }
        let slug = slugify(workspace);
        // Cloud bots have no folder; their questions use the AgentMux home as a neutral room.
        let title = if Path::new(workspace) == config::home() {
            "Cloud bots".to_string()
        } else {
            Path::new(workspace).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| workspace.to_string())
        };
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT OR IGNORE INTO rooms(id, title, kind, workspace_path, branch, updated_at) VALUES(?1, ?2, 'group', ?3, ?4, ?5)",
            params![slug, title, workspace, branch, now()],
        )?;
        c.execute("UPDATE rooms SET branch = ?2 WHERE id = ?1 AND ?2 != ''", params![slug, branch])?;
        c.execute("INSERT OR IGNORE INTO room_folders(path, room_id) VALUES(?1, ?2)", params![workspace, slug])?;
        Ok(slug)
    }

    pub fn latest_session(&self, room: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT id FROM sessions WHERE room_id = ?1 ORDER BY started_at DESC LIMIT 1",
                params![room],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn add_member(&self, room: &str, agent: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT OR IGNORE INTO room_members(room_id, provider_id) VALUES(?1, ?2)",
            params![room, agent],
        )?;
        Ok(())
    }

    /// A new session. A non-empty `title` names it (and, as a topic, routes later questions on the
    /// same topic to it); otherwise it is "Session #N".
    pub fn new_session(&self, room: &str, title: &str) -> Result<String> {
        let c = self.conn.lock().unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM sessions WHERE room_id = ?1", params![room], |r| r.get(0))?;
        let sid = new_id("sess");
        let (title, topic) = match clean_title(title) {
            Some(t) => (t.clone(), Some(topic_key(&t))),
            None => (format!("Session #{}", n + 1), None),
        };
        c.execute(
            "INSERT INTO sessions(id, room_id, title, status, started_at, topic) VALUES(?1, ?2, ?3, 'Active', ?4, ?5)",
            params![sid, room, title, now(), topic],
        )?;
        Ok(sid)
    }

    /// Rename a session. The new name is also its topic, so later questions using it land here.
    pub fn rename_session(&self, session: &str, title: &str) -> Result<()> {
        let t = clean_title(title).ok_or_else(|| anyhow::anyhow!("a session needs a name"))?;
        let n = self.conn.lock().unwrap().execute(
            "UPDATE sessions SET title = ?2, topic = ?3 WHERE id = ?1",
            params![session, t, topic_key(&t)],
        )?;
        if n == 0 {
            anyhow::bail!("unknown session '{session}'");
        }
        Ok(())
    }

    /// Rename a room. Returns (old name, new name). Names are unique, ignoring case.
    pub fn rename_room(&self, room: &str, title: &str) -> Result<(String, String)> {
        let t = clean_title(title).ok_or_else(|| anyhow::anyhow!("a room needs a name"))?;
        let c = self.conn.lock().unwrap();
        let old: String = c
            .query_row("SELECT title FROM rooms WHERE id = ?1", params![room], |r| r.get(0))
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("unknown room '{room}'"))?;
        let clash: Option<String> = c
            .query_row("SELECT id FROM rooms WHERE lower(title) = lower(?1) AND id != ?2", params![t, room], |r| r.get(0))
            .optional()?;
        if clash.is_some() {
            anyhow::bail!("a room called '{t}' already exists; merge into it instead");
        }
        c.execute("UPDATE rooms SET title = ?2 WHERE id = ?1", params![room, t])?;
        Ok((old, t))
    }

    /// File a folder under a product room; questions asked from it go there from now on.
    pub fn assign_folder(&self, path: &str, room: &str) -> Result<()> {
        let c = self.conn.lock().unwrap();
        let exists: Option<i64> = c.query_row("SELECT 1 FROM rooms WHERE id = ?1", params![room], |r| r.get(0)).optional()?;
        if exists.is_none() {
            anyhow::bail!("unknown room '{room}'");
        }
        c.execute(
            "INSERT INTO room_folders(path, room_id) VALUES(?1, ?2) ON CONFLICT(path) DO UPDATE SET room_id = excluded.room_id",
            params![path, room],
        )?;
        Ok(())
    }

    /// A new, empty product room with a name (no folder yet). Returns its id.
    pub fn create_room(&self, title: &str) -> Result<String> {
        let t = clean_title(title).ok_or_else(|| anyhow::anyhow!("a room needs a name"))?;
        if self.find_room(&t)?.is_some() {
            anyhow::bail!("a room called '{t}' already exists");
        }
        let id = format!("{}-{}", slugify_name(&t), &new_id("r")[2..8]);
        self.conn.lock().unwrap().execute(
            "INSERT INTO rooms(id, title, kind, workspace_path, branch, updated_at) VALUES(?1, ?2, 'group', '', '', ?3)",
            params![id, t, now()],
        )?;
        Ok(id)
    }

    /// Fold room `from` into `into`: sessions, messages, questions, members and folders move;
    /// `from` is removed. Nothing is lost.
    pub fn merge_room(&self, from: &str, into: &str) -> Result<()> {
        if from == into {
            anyhow::bail!("can't merge a room into itself");
        }
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        for id in [from, into] {
            if tx.query_row("SELECT 1 FROM rooms WHERE id = ?1", params![id], |r| r.get::<_, i64>(0)).optional()?.is_none() {
                anyhow::bail!("unknown room '{id}'");
            }
        }
        for table in ["sessions", "messages", "tickets", "notices", "am_result", "am_decision", "am_pending"] {
            tx.execute(&format!("UPDATE {table} SET room_id = ?2 WHERE room_id = ?1"), params![from, into])?;
        }
        tx.execute("INSERT OR IGNORE INTO room_members(room_id, provider_id) SELECT ?2, provider_id FROM room_members WHERE room_id = ?1", params![from, into])?;
        tx.execute("DELETE FROM room_members WHERE room_id = ?1", params![from])?;
        tx.execute("UPDATE room_folders SET room_id = ?2 WHERE room_id = ?1", params![from, into])?;
        tx.execute("INSERT OR IGNORE INTO context(room_id, kind, content, captured_at) SELECT ?2, kind, content, captured_at FROM context WHERE room_id = ?1", params![from, into])?;
        tx.execute("DELETE FROM context WHERE room_id = ?1", params![from])?;
        tx.execute("DELETE FROM rooms WHERE id = ?1", params![from])?;
        tx.execute("UPDATE rooms SET updated_at = ?2 WHERE id = ?1", params![into, now()])?;
        tx.commit()?;
        Ok(())
    }

    /// Delete room `room` for good: its threads, messages (and their search index), questions,
    /// summaries, briefs, folders and attachment records. Returns the attachment files to remove.
    /// Refuses while an agent is still working on a question there.
    pub fn delete_room(&self, room: &str) -> Result<Vec<String>> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        if tx.query_row("SELECT 1 FROM rooms WHERE id = ?1", params![room], |r| r.get::<_, i64>(0)).optional()?.is_none() {
            anyhow::bail!("unknown room '{room}'");
        }
        if tx.query_row("SELECT 1 FROM tickets WHERE room_id = ?1 AND status = 'running' LIMIT 1", params![room], |r| r.get::<_, i64>(0)).optional()?.is_some() {
            anyhow::bail!("an agent is still answering a question in this room; try again when it's done");
        }
        let files: Vec<String> = {
            let mut st = tx.prepare("SELECT path FROM attachments WHERE room_id = ?1")?;
            let v = st.query_map(params![room], |r| r.get::<_, Option<String>>(0))?.filter_map(|x| x.ok().flatten()).collect();
            v
        };
        // The search index is external-content: remove its rows before the messages go.
        tx.execute("INSERT INTO messages_fts(messages_fts, rowid, text) SELECT 'delete', rowid, text FROM messages WHERE room_id = ?1", params![room])?;
        tx.execute("DELETE FROM agent_threads WHERE session_id IN (SELECT id FROM sessions WHERE room_id = ?1)", params![room])?;
        // What hangs off the room's tickets (runs, outbox effects) goes with them.
        for table in ["am_run", "am_effect"] {
            tx.execute(&format!("DELETE FROM {table} WHERE ticket_id IN (SELECT id FROM tickets WHERE room_id = ?1)"), params![room])?;
        }
        for table in ["am_result", "am_decision", "am_pending", "messages", "tickets", "notices", "attachments", "embeddings", "summaries", "briefs", "context", "room_members", "room_folders", "route_log", "sessions"] {
            tx.execute(&format!("DELETE FROM {table} WHERE room_id = ?1"), params![room])?;
        }
        // Agents whose current room this was start fresh.
        tx.execute("DELETE FROM settings WHERE key LIKE 'agent.%.room' AND value = ?1", params![room])?;
        tx.execute("DELETE FROM rooms WHERE id = ?1", params![room])?;
        tx.commit()?;
        Ok(files)
    }

    /// A message for an agent about its room (renamed, merged): shown in mux_updates and the
    /// Claude Code hook, once.
    pub fn add_notice(&self, agent: &str, room: &str, text: &str) -> Result<()> {
        self.add_thread_notice(agent, room, None, text)
    }

    /// A notice about one thread (someone else's question, answer or note in it). It names the
    /// session, so a cloud bot gets a thread handle with it and can follow up in that thread.
    pub fn add_thread_notice(&self, agent: &str, room: &str, session: Option<&str>, text: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO notices(agent, room_id, text, created_at, session_id) VALUES(?1, ?2, ?3, ?4, ?5)",
            params![agent, room, text, now(), session],
        )?;
        Ok(())
    }

    /// Agents that took part in a room.
    pub fn room_members(&self, room: &str) -> Result<Vec<String>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT provider_id FROM room_members WHERE room_id = ?1 ORDER BY rowid")?;
        Ok(st.query_map(params![room], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?)
    }

    /// The room's session ids.
    pub fn session_ids(&self, room: &str) -> Result<Vec<String>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT id FROM sessions WHERE room_id = ?1 ORDER BY started_at")?;
        Ok(st.query_map(params![room], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?)
    }

    /// Was this folder already filed under a room?
    pub fn folder_room(&self, path: &str) -> Result<Option<String>> {
        Ok(self.conn.lock().unwrap().query_row("SELECT room_id FROM room_folders WHERE path = ?1", params![path], |r| r.get(0)).optional()?)
    }

    /// A room by id or, case-insensitively, by its name.
    pub fn find_room(&self, id_or_name: &str) -> Result<Option<String>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(
            "SELECT id FROM rooms WHERE id = ?1 OR lower(title) = lower(?1) ORDER BY id = ?1 DESC, updated_at DESC LIMIT 1",
            params![id_or_name.trim()],
            |r| r.get(0),
        )
        .optional()?)
    }

    /// The room's session whose topic or name matches `topic`, most recently active first.
    pub fn session_for_topic(&self, room: &str, topic: &str) -> Result<Option<String>> {
        let want = topic_key(topic);
        if want.is_empty() {
            return Ok(None);
        }
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT s.id, s.title, s.topic FROM sessions s WHERE s.room_id = ?1
             ORDER BY COALESCE((SELECT MAX(created_at) FROM messages m WHERE m.session_id = s.id), s.started_at) DESC",
        )?;
        let rows: Vec<(String, String, Option<String>)> =
            st.query_map(params![room], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<std::result::Result<_, _>>()?;
        Ok(rows.into_iter().find(|(_, title, t)| topics_match(&want, t.as_deref().unwrap_or(&topic_key(title)))).map(|(id, ..)| id))
    }

    /// Give an unnamed session a topic (the first question that names one).
    pub fn set_session_topic_if_unnamed(&self, session: &str, topic: &str) -> Result<()> {
        if let Some(t) = clean_title(topic) {
            self.conn.lock().unwrap().execute(
                "UPDATE sessions SET title = ?2, topic = ?3 WHERE id = ?1 AND topic IS NULL AND title LIKE 'Session #%'",
                params![session, t, topic_key(&t)],
            )?;
        }
        Ok(())
    }

    /// The session in this room where `a` and `b` last talked, however long ago.
    /// Only tickets from the current registrations of both (a re-added bot has no pair history).
    pub fn last_pair_session(&self, room: &str, a: &str, b: &str) -> Result<Option<String>> {
        let since = self.agent_since(a)?.max(self.agent_since(b)?);
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT session_id FROM tickets WHERE room_id = ?1
                   AND ((sender = ?2 AND recipient = ?3) OR (sender = ?3 AND recipient = ?2)) AND created_at >= ?4
                 ORDER BY created_at DESC LIMIT 1",
                params![room, a, b, since],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Did `agent` (this registration of it) ask or answer anything in this session? The access
    /// check for a cloud bot's reads (search, brief, attachments) and for issuing it a thread handle.
    pub fn took_part(&self, session: &str, agent: &str) -> Result<bool> {
        let since = self.agent_since(agent)?;
        let n: i64 = self.conn.lock().unwrap().query_row(
            "SELECT COUNT(*) FROM tickets WHERE session_id = ?1 AND (sender = ?2 OR recipient = ?2) AND created_at >= ?3",
            params![session, agent, since],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// Every session `agent` (this registration of it) took part in.
    pub fn participant_sessions(&self, agent: &str) -> Result<Vec<String>> {
        let since = self.agent_since(agent)?;
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT DISTINCT session_id FROM tickets WHERE (sender = ?1 OR recipient = ?1) AND created_at >= ?2")?;
        Ok(st.query_map(params![agent, since], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?)
    }

    /// Was ticket `t` (a `ticket()` view) created during `agent`'s current registration? A ticket
    /// from a removed bot that had the same id is never delivered to, or answerable by, its successor.
    pub fn ticket_is_current(&self, t: &Value, agent: &str) -> Result<bool> {
        Ok(t["createdAt"].as_str().unwrap_or("") >= self.agent_since(agent)?.as_str())
    }

    /// Was this registration of `agent` removed (revoked) on this vault?
    pub fn is_revoked(&self, agent: &str, since: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row("SELECT 1 FROM am_revoked WHERE agent = ?1 AND since = ?2", params![agent, since], |_| Ok(())).optional()?.is_some())
    }

    /// When the current registration of `agent` began ("" = always: fixed agents and bots added
    /// before registration times were kept).
    ///
    /// An added bot (`grok:<slug>`) always has one (set with the provider, backfilled on upgrade).
    /// If it's missing (removed, or a removal racing a re-add), the answer fails closed: a start
    /// after every timestamp, so no history counts as this bot's.
    pub fn agent_since(&self, agent: &str) -> Result<String> {
        Ok(match self.setting(&format!("bot.{agent}.since"))? {
            Some(s) => s,
            None if agent.starts_with("grok:") => "~".to_string(),
            None => String::new(),
        })
    }

    /// Threads an agent took part in, with their rooms.
    pub fn agent_sessions(&self, agent: &str) -> Result<Vec<(String, String)>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT DISTINCT session_id, room_id FROM messages WHERE sender = ?1 OR recipient = ?1")?;
        Ok(st.query_map(params![agent], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?)
    }

    /// Agents that took part in a thread (asked, answered or posted).
    pub fn session_members(&self, session: &str) -> Result<Vec<String>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT DISTINCT who FROM (SELECT sender AS who, rowid AS r FROM messages WHERE session_id = ?1
                                       UNION ALL SELECT recipient, rowid FROM messages WHERE session_id = ?1)
             WHERE who IS NOT NULL AND who NOT IN ('user', 'agentmux', 'all') ORDER BY who",
        )?;
        Ok(st.query_map(params![session], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?)
    }

    pub fn session_title(&self, session: &str) -> Result<Option<String>> {
        Ok(self.conn.lock().unwrap().query_row("SELECT title FROM sessions WHERE id = ?1", params![session], |r| r.get(0)).optional()?)
    }

    /// A chat client reported its current chat (thread key) in `cwd` (Claude Code's hook does).
    pub fn touch_thread(&self, agent: &str, key: &str, cwd: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO agent_threads(agent, thread_key, cwd, session_id, last_seen) VALUES(?1,?2,?3,NULL,?4)
             ON CONFLICT(agent, thread_key) DO UPDATE SET cwd = excluded.cwd, last_seen = excluded.last_seen",
            params![agent, key, cwd, now()],
        )?;
        Ok(())
    }

    /// The chat `agent` is most recently active in, in this folder (within 15 minutes), and the
    /// AgentMux thread it's bound to, if any.
    pub fn active_thread(&self, agent: &str, cwd: &str) -> Result<Option<(String, Option<String>)>> {
        let since = (Utc::now() - chrono::Duration::minutes(15)).to_rfc3339();
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT thread_key, session_id FROM agent_threads WHERE agent = ?1 AND cwd = ?2 AND last_seen >= ?3 ORDER BY last_seen DESC LIMIT 1",
                params![agent, cwd, since],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub fn bind_thread(&self, agent: &str, key: &str, session: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("UPDATE agent_threads SET session_id = ?3 WHERE agent = ?1 AND thread_key = ?2", params![agent, key, session])?;
        Ok(())
    }

    /// The AgentMux thread a chat is bound to.
    pub fn thread_binding(&self, agent: &str, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT session_id FROM agent_threads WHERE agent = ?1 AND thread_key = ?2", params![agent, key], |r| r.get(0))
            .optional()?
            .flatten())
    }

    /// The room's sessions for an agent choosing where to talk: name, activity and who took part.
    pub fn session_list(&self, room: &str) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT s.id, s.title, s.started_at,
                    (SELECT COUNT(*) FROM messages m WHERE m.session_id = s.id),
                    (SELECT MAX(created_at) FROM messages m WHERE m.session_id = s.id),
                    (SELECT group_concat(DISTINCT sender) FROM messages m WHERE m.session_id = s.id)
             FROM sessions s WHERE s.room_id = ?1",
        )?;
        let mut rows: Vec<Value> = st
            .query_map(params![room], |r| {
                let who: Option<String> = r.get(5)?;
                Ok(json!({"session": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?,
                          "messages": r.get::<_, i64>(3)?, "lastActivity": r.get::<_, Option<String>>(4)?.unwrap_or(r.get::<_, String>(2)?),
                          "participants": who.map(|w| w.split(',').map(String::from).collect::<Vec<_>>()).unwrap_or_default()}))
            })?
            .collect::<std::result::Result<_, _>>()?;
        rows.sort_by(|a, b| b["lastActivity"].as_str().cmp(&a["lastActivity"].as_str()));
        Ok(rows)
    }

    pub fn session_room(&self, session: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT room_id FROM sessions WHERE id = ?1", params![session], |r| r.get(0))
            .optional()?)
    }

    pub fn session_message_count(&self, session: &str) -> Result<i64> {
        Ok(self.conn.lock().unwrap().query_row("SELECT COUNT(*) FROM messages WHERE session_id = ?1", params![session], |r| r.get(0))?)
    }

    pub fn room(&self, room: &str) -> Result<Option<Value>> {
        let c = self.conn.lock().unwrap();
        let base = c
            .query_row(
                "SELECT id, title, kind, workspace_path, branch, allow_edits, updated_at FROM rooms WHERE id = ?1",
                params![room],
                |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?, "title": r.get::<_, String>(1)?,
                        "kind": r.get::<_, String>(2)?, "workspacePath": r.get::<_, String>(3)?,
                        "branch": r.get::<_, Option<String>>(4)?, "allowEdits": r.get::<_, i64>(5)? != 0,
                        "updatedAt": r.get::<_, String>(6)?,
                    }))
                },
            )
            .optional()?;
        let Some(mut base) = base else { return Ok(None) };
        let mut st = c.prepare("SELECT provider_id FROM room_members WHERE room_id = ?1 ORDER BY rowid")?;
        let members: Vec<String> = st.query_map(params![room], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        base["participants"] = json!(members);
        let mut st = c.prepare("SELECT path FROM room_folders WHERE room_id = ?1 ORDER BY path")?;
        let folders: Vec<String> = st.query_map(params![room], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        base["folders"] = json!(folders);
        let mut st = c.prepare("SELECT id, title, status, started_at, topic FROM sessions WHERE room_id = ?1 ORDER BY started_at DESC")?;
        let sessions: Vec<Value> = st
            .query_map(params![room], |r| {
                Ok(json!({"id": r.get::<_, String>(0)?, "title": r.get::<_, String>(1)?,
                          "status": r.get::<_, String>(2)?, "startedAt": r.get::<_, String>(3)?,
                          "topic": r.get::<_, Option<String>>(4)?}))
            })?
            .collect::<std::result::Result<_, _>>()?;
        base["sessions"] = json!(sessions);
        let mut ctx = serde_json::Map::new();
        let mut st = c.prepare("SELECT kind, content FROM context WHERE room_id = ?1")?;
        for row in st.query_map(params![room], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (k, v) = row?;
            ctx.insert(k, json!(v));
        }
        base["context"] = Value::Object(ctx);
        Ok(Some(base))
    }

    pub fn room_ids(&self) -> Result<Vec<String>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT id FROM rooms ORDER BY updated_at DESC")?;
        Ok(st.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?)
    }

    pub fn set_allow_edits(&self, room: &str, allow: bool) -> Result<()> {
        self.conn
            .lock()
            .unwrap()
            .execute("UPDATE rooms SET allow_edits = ?2 WHERE id = ?1", params![room, allow as i64])?;
        Ok(())
    }

    // ---------- messages ----------

    #[allow(clippy::too_many_arguments)]
    pub fn add_message(
        &self,
        session: &str,
        room: &str,
        sender: &str,
        recipient: Option<&str>,
        kind: &str,
        text: &str,
        code: Option<&str>,
        ticket: Option<&str>,
    ) -> Result<Value> {
        let id = new_id("m");
        let ts = now();
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO messages(id, session_id, room_id, sender, recipient, kind, text, code, ticket_id, created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![id, session, room, sender, recipient, kind, text, code, ticket, ts],
        )?;
        c.execute("UPDATE rooms SET updated_at = ?2 WHERE id = ?1", params![room, ts])?;
        Ok(json!({"id": id, "sessionId": session, "roomId": room, "sender": sender, "recipient": recipient,
                  "type": kind, "text": text, "codeBlock": code, "ticketId": ticket, "createdAt": ts}))
    }

    pub fn messages(&self, session: &str) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, sender, recipient, kind, text, code, ticket_id, created_at FROM messages WHERE session_id = ?1 ORDER BY created_at, rowid",
        )?;
        let rows = st.query_map(params![session], |r| {
            Ok(json!({"id": r.get::<_, String>(0)?, "sender": r.get::<_, String>(1)?,
                      "recipient": r.get::<_, Option<String>>(2)?, "type": r.get::<_, String>(3)?,
                      "text": r.get::<_, String>(4)?, "codeBlock": r.get::<_, Option<String>>(5)?,
                      "ticketId": r.get::<_, Option<String>>(6)?, "createdAt": r.get::<_, String>(7)?}))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn search(&self, query: &str) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        // Quote as a phrase so user input can't be parsed as FTS syntax.
        let q = format!("\"{}\"", query.replace('"', "\"\""));
        let mut st = c.prepare(
            "SELECT m.room_id, m.sender, m.text, m.created_at FROM messages_fts f
             JOIN messages m ON m.rowid = f.rowid WHERE messages_fts MATCH ?1 ORDER BY rank LIMIT 50",
        )?;
        let rows = st.query_map(params![q], |r| {
            Ok(json!({"roomId": r.get::<_, String>(0)?, "sender": r.get::<_, String>(1)?,
                      "text": r.get::<_, String>(2)?, "createdAt": r.get::<_, String>(3)?}))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---------- tickets ----------

    #[allow(clippy::too_many_arguments)]
    pub fn create_ticket(
        &self,
        session: &str,
        room: &str,
        sender: &str,
        recipient: &str,
        question: &str,
        hop: i64,
        then_to: Option<&str>,
        read_only: bool,
    ) -> Result<String> {
        let id = new_id("T");
        // `read_only` is part of the insert, so no reader ever sees the ticket without it.
        self.conn.lock().unwrap().execute(
            "INSERT INTO tickets(id, session_id, room_id, sender, recipient, question, status, hop, then_to, created_at, read_only)
             VALUES(?1,?2,?3,?4,?5,?6,'pending',?7,?8,?9,?10)",
            params![id, session, room, sender, recipient, question, hop, then_to, now(), read_only as i64],
        )?;
        Ok(id)
    }

    /// The thread two agents last talked in (either one asking), within `days`: (session, room).
    pub fn recent_pair_session(&self, a: &str, b: &str, days: i64) -> Result<Option<(String, String)>> {
        // Not before either one's current registration (a re-added bot has no pair history).
        let cutoff = (Utc::now() - chrono::Duration::days(days)).to_rfc3339().max(self.agent_since(a)?).max(self.agent_since(b)?);
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT t.session_id, t.room_id FROM tickets t JOIN rooms r ON r.id = t.room_id
                 WHERE ((t.sender = ?1 AND t.recipient = ?2) OR (t.sender = ?2 AND t.recipient = ?1)) AND t.created_at > ?3
                 ORDER BY t.created_at DESC LIMIT 1",
                params![a, b, cutoff],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub fn open_ticket_between(&self, from: &str, to: &str) -> Result<bool> {
        Ok(self.open_tickets_between(from, to)? > 0)
    }

    /// How many questions `from` has waiting on `to`.
    /// Open questions from `from` to `to`, counting only their current registrations (a removed bot's
    /// leftovers don't fill a new bot's queue).
    pub fn open_tickets_between(&self, from: &str, to: &str) -> Result<i64> {
        let since = self.agent_since(from)?.max(self.agent_since(to)?);
        let n: i64 = self.conn.lock().unwrap().query_row(
            "SELECT COUNT(*) FROM tickets WHERE sender = ?1 AND recipient = ?2 AND status IN ('pending','running') AND created_at >= ?3",
            params![from, to, since],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    /// Tickets still waiting for an answer.
    pub fn open_tickets(&self) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT id, sender, recipient, status, created_at FROM tickets WHERE status IN ('pending','running')")?;
        let rows = st.query_map([], |r| {
            Ok(json!({"id": r.get::<_, String>(0)?, "from": r.get::<_, String>(1)?, "to": r.get::<_, String>(2)?, "status": r.get::<_, String>(3)?, "createdAt": r.get::<_, String>(4)?}))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn ticket(&self, id: &str) -> Result<Option<Value>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(
            "SELECT id, session_id, room_id, sender, recipient, question, status, hop, then_to, answer, created_at, answered_at,
                    COALESCE(read_only, 0)
             FROM tickets WHERE id = ?1",
            params![id],
            |r| {
                Ok(json!({"id": r.get::<_, String>(0)?, "sessionId": r.get::<_, String>(1)?,
                    "roomId": r.get::<_, String>(2)?, "from": r.get::<_, String>(3)?,
                    "to": r.get::<_, String>(4)?, "question": r.get::<_, String>(5)?,
                    "status": r.get::<_, String>(6)?, "hop": r.get::<_, i64>(7)?,
                    "then": r.get::<_, Option<String>>(8)?, "answer": r.get::<_, Option<String>>(9)?,
                    "createdAt": r.get::<_, String>(10)?, "answeredAt": r.get::<_, Option<String>>(11)?,
                    "readOnly": r.get::<_, i64>(12)? != 0}))
            },
        )
        .optional()?)
    }

    pub fn set_ticket_status(&self, id: &str, status: &str) -> Result<()> {
        self.conn
            .lock()
            .unwrap()
            // Only an open ticket moves (pending → running); an answer that already arrived wins.
            .execute("UPDATE tickets SET status = ?2 WHERE id = ?1 AND status IN ('pending','running')", params![id, status])?;
        Ok(())
    }

    /// Returns false if the ticket was already closed (first answer wins). A ticket that only
    /// timed out (`expired`) still accepts a late answer.
    pub fn answer_ticket(&self, id: &str, status: &str, answer: &str) -> Result<bool> {
        self.answer_ticket_with_result(id, status, answer, None)
    }

    /// Close a ticket and, in the same transaction, record its typed result (milestone 3):
    /// `{outcome, verification, release_stage?, summary?, evidence?, head_oid?}`. Either both land or
    /// neither does. A result belongs to its attempt (the ticket's creation time): a late answer to an
    /// older attempt never outranks a newer one (`latest_result`).
    pub fn answer_ticket_with_result(&self, id: &str, status: &str, answer: &str, result: Option<&Value>) -> Result<bool> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        let n = tx.execute(
            "UPDATE tickets SET status = ?2, answer = ?3, answered_at = ?4
             WHERE id = ?1 AND (status IN ('pending','running') OR (status = 'expired' AND ?2 = 'answered'))",
            params![id, status, answer, now()],
        )?;
        if n > 0 {
            if let Some(r) = result {
                tx.execute(
                    "INSERT INTO am_result(ticket_id, session_id, room_id, agent, attempt_at, outcome, verification, release_stage, summary, evidence, head_oid, observed_at)
                     SELECT id, session_id, room_id, recipient, created_at, ?2, ?3, ?4, ?5, ?6, ?7, ?8 FROM tickets WHERE id = ?1",
                    params![id, r["outcome"].as_str().unwrap_or("unknown"), r["verification"].as_str().unwrap_or("none"),
                            r["release_stage"].as_str(), r["summary"].as_str(), (!r["evidence"].is_null()).then(|| r["evidence"].to_string()),
                            r["head_oid"].as_str(), now()],
                )?;
            }
        }
        tx.commit()?;
        Ok(n > 0)
    }

    /// The result that describes how a thread stands now: from its newest attempt that has one
    /// (attempt order, then record order), never a late answer to an older attempt.
    pub fn latest_result(&self, session: &str) -> Result<Option<Value>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(
            "SELECT ticket_id, agent, attempt_at, outcome, verification, release_stage, summary, evidence, head_oid, observed_at, seq
             FROM am_result WHERE session_id = ?1 ORDER BY attempt_at DESC, seq DESC LIMIT 1",
            params![session],
            |r| {
                let ev: Option<String> = r.get(7)?;
                Ok(json!({"ticket": r.get::<_, String>(0)?, "agent": r.get::<_, Option<String>>(1)?, "attemptAt": r.get::<_, String>(2)?,
                          "outcome": r.get::<_, String>(3)?, "verification": r.get::<_, String>(4)?, "releaseStage": r.get::<_, Option<String>>(5)?,
                          "summary": r.get::<_, Option<String>>(6)?, "evidence": ev.and_then(|e| serde_json::from_str::<Value>(&e).ok()),
                          "headOid": r.get::<_, Option<String>>(8)?, "observedAt": r.get::<_, String>(9)?, "seq": r.get::<_, i64>(10)?}))
            },
        )
        .optional()?)
    }

    /// The thread's newest attempt (ticket): {id, to, status, createdAt}.
    pub fn latest_ticket_in(&self, session: &str) -> Result<Option<Value>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(
            "SELECT id, recipient, status, created_at FROM tickets WHERE session_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![session],
            |r| Ok(json!({"id": r.get::<_, String>(0)?, "to": r.get::<_, String>(1)?, "status": r.get::<_, String>(2)?, "createdAt": r.get::<_, String>(3)?})),
        )
        .optional()?)
    }

    pub fn inbox(&self, agent: &str) -> Result<Vec<Value>> {
        // Only this registration's questions: a bot re-added under a reused name starts empty.
        let since = self.agent_since(agent)?;
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, sender, question, room_id, created_at FROM tickets WHERE recipient = ?1 AND status IN ('pending','running') AND created_at >= ?2 ORDER BY created_at",
        )?;
        let rows = st.query_map(params![agent, since], |r| {
            Ok(json!({"ticket": r.get::<_, String>(0)?, "from": r.get::<_, String>(1)?,
                      "question": r.get::<_, String>(2)?, "room": r.get::<_, String>(3)?,
                      "createdAt": r.get::<_, String>(4)?}))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// What's new for `agent` since its read cursor: answers to its questions (late ones too) and
    /// questions addressed to it. Oldest first, at most 20. With `mark_read`, the cursor advances.
    /// The first read starts one day back so a new install doesn't replay all history.
    pub fn updates_for(&self, agent: &str, mark_read: bool) -> Result<Vec<Value>> {
        let key = format!("updates.{agent}.seen");
        let cursor = self.setting(&key)?.unwrap_or_else(|| (Utc::now() - chrono::Duration::days(1)).to_rfc3339());
        // Answers only to questions this registration asked (a late answer to a removed bot's
        // question isn't its successor's).
        let registered = self.agent_since(agent)?;
        let since = cursor.max(registered.clone());
        let mut out: Vec<Value> = {
            let c = self.conn.lock().unwrap();
            let mut st = c.prepare(
                "SELECT id, 'answer', recipient, status, question, answer, room_id, answered_at, session_id FROM tickets
                   WHERE sender = ?1 AND status IN ('answered','failed') AND answered_at > ?2 AND created_at >= ?3
                 UNION ALL
                 SELECT id, 'question', sender, status, question, NULL, room_id, created_at, session_id FROM tickets
                   WHERE recipient = ?1 AND status IN ('pending','running') AND created_at > ?2
                 UNION ALL
                 SELECT 'N-' || id, 'notice', 'agentmux', 'notice', text, NULL, room_id, created_at, session_id FROM notices
                   WHERE agent = ?1 AND created_at > ?2
                 ORDER BY 8 DESC LIMIT 20",
            )?;
            let rows = st.query_map(params![agent, since, registered], |r| {
                let mut u = json!({"ticket": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?,
                          "with": r.get::<_, String>(2)?, "status": r.get::<_, String>(3)?,
                          "question": r.get::<_, String>(4)?, "answer": r.get::<_, Option<String>>(5)?,
                          "room": r.get::<_, String>(6)?, "at": r.get::<_, String>(7)?});
                if let Some(s) = r.get::<_, Option<String>>(8)? {
                    u["session"] = json!(s);
                }
                Ok(u)
            })?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        out.reverse();
        for u in out.iter_mut() {
            let w = u["with"].as_str().unwrap_or("").to_string();
            u["withName"] = json!(self.agent_name(&w));
        }
        if mark_read {
            self.mark_updates_read(agent, &out)?;
        }
        Ok(out)
    }

    /// Advance `agent`'s updates cursor past `items` (from `updates_for(agent, false)`). Call it only
    /// once the items have actually been handed over, so a failed response doesn't lose them.
    pub fn mark_updates_read(&self, agent: &str, items: &[Value]) -> Result<()> {
        if let Some(last) = items.last().and_then(|u| u["at"].as_str()) {
            self.set_setting(&format!("updates.{agent}.seen"), last)?;
        }
        Ok(())
    }

    // ---------- run counters ----------
    // Kept separate so a release test can count exactly what started: local coding workers
    // (`worker_start`), summary/writer runs (`writer_run`), and Grok routine runs for work
    // (`bot_work`), answer delivery (`bot_notify`) and admin notices (`bot_notice`).

    /// Count one run. A failed write never stops the run it counts, but it is logged, never silent.
    pub fn bump(&self, name: &str) {
        if let Err(e) = self.conn.lock().unwrap().execute(
            "INSERT INTO am_counter(name, n) VALUES(?1, 1) ON CONFLICT(name) DO UPDATE SET n = n + 1",
            params![name],
        ) {
            tracing::warn!("run counter {name} not recorded: {e}");
        }
    }

    /// A run counter: 0 only when nothing was counted; a read error is an error, not a zero.
    pub fn counter(&self, name: &str) -> Result<i64> {
        Ok(self.conn.lock().unwrap().query_row("SELECT n FROM am_counter WHERE name = ?1", params![name], |r| r.get(0)).optional()?.unwrap_or(0))
    }

    /// Delete `key` only if it still holds `value` (compare-and-delete).
    pub fn setting_delete_if(&self, key: &str, value: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().execute("DELETE FROM settings WHERE key = ?1 AND value = ?2", params![key, value])? == 1)
    }

    /// Replace `key`'s value with `new` only if it is still `old` (compare-and-set).
    pub fn setting_replace_if(&self, key: &str, old: &str, new: &str) -> Result<bool> {
        let n = self.conn.lock().unwrap().execute("UPDATE settings SET value = ?3 WHERE key = ?1 AND value = ?2", params![key, old, new])?;
        Ok(n == 1)
    }

    /// Store `value` under `key` unless a value is already there; returns the stored value. Atomic,
    /// so concurrent first uses agree on one value.
    pub fn setting_or_insert(&self, key: &str, value: &str) -> Result<String> {
        let c = self.conn.lock().unwrap();
        c.execute("INSERT OR IGNORE INTO settings(key, value) VALUES(?1, ?2)", params![key, value])?;
        Ok(c.query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0))?)
    }

    // ---------- decisions: ingress dedupe, the decision log, pending choices ----------

    /// Claim a caller's request key. `New` = first time (the caller must later `ingress_done` or
    /// `ingress_release`); `Done(receipt)` = already handled (a ticket or pending-choice id);
    /// `InFlight` = another delivery of it is being handled right now.
    pub fn ingress_claim(&self, agent: &str, request_id: &str) -> Result<Ingress> {
        let key = format!("{agent}|{request_id}");
        let c = self.conn.lock().unwrap();
        if c.execute("INSERT OR IGNORE INTO am_ingress(key, agent, created_at) VALUES(?1, ?2, ?3)", params![key, agent, now()])? == 1 {
            return Ok(Ingress::New);
        }
        let receipt: Option<String> = c.query_row("SELECT receipt FROM am_ingress WHERE key = ?1", params![key], |r| r.get(0))?;
        Ok(match receipt {
            Some(r) => Ingress::Done(r),
            None => Ingress::InFlight,
        })
    }

    pub fn ingress_done(&self, agent: &str, request_id: &str, receipt: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("UPDATE am_ingress SET receipt = ?2 WHERE key = ?1", params![format!("{agent}|{request_id}"), receipt])?;
        Ok(())
    }

    /// Forget a claim whose handling failed, so a retry is handled afresh.
    pub fn ingress_release(&self, agent: &str, request_id: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("DELETE FROM am_ingress WHERE key = ?1 AND receipt IS NULL", params![format!("{agent}|{request_id}")])?;
        Ok(())
    }

    /// Record one routing decision (`outcome`: continue / start_new / ask / blocked).
    #[allow(clippy::too_many_arguments)]
    pub fn record_decision(
        &self,
        agent: &str,
        room: Option<&str>,
        session: Option<&str>,
        outcome: &str,
        reason: &str,
        evidence: &Value,
        elapsed_ms: i64,
        ticket: Option<&str>,
        pending: Option<&str>,
    ) -> Result<i64> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO am_decision(at, agent, room_id, session_id, outcome, reason, evidence, elapsed_ms, ticket_id, pending_id)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![now(), agent, room, session, outcome, reason, evidence.to_string(), elapsed_ms, ticket, pending],
        )?;
        Ok(c.last_insert_rowid())
    }

    /// Link an AgentMux thread to an agent's own conversation (a Codex session, a Claude Code chat):
    /// the next question for that agent on the thread is delivered by resuming it (`resume.rs`).
    pub fn link_native(&self, agent: &str, native_id: &str, cwd: &str, session: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO agent_threads(agent, thread_key, cwd, session_id, last_seen) VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(agent, thread_key) DO UPDATE SET cwd = excluded.cwd, session_id = excluded.session_id, last_seen = excluded.last_seen",
            params![agent, native_id, cwd, session, now()],
        )?;
        Ok(())
    }

    /// The agent whose chat is most recently bound to this AgentMux thread: the one a note to the
    /// thread wakes (thread notes, release 2).
    pub fn thread_owner(&self, session: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT agent FROM agent_threads WHERE session_id = ?1 ORDER BY last_seen DESC LIMIT 1", params![session], |r| r.get(0))
            .optional()?)
    }

    /// A thread note: the ticket that delivers it, and where it came from (for the answer back).
    #[allow(clippy::too_many_arguments)]
    pub fn note_create(&self, ticket: &str, by: &str, from_session: Option<&str>, from_room: Option<&str>, to_session: &str, to_room: &str, text: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO am_note(ticket_id, by_agent, from_session, from_room, to_session, to_room, text, created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![ticket, by, from_session, from_room, to_session, to_room, text, now()],
        )?;
        Ok(())
    }

    pub fn note_for_ticket(&self, ticket: &str) -> Result<Option<Value>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT by_agent, from_session, from_room, to_session, to_room, text, created_at, answered_at FROM am_note WHERE ticket_id = ?1",
                params![ticket],
                |r| {
                    Ok(json!({"ticket": ticket, "by": r.get::<_, String>(0)?, "fromSession": r.get::<_, Option<String>>(1)?, "fromRoom": r.get::<_, Option<String>>(2)?,
                              "toSession": r.get::<_, String>(3)?, "toRoom": r.get::<_, String>(4)?, "text": r.get::<_, String>(5)?,
                              "createdAt": r.get::<_, String>(6)?, "answeredAt": r.get::<_, Option<String>>(7)?}))
                },
            )
            .optional()?)
    }

    /// Marks the note answered once; false when it already was (a repeated finish).
    pub fn note_answered(&self, ticket: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().execute("UPDATE am_note SET answered_at = ?2 WHERE ticket_id = ?1 AND answered_at IS NULL", params![ticket, now()])? == 1)
    }

    /// The agent's own conversation linked to this AgentMux thread (most recent link).
    pub fn native_for(&self, agent: &str, session: &str) -> Result<Option<crate::resume::Link>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT thread_key, cwd, last_seen FROM agent_threads WHERE agent = ?1 AND session_id = ?2 ORDER BY last_seen DESC LIMIT 1",
                params![agent, session],
                |r| Ok(crate::resume::Link { agent: agent.to_string(), native_id: r.get(0)?, cwd: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                                             last_seen: r.get::<_, Option<String>>(2)?.unwrap_or_default() }),
            )
            .optional()?)
    }

    /// Record one run of an agent for a ticket: `mode` resumed / fresh / skipped-resume, why, and
    /// its token usage when the CLI reports it. Returns the run id.
    pub fn record_run(&self, ticket: &str, agent: &str, mode: &str, native_id: Option<&str>, reason: &str) -> Result<i64> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO am_run(ticket_id, agent, mode, native_id, reason, started_at) VALUES(?1,?2,?3,?4,?5,?6)",
            params![ticket, agent, mode, native_id, reason, now()],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn update_run(&self, run: i64, mode: &str, reason: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("UPDATE am_run SET mode = ?2, reason = ?3 WHERE id = ?1", params![run, mode, reason])?;
        Ok(())
    }

    pub fn end_run(&self, run: i64, ok: bool, usage: &Value) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE am_run SET ended_at = ?2, ok = ?3, usage = ?4 WHERE id = ?1",
            params![run, now(), ok as i64, (!usage.is_null()).then(|| usage.to_string())],
        )?;
        Ok(())
    }

    /// A ticket's runs, oldest first.
    pub fn runs(&self, ticket: &str) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT id, agent, mode, native_id, reason, started_at, ended_at, ok, usage FROM am_run WHERE ticket_id = ?1 ORDER BY id")?;
        let rows = st.query_map(params![ticket], |r| {
            let usage: Option<String> = r.get(8)?;
            Ok(json!({"id": r.get::<_, i64>(0)?, "agent": r.get::<_, String>(1)?, "mode": r.get::<_, String>(2)?,
                      "nativeId": r.get::<_, Option<String>>(3)?, "reason": r.get::<_, Option<String>>(4)?,
                      "startedAt": r.get::<_, String>(5)?, "endedAt": r.get::<_, Option<String>>(6)?,
                      "ok": r.get::<_, Option<i64>>(7)?.map(|x| x != 0), "usage": usage.and_then(|u| serde_json::from_str::<Value>(&u).ok())}))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---------- the outbox: effects (dispatch a ticket, notify an asker), at most once ----------

    /// Queue an effect once per `dedupe` key. Returns (id, newly queued). A second enqueue with the
    /// same key (a retried notify, a redelivered event) gets the existing row and does nothing.
    pub fn effect_enqueue(&self, kind: &str, ticket: &str, dedupe: &str) -> Result<(i64, bool)> {
        let c = self.conn.lock().unwrap();
        let n = c.execute(
            "INSERT OR IGNORE INTO am_effect(kind, ticket_id, dedupe, state, created_at, updated_at) VALUES(?1,?2,?3,'queued',?4,?4)",
            params![kind, ticket, dedupe, now()],
        )?;
        let id: i64 = c.query_row("SELECT id FROM am_effect WHERE dedupe = ?1", params![dedupe], |r| r.get(0))?;
        Ok((id, n == 1))
    }

    /// Claim a queued effect for `owner` with a lease (compare-and-set: one driver wins).
    pub fn effect_claim(&self, id: i64, owner: &str, lease_secs: i64) -> Result<bool> {
        let until = (Utc::now() + chrono::Duration::seconds(lease_secs)).to_rfc3339();
        Ok(self.conn.lock().unwrap().execute(
            "UPDATE am_effect SET state = 'claimed', owner = ?2, lease_until = ?3, attempts = attempts + 1, updated_at = ?4 WHERE id = ?1 AND state = 'queued'",
            params![id, owner, until, now()],
        )? == 1)
    }

    /// Finish an effect this owner holds: `done` or `failed` (with a note).
    pub fn effect_finish(&self, id: i64, owner: &str, state: &str, note: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE am_effect SET state = ?3, note = ?4, updated_at = ?5 WHERE id = ?1 AND owner = ?2 AND state = 'claimed'",
            params![id, owner, state, note, now()],
        )?;
        Ok(())
    }

    /// Effects needing attention: claimed with an expired lease (their driver died), or queued for
    /// more than `queued_secs` (never picked up). (id, kind, ticket, state, owner).
    pub fn effects_stale(&self, queued_secs: i64) -> Result<Vec<(i64, String, String, String, Option<String>)>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, kind, ticket_id, state, owner FROM am_effect
             WHERE (state = 'claimed' AND lease_until < ?1) OR (state = 'queued' AND created_at < ?2) ORDER BY id",
        )?;
        let rows = st.query_map(params![now(), (Utc::now() - chrono::Duration::seconds(queued_secs)).to_rfc3339()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Take over an effect whose lease expired (compare-and-set on the old owner): back to queued.
    pub fn effect_requeue(&self, id: i64, old_owner: Option<&str>) -> Result<bool> {
        Ok(self.conn.lock().unwrap().execute(
            "UPDATE am_effect SET state = 'queued', owner = NULL, lease_until = NULL, updated_at = ?3
             WHERE id = ?1 AND state = 'claimed' AND owner IS ?2 AND lease_until < ?3",
            params![id, old_owner, now()],
        )? == 1)
    }

    /// Close an effect whose outcome can't be known (its driver died mid-run): `failed`, never re-run.
    pub fn effect_abandon(&self, id: i64, old_owner: Option<&str>, note: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().execute(
            "UPDATE am_effect SET state = 'failed', note = ?3, updated_at = ?4 WHERE id = ?1 AND state = 'claimed' AND owner IS ?2 AND lease_until < ?4",
            params![id, old_owner, note, now()],
        )? == 1)
    }

    pub fn effects_for(&self, ticket: &str) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT id, kind, dedupe, state, attempts, note FROM am_effect WHERE ticket_id = ?1 ORDER BY id")?;
        let rows = st.query_map(params![ticket], |r| {
            Ok(json!({"id": r.get::<_, i64>(0)?, "kind": r.get::<_, String>(1)?, "dedupe": r.get::<_, String>(2)?,
                      "state": r.get::<_, String>(3)?, "attempts": r.get::<_, i64>(4)?, "note": r.get::<_, Option<String>>(5)?}))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Claims left behind by a process that died mid-request: a `request_id` claimed but never
    /// finished, a pending choice claimed but never resolved. Released after `older_secs`, so a retry
    /// is handled instead of being told "already being handled" forever. Returns how many.
    pub fn release_stale_claims(&self, older_secs: i64) -> Result<usize> {
        let cutoff = (Utc::now() - chrono::Duration::seconds(older_secs)).to_rfc3339();
        let c = self.conn.lock().unwrap();
        let a = c.execute("DELETE FROM am_ingress WHERE receipt IS NULL AND created_at < ?1", params![cutoff])?;
        let b = c.execute(
            "UPDATE am_pending SET consumed_by = NULL, consumed_at = NULL WHERE consumed_by LIKE 'claim:%' AND consumed_at < ?1",
            params![cutoff],
        )?;
        Ok(a + b)
    }

    /// Test/maintenance hook: make a claimed effect's lease expire now (simulates its driver dying).
    pub fn effect_expire_lease(&self, id: i64) -> Result<()> {
        self.conn.lock().unwrap().execute("UPDATE am_effect SET lease_until = ?2 WHERE id = ?1", params![id, (Utc::now() - chrono::Duration::seconds(1)).to_rfc3339()])?;
        Ok(())
    }

    /// Link an Ask decision to the pending choice it created.
    pub fn decision_set_pending(&self, decision: i64, pending: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("UPDATE am_decision SET pending_id = ?2 WHERE id = ?1", params![decision, pending])?;
        Ok(())
    }

    /// The most recent decisions, newest first.
    pub fn decisions(&self, limit: i64) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, at, agent, room_id, session_id, outcome, reason, evidence, elapsed_ms, ticket_id, pending_id FROM am_decision ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = st.query_map(params![limit], |r| {
            let ev: Option<String> = r.get(7)?;
            Ok(json!({"id": r.get::<_, i64>(0)?, "at": r.get::<_, String>(1)?, "agent": r.get::<_, String>(2)?,
                      "room": r.get::<_, Option<String>>(3)?, "session": r.get::<_, Option<String>>(4)?,
                      "outcome": r.get::<_, String>(5)?, "reason": r.get::<_, String>(6)?,
                      "evidence": ev.and_then(|e| serde_json::from_str::<Value>(&e).ok()).unwrap_or(Value::Null),
                      "elapsedMs": r.get::<_, Option<i64>>(8)?, "ticket": r.get::<_, Option<String>>(9)?, "pending": r.get::<_, Option<String>>(10)?}))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// A durable "which thread?" choice for `agent`, valid for 24 hours. Returns its id.
    pub fn pending_create(&self, agent: &str, room: &str, request: &Value, options: &Value, route_log_id: Option<i64>) -> Result<String> {
        let id = new_id("pc");
        let expires = (Utc::now() + chrono::Duration::hours(24)).to_rfc3339();
        self.conn.lock().unwrap().execute(
            "INSERT INTO am_pending(id, agent, room_id, request, options, route_log_id, created_at, expires_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![id, agent, room, request.to_string(), options.to_string(), route_log_id, now(), expires],
        )?;
        Ok(id)
    }

    /// A pending choice: {id, agent, room, request, options, routeLogId, expiresAt, consumedBy}.
    pub fn pending(&self, id: &str) -> Result<Option<Value>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(
            "SELECT id, agent, room_id, request, options, route_log_id, expires_at, consumed_by FROM am_pending WHERE id = ?1",
            params![id],
            |r| {
                let req: String = r.get(3)?;
                let opts: String = r.get(4)?;
                Ok(json!({"id": r.get::<_, String>(0)?, "agent": r.get::<_, String>(1)?, "room": r.get::<_, String>(2)?,
                          "request": serde_json::from_str::<Value>(&req).unwrap_or(Value::Null),
                          "options": serde_json::from_str::<Value>(&opts).unwrap_or(Value::Null),
                          "routeLogId": r.get::<_, Option<i64>>(5)?, "expiresAt": r.get::<_, String>(6)?,
                          "consumedBy": r.get::<_, Option<String>>(7)?}))
            },
        )
        .optional()?)
    }

    /// Take a pending choice for resolution (compare-and-set: one resolver wins). Only `agent`'s
    /// own, unexpired, unconsumed choice can be claimed; it is marked with a claim token that
    /// `pending_finish` replaces with the ticket id, or `pending_release` clears on failure.
    pub fn pending_claim(&self, id: &str, agent: &str) -> Result<PendingClaim> {
        let token = format!("claim:{}", uuid::Uuid::new_v4().simple());
        let c = self.conn.lock().unwrap();
        let n = c.execute(
            "UPDATE am_pending SET consumed_by = ?3, consumed_at = ?4 WHERE id = ?1 AND agent = ?2 AND consumed_by IS NULL AND expires_at > ?4",
            params![id, agent, token, now()],
        )?;
        if n == 1 {
            return Ok(PendingClaim::Claimed(token));
        }
        let row: Option<(String, String, Option<String>)> = c
            .query_row("SELECT agent, expires_at, consumed_by FROM am_pending WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        Ok(match row {
            Some((a, _, _)) if a != agent => PendingClaim::NotFound,
            None => PendingClaim::NotFound,
            Some((_, _, Some(by))) if by.starts_with("claim:") => PendingClaim::InFlight,
            Some((_, _, Some(ticket))) => PendingClaim::Done(ticket),
            Some((_, _, None)) => PendingClaim::Expired,
        })
    }

    pub fn pending_finish(&self, id: &str, token: &str, ticket: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("UPDATE am_pending SET consumed_by = ?3 WHERE id = ?1 AND consumed_by = ?2", params![id, token, ticket])?;
        Ok(())
    }

    pub fn pending_release(&self, id: &str, token: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("UPDATE am_pending SET consumed_by = NULL, consumed_at = NULL WHERE id = ?1 AND consumed_by = ?2", params![id, token])?;
        Ok(())
    }

    // ---------- settings (non-secret) ----------

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let old = self.audited(key).then(|| self.setting(key).ok().flatten()).flatten();
        self.conn.lock().unwrap().execute(
            "INSERT INTO settings(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        if self.audited(key) && old.as_deref() != Some(value) {
            self.audit("set", key, old.as_deref(), Some(value));
        }
        Ok(())
    }

    pub fn del_setting(&self, key: &str) -> Result<()> {
        let old = self.audited(key).then(|| self.setting(key).ok().flatten()).flatten();
        self.conn.lock().unwrap().execute("DELETE FROM settings WHERE key = ?1", params![key])?;
        if old.is_some() {
            self.audit("delete", key, old.as_deref(), None);
        }
        Ok(())
    }

    /// Tunnel settings decide the public URL agents are configured with, so every change to them
    /// is recorded (none of them hold secrets; tokens live in the keychain).
    fn audited(&self, key: &str) -> bool {
        key.starts_with("tunnel.")
    }

    /// The change log, next to the vault: `<home>/logs/settings.log`.
    pub fn settings_log(&self) -> PathBuf {
        self.threads_dir.parent().unwrap_or(&self.threads_dir).join("logs").join("settings.log")
    }

    fn audit(&self, action: &str, key: &str, old: Option<&str>, new: Option<&str>) {
        use std::io::Write;
        let path = self.settings_log();
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        let exe = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string())).unwrap_or_default();
        let line = format!(
            "{} {action} {key} {:?} -> {:?} by {exe} (pid {})\n",
            now(),
            old.unwrap_or("-"),
            new.unwrap_or("-"),
            std::process::id()
        );
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = f.write_all(line.as_bytes());
        }
        if action == "delete" {
            tracing::info!("tunnel setting deleted: {key} (was {:?})", old.unwrap_or("-"));
        }
    }

    // ---------- context ----------

    pub fn set_context(&self, room: &str, kind: &str, content: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO context(room_id, kind, content, captured_at) VALUES(?1,?2,?3,?4)
             ON CONFLICT(room_id, kind) DO UPDATE SET content = excluded.content, captured_at = excluded.captured_at",
            params![room, kind, content, now()],
        )?;
        Ok(())
    }

    pub fn context(&self, room: &str, kind: &str) -> Result<String> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT content FROM context WHERE room_id = ?1 AND kind = ?2", params![room, kind], |r| r.get(0))
            .optional()?
            .unwrap_or_default())
    }

    // ---------- markdown export ----------

    /// Write `threads/<room>.md` atomically with 0600 permissions.
/// Consistent copy of the whole vault (safe while the app is running), for example before an
    /// update. Written as `<dir>/vault-<label>-<timestamp>.db` (0600); only the newest `keep` are kept.
    /// Direct access for the memory, routing and media modules, which own their tables.
    pub(crate) fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap()
    }

    pub fn threads_dir(&self) -> &Path {
        &self.threads_dir
    }

    pub fn backup(&self, dir: &Path, label: &str, keep: usize) -> Result<PathBuf> {
        secure_dir(dir)?;
        let safe: String = label.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' }).collect();
        let path = dir.join(format!("vault-{safe}-{}.db", Utc::now().format("%Y%m%d-%H%M%S")));
        let target = path.to_string_lossy().replace('\'', "''");
        self.conn.lock().unwrap().execute_batch(&format!("VACUUM INTO '{target}'")).context("vault backup")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        let mut old: Vec<PathBuf> = std::fs::read_dir(dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("vault-") && n.ends_with(".db")))
            .collect();
        old.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
        let excess = old.len().saturating_sub(keep);
        for p in old.into_iter().take(excess) {
            let _ = std::fs::remove_file(p);
        }
        Ok(path)
    }

/// Everything worth syncing, as plain JSON rows. Secrets never live in the vault, so none are here;
    /// settings are limited to an allow-list, and git diffs / terminal output only go out when asked for.
    pub fn dump_for_sync(&self, include_context: bool) -> Result<Value> {
        let c = self.conn.lock().unwrap();
        let table = |sql: &str| -> Result<Vec<Value>> {
            let mut st = c.prepare(sql)?;
            let names: Vec<String> = st.column_names().into_iter().map(|s| s.to_string()).collect();
            let rows = st.query_map([], |r| {
                let mut o = serde_json::Map::new();
                for (i, n) in names.iter().enumerate() {
                    let v = match r.get_ref(i)? {
                        rusqlite::types::ValueRef::Null => Value::Null,
                        rusqlite::types::ValueRef::Integer(x) => json!(x),
                        rusqlite::types::ValueRef::Real(x) => json!(x),
                        rusqlite::types::ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                        rusqlite::types::ValueRef::Blob(_) => Value::Null,
                    };
                    o.insert(n.clone(), v);
                }
                Ok(Value::Object(o))
            })?;
            Ok(rows.collect::<std::result::Result<_, _>>()?)
        };
        let allowed = SYNC_SETTINGS.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(",");
        let kinds = if include_context { "'notes','diff','terminal'" } else { "'notes'" };
        Ok(json!({
            "providers": table("SELECT id, name, wake_kind, description, family, registered FROM providers ORDER BY rowid")?,
            "rooms": table("SELECT id, title, kind, workspace_path, branch, allow_edits, updated_at FROM rooms ORDER BY id")?,
            "room_members": table("SELECT room_id, provider_id FROM room_members ORDER BY room_id, provider_id")?,
            "sessions": table("SELECT id, room_id, title, status, started_at FROM sessions ORDER BY started_at")?,
            "messages": table("SELECT id, session_id, room_id, sender, recipient, kind, text, code, ticket_id, created_at FROM messages ORDER BY created_at, id")?,
            "tickets": table("SELECT id, session_id, room_id, sender, recipient, question, status, hop, then_to, answer, created_at, answered_at, read_only FROM tickets ORDER BY created_at, id")?,
            "context": table(&format!("SELECT room_id, kind, content, captured_at FROM context WHERE kind IN ({kinds}) ORDER BY room_id, kind"))?,
            "settings": table(&format!("SELECT key, value FROM settings WHERE key IN ({allowed}) OR key LIKE 'bot.%.can_ask' OR key LIKE 'bot.%.since' ORDER BY key"))?,
        }))
    }

    /// Merge a dump into this vault without deleting or overwriting anything local: rows are added
    /// by id, settings only fill gaps, and questions still open on the other machine are closed here.
    pub fn restore_from_sync(&self, d: &Value) -> Result<Value> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        let arr = |k: &str| d[k].as_array().cloned().unwrap_or_default();
        let s = |v: &Value, k: &str| v[k].as_str().map(String::from);
        let (mut rooms, mut sessions, mut messages, mut bots) = (0, 0, 0, 0);

        // ── One decision per incoming bot, before anything changes ──
        // Same: the registration this vault has. New: one this vault doesn't know (and hasn't revoked).
        // Legacy: from a dump without registration starts (v1.0.6), with no local bot of that id.
        // Foreign: another registration of the id (another Mac's, a revoked one, or of unknown origin
        // while a local bot exists): the local bot is left exactly as it is, and the incoming history
        // is kept under a separate id (`<id>~<registration>`), so it never counts as the local bot's.
        let incoming: HashMap<String, String> = arr("settings")
            .iter()
            .filter_map(|x| {
                let k = s(x, "key")?;
                let id = k.strip_prefix("bot.")?.strip_suffix(".since")?.to_string();
                Some((id, s(x, "value")?))
            })
            .collect();
        // Bots actually registered in the dump (a provider row), as opposed to ids only mentioned in history.
        let in_dump: std::collections::HashSet<String> = arr("providers").iter().filter_map(|p| s(p, "id")).collect();
        let mut ids: std::collections::BTreeSet<String> = in_dump.iter().cloned().collect();
        for t in arr("tickets").iter().chain(arr("messages").iter()) {
            for k in ["sender", "recipient", "then_to"] {
                if let Some(v) = s(t, k) {
                    ids.insert(v);
                }
            }
        }
        #[derive(Clone, PartialEq)]
        enum Reg {
            Same,
            New(String),
            Legacy,
            Foreign(String),
        }
        let mut class: HashMap<String, Reg> = HashMap::new();
        // A history id (`<id>~<registration>`) is already detached from any live bot: kept as is.
        for id in ids.into_iter().filter(|i| i.starts_with("grok:") && !i.contains('~')) {
            let local: Option<String> = tx.query_row("SELECT value FROM settings WHERE key = ?1", params![format!("bot.{id}.since")], |r| r.get(0)).optional()?;
            let exists = tx.query_row("SELECT 1 FROM providers WHERE id = ?1", params![id], |_| Ok(())).optional()?.is_some();
            let inc = incoming.get(&id).cloned();
            let revoked = match &inc {
                Some(i) => tx.query_row("SELECT 1 FROM am_revoked WHERE agent = ?1 AND since = ?2", params![id, i], |_| Ok(())).optional()?.is_some(),
                None => false,
            };
            // The whole registration start (fractions included), so two registrations never share one.
            let tag = |i: &str| i.chars().filter(|c| c.is_ascii_digit()).collect::<String>();
            let r = match (&inc, &local) {
                // Mentioned only in history (a removed bot's tickets): never attributed to a live bot,
                // whatever is registered here now or later.
                _ if !in_dump.contains(&id) => Reg::Foreign(inc.as_deref().map(tag).unwrap_or_else(|| "history".into())),
                (Some(i), _) if revoked => Reg::Foreign(tag(i)),
                (Some(i), Some(l)) if i == l => Reg::Same,
                (Some(i), None) if !exists => Reg::New(i.clone()),
                (Some(i), _) => Reg::Foreign(tag(i)),
                (None, None) if !exists => Reg::Legacy,
                (None, _) => Reg::Foreign("legacy".into()),
            };
            class.insert(id, r);
        }
        let reg = |id: &str| class.get(id).cloned().unwrap_or(Reg::Same);
        // The id a row is stored under: a foreign registration's rows get their own id.
        let as_local = |id: Option<String>| -> Option<String> {
            id.map(|i| match class.get(&i) {
                Some(Reg::Foreign(t)) => format!("{i}~{t}"),
                _ => i,
            })
        };

        for p in arr("providers") {
            let id = s(&p, "id").unwrap_or_default();
            if id.is_empty() || !(config::is_known_agent(&id) || config::is_grok_family(&id)) || matches!(reg(&id), Reg::Foreign(_)) {
                continue;
            }
            let have: Option<i64> = tx.query_row("SELECT registered FROM providers WHERE id = ?1", params![id], |r| r.get(0)).optional()?;
            let registered = p["registered"].as_i64().unwrap_or(0);
            match have {
                None => {
                    // A webhook can't come along (its key lives in the Keychain), so restored bots start inbox-only.
                    tx.execute(
                        "INSERT INTO providers(id, name, wake_kind, calls, description, family, registered) VALUES(?1,?2,'inbox',0,?3,?4,?5)",
                        params![id, s(&p, "name").unwrap_or_else(|| id.clone()), s(&p, "description"), s(&p, "family"), registered],
                    )?;
                    bots += 1;
                }
                Some(0) if registered == 1 => {
                    tx.execute(
                        "UPDATE providers SET name = ?2, description = ?3, registered = 1 WHERE id = ?1",
                        params![id, s(&p, "name").unwrap_or_else(|| id.clone()), s(&p, "description")],
                    )?;
                }
                _ => {}
            }
            // The registration start of a bot this restore creates: its own, or (legacy) now, so no
            // imported history counts as its own.
            match reg(&id) {
                Reg::New(i) => {
                    tx.execute("INSERT OR IGNORE INTO settings(key, value) VALUES(?1,?2)", params![format!("bot.{id}.since"), i])?;
                }
                Reg::Legacy => {
                    tx.execute("INSERT OR IGNORE INTO settings(key, value) VALUES(?1,?2)", params![format!("bot.{id}.since"), now()])?;
                }
                _ => {}
            }
        }
        for r in arr("rooms") {
            let n = tx.execute(
                "INSERT OR IGNORE INTO rooms(id, title, kind, workspace_path, branch, allow_edits, updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![s(&r, "id"), s(&r, "title"), s(&r, "kind"), s(&r, "workspace_path"), s(&r, "branch"), r["allow_edits"].as_i64().unwrap_or(0), s(&r, "updated_at")],
            )?;
            rooms += n;
        }
        // Room memberships belong to one registration: only for the same or a new one.
        for m in arr("room_members") {
            let id = s(&m, "provider_id").unwrap_or_default();
            if !matches!(reg(&id), Reg::Same | Reg::New(_)) {
                continue;
            }
            tx.execute("INSERT OR IGNORE INTO room_members(room_id, provider_id) VALUES(?1,?2)", params![s(&m, "room_id"), id])?;
        }
        for x in arr("sessions") {
            sessions += tx.execute(
                "INSERT OR IGNORE INTO sessions(id, room_id, title, status, started_at) VALUES(?1,?2,?3,?4,?5)",
                params![s(&x, "id"), s(&x, "room_id"), s(&x, "title"), s(&x, "status"), s(&x, "started_at")],
            )?;
        }
        for x in arr("messages") {
            messages += tx.execute(
                "INSERT OR IGNORE INTO messages(id, session_id, room_id, sender, recipient, kind, text, code, ticket_id, created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![s(&x, "id"), s(&x, "session_id"), s(&x, "room_id"), as_local(s(&x, "sender")), as_local(s(&x, "recipient")), s(&x, "kind"), s(&x, "text"), s(&x, "code"), s(&x, "ticket_id"), s(&x, "created_at")],
            )?;
        }
        for x in arr("tickets") {
            let st = s(&x, "status").unwrap_or_default();
            let st = if st == "pending" || st == "running" { "expired".to_string() } else { st };
            // Read-only survives the trip. A dump from before the flag existed (or one that lost it)
            // gets it back for anything a cloud bot asked.
            let sender = s(&x, "sender").unwrap_or_default();
            let ro = x["read_only"].as_i64().unwrap_or(0) != 0 || is_bot_id(&sender);
            tx.execute(
                "INSERT OR IGNORE INTO tickets(id, session_id, room_id, sender, recipient, question, status, hop, then_to, answer, created_at, answered_at, read_only) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
                params![s(&x, "id"), s(&x, "session_id"), s(&x, "room_id"), as_local(Some(sender)), as_local(s(&x, "recipient")), s(&x, "question"), st, x["hop"].as_i64().unwrap_or(0), as_local(s(&x, "then_to")), s(&x, "answer"), s(&x, "created_at"), s(&x, "answered_at"), ro as i64],
            )?;
        }
        for x in arr("context") {
            tx.execute(
                "INSERT OR IGNORE INTO context(room_id, kind, content, captured_at) VALUES(?1,?2,?3,?4)",
                params![s(&x, "room_id"), s(&x, "kind"), s(&x, "content"), s(&x, "captured_at")],
            )?;
        }
        let mut legacy_can_ask: std::collections::HashSet<String> = Default::default();
        for x in arr("settings") {
            if let (Some(k), Some(v)) = (s(&x, "key"), s(&x, "value")) {
                let can_ask_of = k.strip_prefix("bot.").and_then(|r| r.strip_suffix(".can_ask")).map(String::from);
                if SYNC_SETTINGS.contains(&k.as_str()) {
                    tx.execute("INSERT OR IGNORE INTO settings(key, value) VALUES(?1,?2)", params![k, v])?;
                } else if let Some(id) = can_ask_of {
                    // A registration's own switch: kept for the same, a new or a legacy registration
                    // (an explicit "answer only" from an old dump stays so); never from a foreign one.
                    if matches!(reg(&id), Reg::Same | Reg::New(_) | Reg::Legacy) {
                        tx.execute("INSERT OR IGNORE INTO settings(key, value) VALUES(?1,?2)", params![k, v])?;
                        legacy_can_ask.insert(id);
                    }
                }
                // Registration starts are never merged: they're decided above, per bot.
            }
        }
        // A legacy bot whose dump says nothing about asking starts answer-only, until you allow it.
        for (id, r) in &class {
            if *r == Reg::Legacy && !legacy_can_ask.contains(id) {
                tx.execute("INSERT OR IGNORE INTO settings(key, value) VALUES(?1,'0')", params![format!("bot.{id}.can_ask")])?;
            }
        }
        tx.commit()?;
        Ok(json!({"rooms": rooms, "sessions": sessions, "messages": messages, "bots": bots}))
    }

    pub fn export_markdown(&self, room: &str) -> Result<PathBuf> {
        let Some(r) = self.room(room)? else { anyhow::bail!("unknown room {room}") };
        let mut md = format!(
            "# {}\n\n- workspace: `{}`\n- branch: `{}`\n- members: {}\n\n",
            r["title"].as_str().unwrap_or(""),
            r["workspacePath"].as_str().unwrap_or(""),
            r["branch"].as_str().unwrap_or(""),
            r["participants"].as_array().map(|a| a.iter().filter_map(|v| v.as_str()).map(|s| format!("@{s}")).collect::<Vec<_>>().join(", ")).unwrap_or_default()
        );
        for key in ["notes", "terminal", "diff"] {
            let body = self.context(room, key)?;
            if !body.is_empty() {
                md.push_str(&format!("## Shared {key}\n\n```\n{body}\n```\n\n"));
            }
        }
        for s in r["sessions"].as_array().cloned().unwrap_or_default().iter().rev() {
            md.push_str(&format!("## {} [{}]\n\n", s["title"].as_str().unwrap_or(""), s["status"].as_str().unwrap_or("")));
            for m in self.messages(s["id"].as_str().unwrap_or(""))? {
                md.push_str(&format!(
                    "- **{}** → {}: {}\n",
                    m["sender"].as_str().unwrap_or(""),
                    m["recipient"].as_str().unwrap_or("all"),
                    m["text"].as_str().unwrap_or("").replace('\n', "\n  ")
                ));
            }
            md.push('\n');
        }
        let safe = Path::new(room).file_name().map(|f| f.to_os_string()).unwrap_or_default();
        let path = self.threads_dir.join(safe).with_extension("md");
        atomic_write(&path, &md)?;
        Ok(path)
    }
}

fn family_of(id: &str) -> String {
    crate::providers::get(id).map(|p| p.info().id).unwrap_or_else(|| id.to_string())
}

/// Add columns introduced after the first release; safe to run on every open.
fn migrate(conn: &Connection) -> Result<()> {
    let have: Vec<String> = conn
        .prepare("PRAGMA table_info(providers)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<_, _>>()?;
    for (col, ddl) in [
        ("description", "ALTER TABLE providers ADD COLUMN description TEXT"),
        ("family", "ALTER TABLE providers ADD COLUMN family TEXT"),
        ("registered", "ALTER TABLE providers ADD COLUMN registered INTEGER DEFAULT 0"),
    ] {
        if !have.iter().any(|c| c == col) {
            conn.execute(ddl, [])?;
        }
    }
    let scols: Vec<String> = conn
        .prepare("PRAGMA table_info(sessions)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<_, _>>()?;
    if !scols.iter().any(|c| c == "topic") {
        // What the session is about, normalized (see `topic_key`), so a later question on the same
        // topic lands in it.
        conn.execute("ALTER TABLE sessions ADD COLUMN topic TEXT", [])?;
    }
    let tcols: Vec<String> = conn
        .prepare("PRAGMA table_info(tickets)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<_, _>>()?;
    if !tcols.iter().any(|c| c == "read_only") {
        // Set when a ticket descends from a cloud bot's question: the agent it wakes never gets edit
        // rights and no room diff/notes are sent on to another bot. Inherited along handoffs.
        conn.execute("ALTER TABLE tickets ADD COLUMN read_only INTEGER DEFAULT 0", [])?;
    }
    let ncols: Vec<String> = conn
        .prepare("PRAGMA table_info(notices)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<_, _>>()?;
    if !ncols.iter().any(|c| c == "session_id") {
        // The thread a notice is about, so a bot can follow it back exactly (thread handles).
        conn.execute("ALTER TABLE notices ADD COLUMN session_id TEXT", [])?;
    }
    backfill_bot_since(conn)?;
    mark_legacy_tokens(conn)?;
    // Tickets from before the flag: anything a cloud bot asked is read-only (so a late answer to one
    // can't start a writable handoff). Idempotent, and it only ever tightens.
    conn.execute("UPDATE tickets SET read_only = 1 WHERE read_only IS NOT 1 AND (sender = 'grok' OR sender LIKE 'grok:%')", [])?;
    // Every existing room's folder is already filed under it (rooms predating room_folders).
    conn.execute("INSERT OR IGNORE INTO room_folders(path, room_id) SELECT workspace_path, id FROM rooms WHERE workspace_path != ''", [])?;
    conn.execute("UPDATE providers SET family = CASE WHEN id = 'grok' OR id LIKE 'grok:%' THEN 'grok' ELSE id END WHERE family IS NULL", [])?;
    Ok(())
}

/// Once, when registration starts first arrive (upgrade): each existing bot gets its first ticket's
/// time (or now). That history is its own as far as anyone can tell (the documented legacy limit).
/// Never again afterwards: a bot that later lacks a start (unknown origin) fails closed
/// (`agent_since` → "~") across reopens, instead of inheriting a predecessor's tickets.
fn backfill_bot_since(conn: &Connection) -> Result<()> {
    // Check, work and marker in one transaction: an interrupted upgrade leaves nothing marked done,
    // so the next open simply does it again.
    let tx = conn.unchecked_transaction()?;
    let done: Option<String> = tx.query_row("SELECT value FROM settings WHERE key = 'registration.backfill_v1'", [], |r| r.get(0)).optional()?;
    if done.is_some() {
        return Ok(());
    }
    tx.execute(
        "INSERT OR IGNORE INTO settings(key, value)
         SELECT 'bot.' || p.id || '.since',
                COALESCE((SELECT MIN(t.created_at) FROM tickets t WHERE t.sender = p.id OR t.recipient = p.id), ?1)
         FROM providers p WHERE p.id LIKE 'grok:%'",
        params![now()],
    )?;
    tx.execute("INSERT OR IGNORE INTO settings(key, value) VALUES('registration.backfill_v1', ?1)", params![now()])?;
    tx.commit()?;
    Ok(())
}

/// Once, when token bindings first arrive: the bots that exist now (and may hold a token from
/// before bindings) may adopt that token on first use (`bot.<id>.legacy_token`). Bots added later,
/// or removed and re-added, never adopt an unbound token: they're issued one or bound explicitly.
fn mark_legacy_tokens(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let done: Option<String> = tx.query_row("SELECT value FROM settings WHERE key = 'tokens.binding_v1'", [], |r| r.get(0)).optional()?;
    if done.is_none() {
        tx.execute(
            "INSERT OR IGNORE INTO settings(key, value)
             SELECT 'bot.' || id || '.legacy_token', '1' FROM providers
             WHERE id LIKE 'grok:%' AND NOT EXISTS (SELECT 1 FROM settings s WHERE s.key = 'bot.' || providers.id || '.token_bind')",
            [],
        )?;
        tx.execute("INSERT OR IGNORE INTO settings(key, value) VALUES('tokens.binding_v1', ?1)", params![now()])?;
    }
    tx.commit()?;
    Ok(())
}

/// A cloud bot's id (`grok`, `grok:<slug>`), matching `providers::remote_access` for SQL backfills.
fn is_bot_id(id: &str) -> bool {
    id == "grok" || id.starts_with("grok:")
}

fn default_wake_kind(id: &str) -> &'static str {
    // A webhook provider (Grok) has no headless CLI; until its webhook is set up it uses the inbox.
    match crate::providers::get(id).map(|p| p.caps().wake) {
        Some("cli") => "cli",
        _ => "inbox",
    }
}

fn slugify(path: &str) -> String {
    let base: String = Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_else(|| "room".into())
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let mut h: u64 = 1469598103934665603;
    for b in path.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    format!("{}-{:06x}", base.trim_matches('-'), h & 0xffffff)
}

/// A user-facing name: trimmed, single-spaced, at most 60 characters. None if empty.
fn clean_title(s: &str) -> Option<String> {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let t: String = t.chars().take(60).collect();
    (!t.is_empty()).then_some(t)
}

const TOPIC_STOPWORDS: &[&str] = &["the", "a", "an", "of", "for", "on", "about", "and", "to", "in", "our", "my", "re"];

/// A topic reduced to its words: lowercase, punctuation and filler words dropped, so "The
/// release plan!" and "release plan" are the same topic. Session-number prefixes are ignored.
pub fn topic_key(s: &str) -> String {
    let lower = s.to_lowercase();
    let lower = lower.strip_prefix("session #").map(|r| r.trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ' || c == '·')).unwrap_or(&lower);
    lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !TOPIC_STOPWORDS.contains(w))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Same topic? Equal word sets, or one name's words all inside the other's ("release" matches
/// "release plan"), but never on a single shared word between two longer names ("release plan"
/// vs "release notes" are different topics).
pub fn topics_match(a: &str, b: &str) -> bool {
    let wa: std::collections::BTreeSet<&str> = a.split(' ').filter(|w| !w.is_empty()).collect();
    let wb: std::collections::BTreeSet<&str> = b.split(' ').filter(|w| !w.is_empty()).collect();
    if wa.is_empty() || wb.is_empty() {
        return false;
    }
    wa == wb || wa.is_subset(&wb) || wb.is_subset(&wa)
}

/// A room id stem from a name: lowercase letters, digits and dashes.
fn slugify_name(name: &str) -> String {
    let s: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    if s.is_empty() { "room".into() } else { s.chars().take(40).collect() }
}
