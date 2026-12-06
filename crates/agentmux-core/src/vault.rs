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
  connected_at TEXT, last_seen TEXT, calls INTEGER DEFAULT 0,
  connection_method TEXT, profile_dir TEXT, oauth_provider TEXT, auth_status TEXT);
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
CREATE TABLE IF NOT EXISTS am_approval(
  session_id TEXT PRIMARY KEY, state TEXT NOT NULL, plan_hash TEXT, approved_ticket TEXT,
  worktree_path TEXT, approved_by TEXT, approved_at TEXT, updated_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS am_job(
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL, room_id TEXT NOT NULL, from_agent TEXT NOT NULL,
  mode TEXT NOT NULL DEFAULT 'plan', status TEXT NOT NULL DEFAULT 'running', title TEXT,
  created_at TEXT NOT NULL, finished_at TEXT);
CREATE TABLE IF NOT EXISTS am_job_tasks(
  job_id TEXT NOT NULL, ticket_id TEXT NOT NULL PRIMARY KEY, agent TEXT NOT NULL,
  title TEXT NOT NULL, idx INTEGER NOT NULL, status TEXT NOT NULL DEFAULT 'pending',
  reply TEXT, worktree_path TEXT);
CREATE INDEX IF NOT EXISTS idx_job_tasks_job ON am_job_tasks(job_id, idx);
CREATE TABLE IF NOT EXISTS am_thread_fact(
  id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, room_id TEXT NOT NULL,
  kind TEXT NOT NULL, content TEXT NOT NULL, git_head TEXT, created_at TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_thread_fact_session ON am_thread_fact(session_id, id DESC);
CREATE TABLE IF NOT EXISTS am_participant_cursor(
  session_id TEXT NOT NULL, agent TEXT NOT NULL,
  last_msg_rowid INTEGER NOT NULL DEFAULT 0, last_fact_id INTEGER NOT NULL DEFAULT 0,
  updated_at TEXT NOT NULL, PRIMARY KEY(session_id, agent));
CREATE TABLE IF NOT EXISTS am_tool_call(
  id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL, agent TEXT NOT NULL,
  tool TEXT NOT NULL, room_id TEXT, session_id TEXT, ok INTEGER NOT NULL,
  elapsed_ms INTEGER NOT NULL, summary TEXT);
CREATE INDEX IF NOT EXISTS idx_tool_call_at ON am_tool_call(id DESC);
CREATE TABLE IF NOT EXISTS am_agent_memory(
  id INTEGER PRIMARY KEY AUTOINCREMENT, agent TEXT NOT NULL, scope TEXT NOT NULL,
  room_id TEXT NOT NULL DEFAULT '', session_id TEXT NOT NULL DEFAULT '',
  kind TEXT NOT NULL, key TEXT NOT NULL, content TEXT NOT NULL, updated_at TEXT NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS ux_agent_memory ON am_agent_memory(agent, scope, room_id, session_id, key);
CREATE TABLE IF NOT EXISTS am_usage_cache(
  agent TEXT PRIMARY KEY, payload TEXT NOT NULL, fetched_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS am_health_cache(
  agent TEXT PRIMARY KEY, payload TEXT NOT NULL, checked_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS am_ui_state(
  message_id TEXT NOT NULL, block_index INTEGER NOT NULL DEFAULT 0,
  form_state TEXT NOT NULL DEFAULT '{}', status TEXT NOT NULL DEFAULT 'idle',
  action_ticket_id TEXT, result_note TEXT, updated_at TEXT NOT NULL,
  PRIMARY KEY(message_id, block_index));
CREATE TABLE IF NOT EXISTS am_thread_cards(
  session_id TEXT PRIMARY KEY, room_id TEXT NOT NULL, card_hash TEXT NOT NULL,
  card_text TEXT NOT NULL, model TEXT NOT NULL, vec BLOB NOT NULL, updated_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS am_plan(
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL, room_id TEXT NOT NULL, slug TEXT NOT NULL,
  title TEXT NOT NULL, overview TEXT NOT NULL DEFAULT '', body_md TEXT NOT NULL,
  file_path TEXT NOT NULL, agent TEXT, model TEXT, reasoning_effort TEXT,
  params_json TEXT NOT NULL DEFAULT '{}', goals_json TEXT NOT NULL DEFAULT '[]',
  todos_json TEXT NOT NULL DEFAULT '[]', questions_json TEXT NOT NULL DEFAULT '[]',
  status TEXT NOT NULL DEFAULT 'draft',
  created_by TEXT NOT NULL, active_ticket_id TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_plan_session ON am_plan(session_id, updated_at DESC);
CREATE TABLE IF NOT EXISTS am_run_snapshot(
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  ticket_id TEXT NOT NULL,
  plan_id TEXT,
  pre_todos_json TEXT,
  agent TEXT NOT NULL,
  mode TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'capturing',
  created_at TEXT NOT NULL,
  finished_at TEXT);
CREATE INDEX IF NOT EXISTS idx_run_snapshot_session ON am_run_snapshot(session_id, created_at DESC);
CREATE TABLE IF NOT EXISTS am_run_snapshot_repo(
  snapshot_id TEXT NOT NULL,
  repo TEXT NOT NULL,
  worktree_path TEXT NOT NULL,
  branch TEXT NOT NULL,
  pre_head_oid TEXT,
  pre_dirty_json TEXT NOT NULL DEFAULT '{}',
  PRIMARY KEY(snapshot_id, repo));
CREATE TABLE IF NOT EXISTS am_run_snapshot_file(
  snapshot_id TEXT NOT NULL,
  repo TEXT NOT NULL,
  rel_path TEXT NOT NULL,
  status TEXT NOT NULL,
  pre_existed INTEGER NOT NULL DEFAULT 0,
  pre_backup_path TEXT,
  review_status TEXT NOT NULL DEFAULT 'pending',
  updated_at TEXT NOT NULL,
  PRIMARY KEY(snapshot_id, repo, rel_path));
CREATE TABLE IF NOT EXISTS am_repo_approved(
  session_id TEXT NOT NULL,
  repo TEXT NOT NULL,
  rel_path TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  PRIMARY KEY(session_id, repo, rel_path));
CREATE TABLE IF NOT EXISTS am_bot(
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  avatar TEXT,
  color TEXT,
  role TEXT NOT NULL DEFAULT 'coder',
  harness TEXT NOT NULL DEFAULT 'native',
  primary_provider TEXT NOT NULL,
  primary_model TEXT,
  primary_effort TEXT,
  fallbacks_json TEXT NOT NULL DEFAULT '[]',
  auxiliary_provider TEXT,
  auxiliary_model TEXT,
  can_edit INTEGER NOT NULL DEFAULT 1,
  allowed_paths_json TEXT NOT NULL DEFAULT '[]',
  denied_commands_json TEXT NOT NULL DEFAULT '[]',
  dos_json TEXT NOT NULL DEFAULT '[]',
  donts_json TEXT NOT NULL DEFAULT '[]',
  memory_char_limit INTEGER NOT NULL DEFAULT 2200,
  is_default INTEGER NOT NULL DEFAULT 0,
  enabled INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS am_routine (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  bot_id TEXT NOT NULL,
  room_id TEXT NOT NULL,
  session_topic TEXT NOT NULL DEFAULT '',
  trigger_kind TEXT NOT NULL DEFAULT 'cron',
  cron_expr TEXT NOT NULL DEFAULT '0 * * * *',
  webhook_secret TEXT,
  event_filter_json TEXT NOT NULL DEFAULT '{}',
  prompt_template TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  max_chain_hops INTEGER NOT NULL DEFAULT 3,
  last_run_at TEXT,
  next_run_at TEXT,
  last_status TEXT,
  last_ticket_id TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS am_routine_run (
  id TEXT PRIMARY KEY,
  routine_id TEXT NOT NULL,
  occurrence_id TEXT NOT NULL UNIQUE,
  trigger_source TEXT NOT NULL,
  session_id TEXT,
  ticket_id TEXT,
  chain_hop INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL,
  payload_summary TEXT,
  error TEXT,
  started_at TEXT NOT NULL,
  finished_at TEXT);
CREATE INDEX IF NOT EXISTS am_routine_run_routine_idx ON am_routine_run(routine_id, started_at DESC);

CREATE TABLE IF NOT EXISTS am_browser_profile (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  slug TEXT NOT NULL UNIQUE,
  mode TEXT NOT NULL DEFAULT 'cdp',
  allowed_bots_json TEXT NOT NULL DEFAULT '[]',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL);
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

#[derive(Clone, Debug)]
pub struct ThreadCard {
    pub session_id: String,
    pub room_id: String,
    pub room_name: String,
    pub repo_path: String,
    pub title: String,
    pub topic: String,
    pub state: String,
    pub card_text: String,
    pub card_hash: String,
    pub last_active_at: String,
    pub n_msgs: i64,
}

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

/// SHA-256 hex digest helper for deterministic cache keys.
fn sha256_hex(s: &str) -> String {
    use sha2::Digest;
    let d = sha2::Sha256::digest(s.as_bytes());
    let mut out = String::with_capacity(d.len() * 2);
    for b in d {
        out.push_str(&format!("{b:02x}"));
    }
    out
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
        v.seed_default_bots()?;
        v.seed_default_browser_profiles()?;
        Ok(v)
    }

    // ---------- providers ----------

    /// Make sure every registered provider (built-in or manifest) has a row. Cheap; safe to repeat.
    pub fn seed_providers(&self) -> Result<()> {
        for p in crate::providers::all() {
            let i = p.info();
            let def_conn = p.caps().default_connection;
            let c = self.conn.lock().unwrap();
            c.execute(
                "INSERT OR IGNORE INTO providers(id, name, wake_kind, calls, family, connection_method) VALUES(?1, ?2, ?3, 0, ?4, ?5)",
                params![i.id, i.name, default_wake_kind(&i.id), family_of(&i.id), def_conn],
            )?;
            c.execute(
                "UPDATE providers SET connection_method = ?2 WHERE id = ?1 AND COALESCE(connection_method, '') = ''",
                params![i.id, def_conn],
            )?;
            if p.caps().wake == "cli" {
                c.execute(
                    "UPDATE providers SET wake_kind = 'cli' WHERE id = ?1 AND COALESCE(wake_kind, '') != 'cli'",
                    params![i.id],
                )?;
            }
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

    pub fn set_provider_connection(&self, id: &str, method: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE providers SET connection_method = ?2 WHERE id = ?1",
            params![id, method],
        )?;
        Ok(())
    }

    pub fn set_provider_auth_status(&self, id: &str, status: Option<&str>, oauth_provider: Option<&str>) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE providers SET auth_status = ?2, oauth_provider = COALESCE(?3, oauth_provider) WHERE id = ?1",
            params![id, status, oauth_provider],
        )?;
        Ok(())
    }

    pub fn providers(&self) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, name, wake_kind, connected_at, last_seen, calls, description, family, registered,
                    connection_method, profile_dir, oauth_provider, auth_status
             FROM providers ORDER BY rowid",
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
                "connectionMethod": r.get::<_, Option<String>>(9)?,
                "profileDir": r.get::<_, Option<String>>(10)?,
                "oauthProvider": r.get::<_, Option<String>>(11)?,
                "authStatus": r.get::<_, Option<String>>(12)?,
            }))
        })?;
        let mut out: Vec<Value> = rows.collect::<std::result::Result<_, _>>()?;
        drop(st);
        drop(c);
        for p in out.iter_mut() {
            let id = p["id"].as_str().unwrap_or("").to_string();
            let fam = p["family"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| crate::providers::family_of(&id))
                .to_string();
            let caps = crate::providers::get(&id).map(|pr| pr.caps());
            let default_conn = caps.as_ref().map(|x| x.default_connection).unwrap_or("cli");
            if p["connectionMethod"].as_str().is_none_or(|s| s.is_empty()) {
                p["connectionMethod"] = json!(crate::providers::family_connection_method(self, &fam));
            }
            p["defaultConnection"] = json!(default_conn);
            p["supportedConnections"] = json!(caps.as_ref().map(|x| x.supported_connections).unwrap_or(&[]));
            p["multiProfile"] = json!(crate::providers::supports_multi_profile(self, &fam));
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

    /// A fixed agent, a profile in `providers`, or a configured Bot in `am_bot`.
    pub fn is_agent(&self, id: &str) -> bool {
        if config::is_known_agent(id) {
            return true;
        }
        let c = self.conn.lock().unwrap();
        let in_prov = c
            .query_row("SELECT 1 FROM providers WHERE id = ?1", params![id], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some();
        if in_prov {
            return true;
        }
        c.query_row("SELECT 1 FROM am_bot WHERE id = ?1", params![id], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    pub fn agent_name(&self, id: &str) -> String {
        let c = self.conn.lock().unwrap();
        if let Ok(Some(n)) = c
            .query_row("SELECT name FROM am_bot WHERE id = ?1", params![id], |r| r.get::<_, String>(0))
            .optional()
        {
            return n;
        }
        c.query_row("SELECT name FROM providers WHERE id = ?1", params![id], |r| r.get::<_, String>(0))
            .optional()
            .ok()
            .flatten()
            .unwrap_or_else(|| config::agent_name(id))
    }

    /// Create another profile under a provider family (`<family>:<slug>`).
    /// Refuses if the family's connection method is shared global `"cli"` or multi-profile is off.
    pub fn add_profile(&self, family: &str, name: &str, connection_method: Option<&str>) -> Result<String> {
        let fam = crate::providers::family_of(family.trim());
        let provider = crate::providers::get(fam).ok_or_else(|| anyhow::anyhow!("unknown provider family '{family}'"))?;
        let caps = provider.caps();
        let mut method = connection_method
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| crate::providers::family_connection_method(self, fam));
        if !caps.supported_connections.contains(&method.as_str()) {
            anyhow::bail!(
                "'{}' does not support connection method '{}' (supported: {})",
                fam,
                method,
                caps.supported_connections.join(", ")
            );
        }
        if !crate::providers::supports_multi_profile(self, fam) && connection_method.is_none() {
            anyhow::bail!(
                "multi-profile is disabled for {}; enable Multi-Profile in Settings first",
                provider.info().name
            );
        }
        // If caller omitted connection_method while primary is on shared `cli`, pick isolated_cli or oauth automatically.
        if connection_method.is_none() && method == "cli" {
            if caps.supported_connections.contains(&"isolated_cli") {
                method = "isolated_cli".to_string();
            } else if caps.supported_connections.contains(&"oauth") {
                method = "oauth".to_string();
            }
        }
        if method == "cli" || (method == "inbox" && !caps.multi_instance) {
            anyhow::bail!(
                "shared '{}' uses one global login on this Mac; choose Isolated CLI Home or OAuth 2.0 for an additional profile",
                provider.info().name
            );
        }
        let name = name.trim();
        let base = config::slug(name);
        if base.is_empty() {
            anyhow::bail!("give the profile a name (letters or numbers)");
        }
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut id = format!("{fam}:{base}");
        let mut n = 2;
        while tx.query_row("SELECT 1 FROM providers WHERE id = ?1", params![id], |_| Ok(())).optional()?.is_some() {
            id = format!("{fam}:{base}-{n}");
            n += 1;
        }
        let slug_part = id.split_once(':').map(|(_, s)| s).unwrap_or(&base);
        let profile_dir = if method == "isolated_cli" {
            let dir = config::profiles_dir().join(fam).join(slug_part);
            secure_dir(&dir)?;
            Some(dir.to_string_lossy().to_string())
        } else {
            None
        };
        let wake_kind = match method.as_str() {
            "cli" | "isolated_cli" | "oauth" if caps.wake == "cli" => "cli",
            "oauth" => "oauth",
            _ => "inbox",
        };
        let auth_status = if method == "oauth" { Some("pending") } else { None };
        let oauth_provider = if method == "oauth" { Some(fam) } else { None };
        tx.execute(
            "INSERT INTO providers(id, name, wake_kind, calls, family, registered, connection_method, profile_dir, oauth_provider, auth_status)
             VALUES(?1, ?2, ?3, 0, ?4, 1, ?5, ?6, ?7, ?8)",
            params![id, name, wake_kind, fam, method, profile_dir, oauth_provider, auth_status],
        )?;
        let ts = now();
        if fam == "grok" {
            tx.execute(
                "INSERT OR REPLACE INTO settings(key, value) VALUES(?1, ?2)",
                params![format!("bot.{id}.since"), ts],
            )?;
            tx.execute("DELETE FROM settings WHERE key = ?1", params![format!("bot.{id}.legacy_token")])?;
        } else {
            tx.execute(
                "INSERT OR REPLACE INTO settings(key, value) VALUES(?1, ?2)",
                params![format!("profile.{id}.since"), ts],
            )?;
        }
        tx.commit()?;
        drop(c);
        let _ = self.seed_default_bots();
        Ok(id)
    }

    /// Create another Grok bot contact; returns its id (`grok:<slug>`).
    pub fn add_bot(&self, name: &str) -> Result<String> {
        self.add_profile("grok", name, Some("webhook"))
    }

    /// Delete an added profile (`<family>:<slug>`). Fixed base profiles cannot be removed.
    pub fn remove_profile(&self, id: &str) -> Result<String> {
        if !id.contains(':') {
            anyhow::bail!("fixed base profiles cannot be removed (only added <family>:<slug> profiles)");
        }
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let profile_dir: Option<String> = tx
            .query_row("SELECT profile_dir FROM providers WHERE id = ?1", params![id], |r| r.get(0))
            .optional()?
            .flatten();
        let since: String = tx
            .query_row("SELECT value FROM settings WHERE key = ?1", params![format!("profile.{id}.since")], |r| r.get(0))
            .optional()?
            .or_else(|| {
                tx.query_row("SELECT value FROM settings WHERE key = ?1", params![format!("bot.{id}.since")], |r| r.get(0))
                    .optional()
                    .ok()
                    .flatten()
            })
            .unwrap_or_default();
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
        c.execute("DELETE FROM am_bot WHERE id = ?1 AND is_default = 1", params![id])?;
        c.execute("DELETE FROM room_members WHERE provider_id = ?1", params![id])?;
        for key in [
            format!("profile.{id}.since"),
            format!("bot.{id}.can_ask"),
            format!("handles.salt.{id}"),
            format!("bot.{id}.since"),
            format!("bot.{id}.legacy_token"),
            format!("agent.{id}.room"),
            format!("updates.{id}.seen"),
            format!("webhook.{id}.url"),
            format!("model.{id}.plan"),
            format!("model.{id}.execute"),
        ] {
            c.execute("DELETE FROM settings WHERE key = ?1", params![key])?;
        }
        tx.commit()?;
        if let Some(dir) = profile_dir {
            let p = PathBuf::from(&dir);
            if p.starts_with(config::profiles_dir()) && p.is_dir() {
                let _ = std::fs::remove_dir_all(&p);
            }
        }
        Ok(since)
    }

    /// Delete an added Grok bot contact.
    pub fn remove_bot(&self, id: &str) -> Result<String> {
        if !id.starts_with("grok:") {
            anyhow::bail!("only added Grok bots can be removed");
        }
        self.remove_profile(id)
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
        let _ = self.conn.lock().unwrap().execute(
            "UPDATE am_bot SET name = ?2, updated_at = ?3 WHERE id = ?1 AND is_default = 1",
            params![id, name, now()],
        );
        Ok(())
    }

    // ---------- bots (persona + primary/fallback + harness + memory) ----------

    pub fn seed_default_bots(&self) -> Result<()> {
        let provs: Vec<(String, String, String)> = {
            let c = self.conn.lock().unwrap();
            let mut st = c.prepare("SELECT id, name, wake_kind FROM providers ORDER BY rowid")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let ts = now();
        for (id, name, wake_kind) in provs {
            if self.setting(&format!("bot.dismissed.{id}")).ok().flatten().as_deref() == Some("1") {
                continue;
            }
            let is_remote = wake_kind == "inbox" || wake_kind == "webhook" || is_bot_id(&id) || id == "claude-desktop";
            let harness = if is_remote {
                "remote"
            } else if crate::providers::family_of(&id) == "hermes" {
                "hermes"
            } else {
                "native"
            };
            let role = if is_remote { "custom" } else { "coder" };
            // Only cloud bots (grok*) default read-only; local inbox/CLI agents can execute approved plans
            let can_edit = i64::from(!is_bot_id(&id));
            let default_model = self
                .setting(&format!("model.{id}.execute"))
                .ok()
                .flatten()
                .or_else(|| self.setting(&format!("model.{id}.plan")).ok().flatten());
            let (pm, pe) = match default_model.as_deref() {
                Some(raw) => {
                    let (m, e) = crate::providers::hermes::split_model_effort(raw);
                    ((!m.is_empty()).then(|| m.to_string()), e.map(String::from))
                }
                None => (None, None),
            };
            let color = crate::providers::get(&id)
                .map(|p| p.info().color)
                .unwrap_or_else(|| "#64748b".to_string());
            self.conn.lock().unwrap().execute(
                "INSERT OR IGNORE INTO am_bot(
                   id, name, avatar, color, role, harness, primary_provider, primary_model, primary_effort,
                   fallbacks_json, auxiliary_provider, auxiliary_model, can_edit,
                   allowed_paths_json, denied_commands_json, dos_json, donts_json,
                   memory_char_limit, is_default, enabled, created_at, updated_at
                 ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, '[]', NULL, NULL, ?10, '[]', '[]', '[]', '[]', ?11, 1, 1, ?12, ?12)",
                params![
                    id,
                    name,
                    id,
                    color,
                    role,
                    harness,
                    id,
                    pm,
                    pe,
                    can_edit,
                    crate::bots::DEFAULT_MEMORY_CHAR_LIMIT as i64,
                    ts,
                ],
            )?;
        }
        Ok(())
    }

    fn bot_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<crate::bots::BotConfig> {
        let fallbacks_raw: String = r.get(9)?;
        let allowed_raw: String = r.get(13)?;
        let denied_raw: String = r.get(14)?;
        let dos_raw: String = r.get(15)?;
        let donts_raw: String = r.get(16)?;
        Ok(crate::bots::BotConfig {
            id: r.get(0)?,
            name: r.get(1)?,
            avatar: r.get(2)?,
            color: r.get(3)?,
            role: r.get(4)?,
            harness: r.get(5)?,
            primary_provider: r.get(6)?,
            primary_model: r.get(7)?,
            primary_effort: r.get(8)?,
            fallbacks: serde_json::from_str(&fallbacks_raw).unwrap_or_default(),
            auxiliary_provider: r.get(10)?,
            auxiliary_model: r.get(11)?,
            can_edit: r.get::<_, i64>(12)? != 0,
            allowed_paths: serde_json::from_str(&allowed_raw).unwrap_or_default(),
            denied_commands: serde_json::from_str(&denied_raw).unwrap_or_default(),
            dos: serde_json::from_str(&dos_raw).unwrap_or_default(),
            donts: serde_json::from_str(&donts_raw).unwrap_or_default(),
            memory_char_limit: r.get::<_, i64>(17)?.max(200) as usize,
            is_default: r.get::<_, i64>(18)? != 0,
            enabled: r.get::<_, i64>(19)? != 0,
            created_at: r.get(20)?,
            updated_at: r.get(21)?,
        })
    }

    pub fn list_bots(&self) -> Result<Vec<crate::bots::BotConfig>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, name, avatar, color, role, harness, primary_provider, primary_model, primary_effort,
                    fallbacks_json, auxiliary_provider, auxiliary_model, can_edit,
                    allowed_paths_json, denied_commands_json, dos_json, donts_json,
                    memory_char_limit, is_default, enabled, created_at, updated_at
             FROM am_bot
             ORDER BY is_default DESC, created_at ASC, name ASC",
        )?;
        let rows = st.query_map([], Self::bot_from_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get_bot(&self, id: &str) -> Result<Option<crate::bots::BotConfig>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(
            "SELECT id, name, avatar, color, role, harness, primary_provider, primary_model, primary_effort,
                    fallbacks_json, auxiliary_provider, auxiliary_model, can_edit,
                    allowed_paths_json, denied_commands_json, dos_json, donts_json,
                    memory_char_limit, is_default, enabled, created_at, updated_at
             FROM am_bot WHERE id = ?1",
            params![id],
            Self::bot_from_row,
        )
        .optional()?)
    }

    /// Resolve a Bot by `id` (or case-insensitive `name`), synthesizing a transient config from
    /// `providers` if an old id hasn't been seeded yet.
    pub fn resolve_bot(&self, id_or_name: &str) -> Result<Option<crate::bots::BotConfig>> {
        if let Some(b) = self.get_bot(id_or_name)? {
            return Ok(Some(b));
        }
        let c = self.conn.lock().unwrap();
        let by_name = c
            .query_row(
                "SELECT id, name, avatar, color, role, harness, primary_provider, primary_model, primary_effort,
                        fallbacks_json, auxiliary_provider, auxiliary_model, can_edit,
                        allowed_paths_json, denied_commands_json, dos_json, donts_json,
                        memory_char_limit, is_default, enabled, created_at, updated_at
                 FROM am_bot WHERE lower(name) = lower(?1) LIMIT 1",
                params![id_or_name.trim()],
                Self::bot_from_row,
            )
            .optional()?;
        Ok(by_name)
    }

    pub fn create_bot(&self, payload: &Value) -> Result<crate::bots::BotConfig> {
        let name = payload["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow::anyhow!("bot name is required"))?;
        if name.chars().count() > 60 {
            anyhow::bail!("bot name must be 1-60 characters");
        }
        let primary_provider = payload["primaryProvider"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("primaryProvider is required"))?;
        let base_slug = config::slug(name);
        let slug = if base_slug.is_empty() { "custom".to_string() } else { base_slug };
        let mut id = format!("bot:{slug}");
        {
            let c = self.conn.lock().unwrap();
            let mut n = 2;
            while c.query_row("SELECT 1 FROM am_bot WHERE id = ?1", params![id], |_| Ok(())).optional()?.is_some() {
                id = format!("bot:{slug}-{n}");
                n += 1;
            }
        }
        let role = payload["role"].as_str().unwrap_or("coder").trim();
        let role = if matches!(role, "coder" | "reviewer" | "researcher" | "architect" | "custom") {
            role
        } else {
            "custom"
        };
        let harness = payload["harness"].as_str().unwrap_or("native").trim();
        let harness = if matches!(harness, "native" | "hermes" | "remote") {
            harness
        } else {
            "native"
        };
        let can_edit = payload["canEdit"]
            .as_bool()
            .unwrap_or_else(|| crate::bots::role_default_can_edit(role));
        let avatar = payload["avatar"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(primary_provider);
        let color = payload["color"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| crate::providers::get(primary_provider).map(|p| p.info().color))
            .unwrap_or_else(|| "#3b82f6".to_string());
        let primary_model = payload["primaryModel"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        let primary_effort = payload["primaryEffort"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        let fallbacks: Vec<crate::bots::BotModelSlot> = serde_json::from_value(payload["fallbacks"].clone()).unwrap_or_default();
        let auxiliary_provider = payload["auxiliaryProvider"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        let auxiliary_model = payload["auxiliaryModel"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        let allowed_paths: Vec<String> = serde_json::from_value(payload["allowedPaths"].clone()).unwrap_or_default();
        let denied_commands: Vec<String> = serde_json::from_value(payload["deniedCommands"].clone()).unwrap_or_default();
        let dos: Vec<String> = serde_json::from_value(payload["dos"].clone()).unwrap_or_default();
        let donts: Vec<String> = serde_json::from_value(payload["donts"].clone()).unwrap_or_default();
        let memory_char_limit = payload["memoryCharLimit"]
            .as_u64()
            .map(|n| n.clamp(200, 20000) as i64)
            .unwrap_or(crate::bots::DEFAULT_MEMORY_CHAR_LIMIT as i64);
        let ts = now();

        self.conn.lock().unwrap().execute(
            "INSERT INTO am_bot(
               id, name, avatar, color, role, harness, primary_provider, primary_model, primary_effort,
               fallbacks_json, auxiliary_provider, auxiliary_model, can_edit,
               allowed_paths_json, denied_commands_json, dos_json, donts_json,
               memory_char_limit, is_default, enabled, created_at, updated_at
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,0,1,?19,?19)",
            params![
                id,
                name,
                avatar,
                color,
                role,
                harness,
                primary_provider,
                primary_model,
                primary_effort,
                serde_json::to_string(&fallbacks)?,
                auxiliary_provider,
                auxiliary_model,
                i64::from(can_edit),
                serde_json::to_string(&allowed_paths)?,
                serde_json::to_string(&denied_commands)?,
                serde_json::to_string(&dos)?,
                serde_json::to_string(&donts)?,
                memory_char_limit,
                ts,
            ],
        )?;
        let bot = self.get_bot(&id)?.ok_or_else(|| anyhow::anyhow!("created bot missing"))?;
        let _ = crate::bots::ensure_bot_files(&bot);
        if let Some(soul) = payload["soulMd"].as_str() {
            let _ = crate::bots::save_bot_files(self, &bot, Some(soul), None, None);
        }
        if let Some(mem) = payload["memoryMd"].as_str() {
            let _ = crate::bots::save_bot_files(self, &bot, None, None, Some(mem));
        }
        Ok(bot)
    }

    pub fn update_bot(&self, id: &str, patch: &Value) -> Result<crate::bots::BotConfig> {
        let cur = self.get_bot(id)?.ok_or_else(|| anyhow::anyhow!("unknown bot '{id}'"))?;
        let name = patch["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&cur.name).to_string();
        let avatar = if patch.get("avatar").is_some() {
            patch["avatar"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
        } else {
            cur.avatar.clone()
        };
        let color = if patch.get("color").is_some() {
            patch["color"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
        } else {
            cur.color.clone()
        };
        let role = patch["role"].as_str().map(str::trim).filter(|s| matches!(*s, "coder" | "reviewer" | "researcher" | "architect" | "custom")).unwrap_or(&cur.role).to_string();
        let harness = patch["harness"].as_str().map(str::trim).filter(|s| matches!(*s, "native" | "hermes" | "remote")).unwrap_or(&cur.harness).to_string();
        let primary_provider = patch["primaryProvider"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&cur.primary_provider).to_string();
        let primary_model = if patch.get("primaryModel").is_some() {
            patch["primaryModel"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
        } else {
            cur.primary_model.clone()
        };
        let primary_effort = if patch.get("primaryEffort").is_some() {
            patch["primaryEffort"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
        } else {
            cur.primary_effort.clone()
        };
        let fallbacks: Vec<crate::bots::BotModelSlot> = if patch.get("fallbacks").is_some() {
            serde_json::from_value(patch["fallbacks"].clone()).unwrap_or(cur.fallbacks.clone())
        } else {
            cur.fallbacks.clone()
        };
        let auxiliary_provider = if patch.get("auxiliaryProvider").is_some() {
            patch["auxiliaryProvider"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
        } else {
            cur.auxiliary_provider.clone()
        };
        let auxiliary_model = if patch.get("auxiliaryModel").is_some() {
            patch["auxiliaryModel"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
        } else {
            cur.auxiliary_model.clone()
        };
        let can_edit = patch["canEdit"].as_bool().unwrap_or(cur.can_edit);
        let allowed_paths: Vec<String> = if patch.get("allowedPaths").is_some() {
            serde_json::from_value(patch["allowedPaths"].clone()).unwrap_or(cur.allowed_paths.clone())
        } else {
            cur.allowed_paths.clone()
        };
        let denied_commands: Vec<String> = if patch.get("deniedCommands").is_some() {
            serde_json::from_value(patch["deniedCommands"].clone()).unwrap_or(cur.denied_commands.clone())
        } else {
            cur.denied_commands.clone()
        };
        let dos: Vec<String> = if patch.get("dos").is_some() {
            serde_json::from_value(patch["dos"].clone()).unwrap_or(cur.dos.clone())
        } else {
            cur.dos.clone()
        };
        let donts: Vec<String> = if patch.get("donts").is_some() {
            serde_json::from_value(patch["donts"].clone()).unwrap_or(cur.donts.clone())
        } else {
            cur.donts.clone()
        };
        let memory_char_limit = patch["memoryCharLimit"]
            .as_u64()
            .map(|n| n.clamp(200, 20000) as usize)
            .unwrap_or(cur.memory_char_limit);
        let enabled = patch["enabled"].as_bool().unwrap_or(cur.enabled);
        let ts = now();

        self.conn.lock().unwrap().execute(
            "UPDATE am_bot SET
               name = ?2, avatar = ?3, color = ?4, role = ?5, harness = ?6,
               primary_provider = ?7, primary_model = ?8, primary_effort = ?9,
               fallbacks_json = ?10, auxiliary_provider = ?11, auxiliary_model = ?12,
               can_edit = ?13, allowed_paths_json = ?14, denied_commands_json = ?15,
               dos_json = ?16, donts_json = ?17, memory_char_limit = ?18, enabled = ?19, updated_at = ?20
             WHERE id = ?1",
            params![
                id,
                name,
                avatar,
                color,
                role,
                harness,
                primary_provider,
                primary_model,
                primary_effort,
                serde_json::to_string(&fallbacks)?,
                auxiliary_provider,
                auxiliary_model,
                i64::from(can_edit),
                serde_json::to_string(&allowed_paths)?,
                serde_json::to_string(&denied_commands)?,
                serde_json::to_string(&dos)?,
                serde_json::to_string(&donts)?,
                memory_char_limit as i64,
                i64::from(enabled),
                ts,
            ],
        )?;
        let updated = self.get_bot(id)?.ok_or_else(|| anyhow::anyhow!("updated bot vanished"))?;
        if patch.get("dos").is_some()
            || patch.get("donts").is_some()
            || patch.get("allowedPaths").is_some()
            || patch.get("deniedCommands").is_some()
            || patch.get("canEdit").is_some()
            || patch.get("role").is_some()
        {
            let rules = crate::bots::render_rules_md(&updated);
            let _ = crate::bots::save_bot_files(self, &updated, None, Some(&rules), None);
        }
        Ok(updated)
    }

    pub fn delete_bot(&self, id: &str) -> Result<bool> {
        let cur = self.get_bot(id)?;
        let n = {
            let c = self.conn.lock().unwrap();
            let n = c.execute("DELETE FROM am_bot WHERE id = ?1", params![id])?;
            if n > 0 {
                let _ = c.execute("DELETE FROM room_members WHERE provider_id = ?1", params![id]);
                let _ = c.execute("DELETE FROM am_agent_memory WHERE agent = ?1", params![id]);
                if cur.as_ref().is_some_and(|b| b.is_default) {
                    let _ = c.execute(
                        "INSERT OR REPLACE INTO settings(key, value) VALUES(?1, '1')",
                        params![format!("bot.dismissed.{id}")],
                    );
                }
            }
            n
        };
        if n > 0 {
            let dir = crate::bots::bot_dir(id);
            if dir.starts_with(crate::bots::bots_root()) && dir.is_dir() {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
        Ok(n > 0)
    }

    pub fn duplicate_bot(&self, id: &str, new_name: Option<&str>) -> Result<crate::bots::BotConfig> {
        let src = self.get_bot(id)?.ok_or_else(|| anyhow::anyhow!("unknown bot '{id}'"))?;
        let src_files = crate::bots::ensure_bot_files(&src)?;
        let name = new_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("{} Copy", src.name));
        let payload = json!({
            "name": name,
            "avatar": src.avatar,
            "color": src.color,
            "role": src.role,
            "harness": src.harness,
            "primaryProvider": src.primary_provider,
            "primaryModel": src.primary_model,
            "primaryEffort": src.primary_effort,
            "fallbacks": src.fallbacks,
            "auxiliaryProvider": src.auxiliary_provider,
            "auxiliaryModel": src.auxiliary_model,
            "canEdit": src.can_edit,
            "allowedPaths": src.allowed_paths,
            "deniedCommands": src.denied_commands,
            "dos": src.dos,
            "donts": src.donts,
            "memoryCharLimit": src.memory_char_limit,
            "soulMd": src_files.soul_md,
            "memoryMd": src_files.memory_md,
        });
        let created = self.create_bot(&payload)?;
        let _ = crate::bots::save_bot_files(self, &created, Some(&src_files.soul_md), Some(&src_files.rules_md), Some(&src_files.memory_md));
        Ok(created)
    }

    // ---------- 24/7 routines & durable occurrences ----------

    fn routine_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<crate::routines::Routine> {
        let ef_raw: String = r.get(8)?;
        let event_filter: Value = serde_json::from_str(&ef_raw).unwrap_or_else(|_| json!({}));
        Ok(crate::routines::Routine {
            id: r.get(0)?,
            name: r.get(1)?,
            bot_id: r.get(2)?,
            room_id: r.get(3)?,
            session_topic: r.get(4)?,
            trigger_kind: r.get(5)?,
            cron_expr: r.get(6)?,
            webhook_secret: r.get(7)?,
            event_filter,
            prompt_template: r.get(9)?,
            enabled: r.get::<_, i64>(10)? != 0,
            max_chain_hops: r.get(11)?,
            last_run_at: r.get(12)?,
            next_run_at: r.get(13)?,
            last_status: r.get(14)?,
            last_ticket_id: r.get(15)?,
            created_at: r.get(16)?,
            updated_at: r.get(17)?,
        })
    }

    fn routine_run_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<crate::routines::RoutineRun> {
        Ok(crate::routines::RoutineRun {
            id: r.get(0)?,
            routine_id: r.get(1)?,
            occurrence_id: r.get(2)?,
            trigger_source: r.get(3)?,
            session_id: r.get(4)?,
            ticket_id: r.get(5)?,
            chain_hop: r.get(6)?,
            status: r.get(7)?,
            payload_summary: r.get(8)?,
            error: r.get(9)?,
            started_at: r.get(10)?,
            finished_at: r.get(11)?,
        })
    }

    pub fn list_routines(&self, bot_id: Option<&str>) -> Result<Vec<crate::routines::Routine>> {
        let c = self.conn.lock().unwrap();
        let sql_all = "SELECT id, name, bot_id, room_id, session_topic, trigger_kind, cron_expr, webhook_secret,
                              event_filter_json, prompt_template, enabled, max_chain_hops,
                              last_run_at, next_run_at, last_status, last_ticket_id, created_at, updated_at
                       FROM am_routine ORDER BY created_at DESC";
        let sql_bot = "SELECT id, name, bot_id, room_id, session_topic, trigger_kind, cron_expr, webhook_secret,
                              event_filter_json, prompt_template, enabled, max_chain_hops,
                              last_run_at, next_run_at, last_status, last_ticket_id, created_at, updated_at
                       FROM am_routine WHERE bot_id = ?1 ORDER BY created_at DESC";
        if let Some(b) = bot_id {
            let mut st = c.prepare(sql_bot)?;
            let rows = st.query_map(params![b], Self::routine_from_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        } else {
            let mut st = c.prepare(sql_all)?;
            let rows = st.query_map([], Self::routine_from_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        }
    }

    pub fn get_routine(&self, id: &str) -> Result<Option<crate::routines::Routine>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(
            "SELECT id, name, bot_id, room_id, session_topic, trigger_kind, cron_expr, webhook_secret,
                    event_filter_json, prompt_template, enabled, max_chain_hops,
                    last_run_at, next_run_at, last_status, last_ticket_id, created_at, updated_at
             FROM am_routine WHERE id = ?1",
            params![id],
            Self::routine_from_row,
        )
        .optional()?)
    }

    pub fn create_routine(&self, payload: &Value) -> Result<crate::routines::Routine> {
        let name = payload["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow::anyhow!("routine name is required"))?;
        let bot_id = payload["botId"].as_str().or_else(|| payload["bot_id"].as_str()).map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow::anyhow!("botId is required"))?;
        let room_id = payload["roomId"].as_str().or_else(|| payload["room_id"].as_str()).map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow::anyhow!("roomId is required"))?;
        let prompt_template = payload["promptTemplate"].as_str().or_else(|| payload["prompt_template"].as_str()).map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow::anyhow!("promptTemplate is required"))?;
        let trigger_kind = payload["triggerKind"].as_str().or_else(|| payload["trigger_kind"].as_str()).unwrap_or("cron").trim();
        if !matches!(trigger_kind, "cron" | "webhook" | "event") {
            anyhow::bail!("triggerKind must be cron, webhook, or event");
        }
        let cron_expr = payload["cronExpr"].as_str().or_else(|| payload["cron_expr"].as_str()).unwrap_or("0 * * * *").trim();
        let next_run_at = if trigger_kind == "cron" {
            let next_dt = crate::routines::next_cron_utc(cron_expr, Utc::now())?;
            Some(next_dt.to_rfc3339())
        } else {
            None
        };
        let webhook_secret = if trigger_kind == "webhook" {
            Some(format!("whsec_{}{}", uuid::Uuid::new_v4().simple(), &uuid::Uuid::new_v4().simple().to_string()[..8]))
        } else {
            None
        };
        let session_topic = payload["sessionTopic"].as_str().or_else(|| payload["session_topic"].as_str()).unwrap_or("").trim();
        let event_filter = payload.get("eventFilter").or_else(|| payload.get("event_filter")).cloned().unwrap_or_else(|| json!({}));
        let enabled = payload["enabled"].as_bool().unwrap_or(true);
        let max_chain_hops = payload["maxChainHops"].as_i64().unwrap_or(crate::routines::MAX_CHAIN_HOPS).clamp(1, crate::routines::MAX_CHAIN_HOPS);
        let id = new_id("rtn");
        let ts = now();

        self.conn.lock().unwrap().execute(
            "INSERT INTO am_routine(
               id, name, bot_id, room_id, session_topic, trigger_kind, cron_expr, webhook_secret,
               event_filter_json, prompt_template, enabled, max_chain_hops, next_run_at, created_at, updated_at
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?14)",
            params![
                id, name, bot_id, room_id, session_topic, trigger_kind, cron_expr, webhook_secret,
                serde_json::to_string(&event_filter)?, prompt_template, i64::from(enabled), max_chain_hops, next_run_at, ts
            ],
        )?;
        self.get_routine(&id)?.ok_or_else(|| anyhow::anyhow!("routine insert vanished"))
    }

    pub fn update_routine(&self, id: &str, patch: &Value) -> Result<crate::routines::Routine> {
        let cur = self.get_routine(id)?.ok_or_else(|| anyhow::anyhow!("unknown routine '{id}'"))?;
        let name = patch["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&cur.name).to_string();
        let bot_id = patch["botId"].as_str().or_else(|| patch["bot_id"].as_str()).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&cur.bot_id).to_string();
        let room_id = patch["roomId"].as_str().or_else(|| patch["room_id"].as_str()).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&cur.room_id).to_string();
        let session_topic = patch["sessionTopic"].as_str().or_else(|| patch["session_topic"].as_str()).map(|s| s.trim().to_string()).unwrap_or_else(|| cur.session_topic.clone());
        let trigger_kind = patch["triggerKind"].as_str().or_else(|| patch["trigger_kind"].as_str()).filter(|s| matches!(*s, "cron" | "webhook" | "event")).unwrap_or(&cur.trigger_kind).to_string();
        let cron_expr = patch["cronExpr"].as_str().or_else(|| patch["cron_expr"].as_str()).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&cur.cron_expr).to_string();
        let prompt_template = patch["promptTemplate"].as_str().or_else(|| patch["prompt_template"].as_str()).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&cur.prompt_template).to_string();
        let enabled = patch["enabled"].as_bool().unwrap_or(cur.enabled);
        let event_filter = patch.get("eventFilter").or_else(|| patch.get("event_filter")).cloned().unwrap_or(cur.event_filter.clone());
        let max_chain_hops = patch["maxChainHops"].as_i64().unwrap_or(cur.max_chain_hops).clamp(1, crate::routines::MAX_CHAIN_HOPS);

        let webhook_secret = if trigger_kind == "webhook" {
            cur.webhook_secret.clone().or_else(|| Some(format!("whsec_{}", uuid::Uuid::new_v4().simple())))
        } else {
            cur.webhook_secret.clone()
        };
        let next_run_at = if trigger_kind == "cron" && (cron_expr != cur.cron_expr || cur.trigger_kind != "cron" || cur.next_run_at.is_none()) {
            Some(crate::routines::next_cron_utc(&cron_expr, Utc::now())?.to_rfc3339())
        } else {
            cur.next_run_at.clone()
        };
        let ts = now();

        self.conn.lock().unwrap().execute(
            "UPDATE am_routine SET
               name = ?2, bot_id = ?3, room_id = ?4, session_topic = ?5, trigger_kind = ?6,
               cron_expr = ?7, webhook_secret = ?8, event_filter_json = ?9, prompt_template = ?10,
               enabled = ?11, max_chain_hops = ?12, next_run_at = ?13, updated_at = ?14
             WHERE id = ?1",
            params![
                id, name, bot_id, room_id, session_topic, trigger_kind, cron_expr, webhook_secret,
                serde_json::to_string(&event_filter)?, prompt_template, i64::from(enabled), max_chain_hops, next_run_at, ts
            ],
        )?;
        self.get_routine(id)?.ok_or_else(|| anyhow::anyhow!("routine update vanished"))
    }

    pub fn delete_routine(&self, id: &str) -> Result<bool> {
        let c = self.conn.lock().unwrap();
        let n = c.execute("DELETE FROM am_routine WHERE id = ?1", params![id])?;
        let _ = c.execute("DELETE FROM am_routine_run WHERE routine_id = ?1", params![id]);
        Ok(n > 0)
    }

    pub fn set_routine_next_run(&self, id: &str, next_run_at: &str, last_run_at: Option<&str>) -> Result<()> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "UPDATE am_routine SET next_run_at = ?2, last_run_at = COALESCE(?3, last_run_at), updated_at = ?4 WHERE id = ?1",
            params![id, next_run_at, last_run_at, now()],
        )?;
        Ok(())
    }

    pub fn mark_routine_dispatched(&self, id: &str, ticket_id: &str, status: &str) -> Result<()> {
        let ts = now();
        self.conn.lock().unwrap().execute(
            "UPDATE am_routine SET last_run_at = ?2, last_ticket_id = ?3, last_status = ?4, updated_at = ?2 WHERE id = ?1",
            params![id, ts, ticket_id, status],
        )?;
        Ok(())
    }

    pub fn mark_routine_status(&self, id: &str, status: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE am_routine SET last_status = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, status, now()],
        )?;
        Ok(())
    }

    pub fn claim_routine_occurrence(
        &self,
        routine_id: &str,
        occurrence_id: &str,
        trigger_source: &str,
        chain_hop: i64,
        payload_summary: Option<&str>,
    ) -> Result<Option<crate::routines::RoutineRun>> {
        let id = new_id("rrun");
        let ts = now();
        let c = self.conn.lock().unwrap();
        let inserted = c.execute(
            "INSERT OR IGNORE INTO am_routine_run(
               id, routine_id, occurrence_id, trigger_source, chain_hop, status, payload_summary, started_at
             ) VALUES(?1,?2,?3,?4,?5,'pending',?6,?7)",
            params![id, routine_id, occurrence_id, trigger_source, chain_hop, payload_summary, ts],
        )?;
        if inserted == 0 {
            return Ok(None);
        }
        Ok(c.query_row(
            "SELECT id, routine_id, occurrence_id, trigger_source, session_id, ticket_id, chain_hop, status, payload_summary, error, started_at, finished_at
             FROM am_routine_run WHERE id = ?1",
            params![id],
            Self::routine_run_from_row,
        )
        .optional()?)
    }

    pub fn attach_routine_run_ticket(&self, run_id: &str, ticket_id: &str, session_id: Option<&str>) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE am_routine_run SET ticket_id = ?2, session_id = ?3, status = 'running' WHERE id = ?1",
            params![run_id, ticket_id, session_id],
        )?;
        Ok(())
    }

    pub fn finish_routine_run(&self, run_id: &str, status: &str, error: Option<&str>) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE am_routine_run SET status = ?2, error = ?3, finished_at = ?4 WHERE id = ?1",
            params![run_id, status, error, now()],
        )?;
        Ok(())
    }

    pub fn routine_run_by_ticket(&self, ticket_id: &str) -> Result<Option<crate::routines::RoutineRun>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(
            "SELECT id, routine_id, occurrence_id, trigger_source, session_id, ticket_id, chain_hop, status, payload_summary, error, started_at, finished_at
             FROM am_routine_run WHERE ticket_id = ?1 LIMIT 1",
            params![ticket_id],
            Self::routine_run_from_row,
        )
        .optional()?)
    }

    pub fn active_routine_runs(&self) -> Result<Vec<crate::routines::RoutineRun>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, routine_id, occurrence_id, trigger_source, session_id, ticket_id, chain_hop, status, payload_summary, error, started_at, finished_at
             FROM am_routine_run WHERE status IN ('pending', 'running') ORDER BY started_at ASC",
        )?;
        let rows = st.query_map([], Self::routine_run_from_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn list_routine_runs(&self, routine_id: Option<&str>, limit: usize) -> Result<Vec<crate::routines::RoutineRun>> {
        let c = self.conn.lock().unwrap();
        let lim = limit.clamp(1, 200) as i64;
        if let Some(rid) = routine_id {
            let mut st = c.prepare(
                "SELECT id, routine_id, occurrence_id, trigger_source, session_id, ticket_id, chain_hop, status, payload_summary, error, started_at, finished_at
                 FROM am_routine_run WHERE routine_id = ?1 ORDER BY started_at DESC LIMIT ?2",
            )?;
            let rows = st.query_map(params![rid, lim], Self::routine_run_from_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        } else {
            let mut st = c.prepare(
                "SELECT id, routine_id, occurrence_id, trigger_source, session_id, ticket_id, chain_hop, status, payload_summary, error, started_at, finished_at
                 FROM am_routine_run ORDER BY started_at DESC LIMIT ?1",
            )?;
            let rows = st.query_map(params![lim], Self::routine_run_from_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        }
    }

    // ---------- named browser profiles ----------

    pub fn seed_default_browser_profiles(&self) -> Result<()> {
        let count: i64 = self.conn.lock().unwrap().query_row("SELECT COUNT(*) FROM am_browser_profile", [], |r| r.get(0))?;
        if count > 0 {
            return Ok(());
        }
        let ts = now();
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT OR IGNORE INTO am_browser_profile(id, name, slug, mode, allowed_bots_json, created_at, updated_at)
             VALUES('bp_research', 'Research', 'research', 'cdp', '[\"*\"]', ?1, ?1)",
            params![ts],
        )?;
        c.execute(
            "INSERT OR IGNORE INTO am_browser_profile(id, name, slug, mode, allowed_bots_json, created_at, updated_at)
             VALUES('bp_work', 'Work & Logins', 'work-logins', 'stealth', '[]', ?1, ?1)",
            params![ts],
        )?;
        Ok(())
    }

    fn browser_profile_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<crate::browser::BrowserProfile> {
        let bots_raw: String = r.get(4)?;
        let allowed_bots: Vec<String> = serde_json::from_str(&bots_raw).unwrap_or_default();
        Ok(crate::browser::BrowserProfile {
            id: r.get(0)?,
            name: r.get(1)?,
            slug: r.get(2)?,
            mode: r.get(3)?,
            allowed_bots,
            created_at: r.get(5)?,
            updated_at: r.get(6)?,
        })
    }

    pub fn list_browser_profiles(&self) -> Result<Vec<crate::browser::BrowserProfile>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, name, slug, mode, allowed_bots_json, created_at, updated_at
             FROM am_browser_profile ORDER BY created_at ASC, name ASC",
        )?;
        let rows = st.query_map([], Self::browser_profile_from_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get_browser_profile(&self, id_or_name: &str) -> Result<Option<crate::browser::BrowserProfile>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(
            "SELECT id, name, slug, mode, allowed_bots_json, created_at, updated_at
             FROM am_browser_profile WHERE id = ?1 OR slug = ?1 OR lower(name) = lower(?1) LIMIT 1",
            params![id_or_name.trim()],
            Self::browser_profile_from_row,
        )
        .optional()?)
    }

    pub fn create_browser_profile(&self, payload: &Value) -> Result<crate::browser::BrowserProfile> {
        let name = payload["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow::anyhow!("profile name is required"))?;
        let base = slugify_name(name);
        let mut slug = base.clone();
        {
            let c = self.conn.lock().unwrap();
            let mut n = 2;
            while c.query_row("SELECT 1 FROM am_browser_profile WHERE slug = ?1", params![slug], |_| Ok(())).optional()?.is_some() {
                slug = format!("{base}-{n}");
                n += 1;
            }
        }
        let mode = payload["mode"].as_str().filter(|s| matches!(*s, "cdp" | "stealth")).unwrap_or("cdp");
        let allowed_bots: Vec<String> = payload
            .get("allowedBots")
            .or_else(|| payload.get("allowed_bots"))
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let id = format!("bp_{}", slug.replace('-', "_"));
        let ts = now();
        self.conn.lock().unwrap().execute(
            "INSERT INTO am_browser_profile(id, name, slug, mode, allowed_bots_json, created_at, updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?6)",
            params![id, name, slug, mode, serde_json::to_string(&allowed_bots)?, ts],
        )?;
        self.get_browser_profile(&id)?.ok_or_else(|| anyhow::anyhow!("browser profile vanished"))
    }

    pub fn update_browser_profile(&self, id: &str, patch: &Value) -> Result<crate::browser::BrowserProfile> {
        let cur = self.get_browser_profile(id)?.ok_or_else(|| anyhow::anyhow!("unknown browser profile '{id}'"))?;
        let name = patch["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&cur.name).to_string();
        let mode = patch["mode"].as_str().filter(|s| matches!(*s, "cdp" | "stealth")).unwrap_or(&cur.mode).to_string();
        let allowed_bots: Vec<String> = patch
            .get("allowedBots")
            .or_else(|| patch.get("allowed_bots"))
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or(cur.allowed_bots);
        self.conn.lock().unwrap().execute(
            "UPDATE am_browser_profile SET name = ?2, mode = ?3, allowed_bots_json = ?4, updated_at = ?5 WHERE id = ?1",
            params![cur.id, name, mode, serde_json::to_string(&allowed_bots)?, now()],
        )?;
        self.get_browser_profile(&cur.id)?.ok_or_else(|| anyhow::anyhow!("browser profile vanished"))
    }

    pub fn delete_browser_profile(&self, id: &str) -> Result<bool> {
        let cur = self.get_browser_profile(id)?;
        let n = self.conn.lock().unwrap().execute("DELETE FROM am_browser_profile WHERE id = ?1", params![id])?;
        if let Some(p) = cur {
            let _ = std::fs::remove_dir_all(crate::browser::profile_dir(&p.slug));
        }
        Ok(n > 0)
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

    pub fn find_session_by_topic(&self, room: &str, title_or_topic: &str) -> Result<Option<String>> {
        let want = topic_key(title_or_topic);
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT id, title, topic FROM sessions WHERE room_id = ?1 ORDER BY started_at DESC")?;
        let mut rows = st.query(params![room])?;
        while let Some(r) = rows.next()? {
            let sid: String = r.get(0)?;
            let title: String = r.get(1)?;
            let topic: Option<String> = r.get(2)?;
            if title.eq_ignore_ascii_case(title_or_topic.trim())
                || (!want.is_empty() && topic.as_deref() == Some(want.as_str()))
            {
                return Ok(Some(sid));
            }
        }
        Ok(None)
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
        c.execute(
            "UPDATE rooms SET workspace_path = ?2 WHERE id = ?1 AND (workspace_path IS NULL OR workspace_path = '')",
            params![room, path],
        )?;
        Ok(())
    }

    /// A new, empty product room with a name (no folder yet). Returns its id.
    pub fn create_room(&self, title: &str) -> Result<String> {
        self.create_room_with_workspace(title, None)
    }

    /// Create a product room optionally bound to a workspace folder (always `allow_edits = 0`).
    /// When `workspace_path` is a shared multi-product root (like `monorepo`), `rooms.workspace_path`
    /// is stored directly without clobbering `room_folders` mappings owned by other products.
    pub fn create_room_with_workspace(&self, title: &str, workspace_path: Option<&str>) -> Result<String> {
        let t = clean_title(title).ok_or_else(|| anyhow::anyhow!("a room needs a name"))?;
        if self.find_room(&t)?.is_some() {
            anyhow::bail!("a room called '{t}' already exists");
        }
        let id = format!("{}-{}", slugify_name(&t), &new_id("r")[2..8]);
        let ws = workspace_path.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("");
        let branch = if !ws.is_empty() {
            let (b, _) = crate::context::capture_git(Path::new(ws));
            b
        } else {
            String::new()
        };
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO rooms(id, title, kind, workspace_path, branch, updated_at, allow_edits) VALUES(?1, ?2, 'group', ?3, ?4, ?5, 0)",
            params![id, t, ws, branch, now()],
        )?;
        if !ws.is_empty() {
            c.execute("INSERT OR IGNORE INTO room_folders(path, room_id) VALUES(?1, ?2)", params![ws, id])?;
        }
        Ok(id)
    }

    /// Attach a workspace folder to an existing room if it currently has none (`no git`).
    pub fn attach_workspace_if_empty(&self, room_id: &str, workspace_path: &str) -> Result<bool> {
        let ws = workspace_path.trim();
        if ws.is_empty() {
            return Ok(false);
        }
        let (branch, _) = crate::context::capture_git(Path::new(ws));
        let c = self.conn.lock().unwrap();
        let n = c.execute(
            "UPDATE rooms SET workspace_path = ?2, branch = CASE WHEN COALESCE(branch, '') = '' THEN ?3 ELSE branch END, updated_at = ?4
             WHERE id = ?1 AND COALESCE(workspace_path, '') = ''",
            params![room_id, ws, branch, now()],
        )?;
        if n > 0 {
            let _ = c.execute("INSERT OR IGNORE INTO room_folders(path, room_id) VALUES(?1, ?2)", params![ws, room_id]);
        }
        Ok(n > 0)
    }

    /// Move a single thread/session into `into_room`. Returns `(session_title, from_room, into_room)`.
    pub fn move_session(&self, session_id: &str, into_room: &str) -> Result<(String, String, String)> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        let row: Option<(String, String)> = tx
            .query_row("SELECT title, room_id FROM sessions WHERE id = ?1", params![session_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((title, from_room)) = row else {
            anyhow::bail!("unknown session '{session_id}'");
        };
        if tx.query_row("SELECT 1 FROM rooms WHERE id = ?1", params![into_room], |r| r.get::<_, i64>(0)).optional()?.is_none() {
            anyhow::bail!("unknown room '{into_room}'");
        }
        if from_room == into_room {
            return Ok((title, from_room, into_room.to_string()));
        }
        for table in ["messages", "tickets", "notices", "am_result", "am_decision", "am_thread_fact", "am_thread_cards", "am_plan"] {
            tx.execute(&format!("UPDATE {table} SET room_id = ?2 WHERE session_id = ?1"), params![session_id, into_room])?;
        }
        tx.execute("UPDATE sessions SET room_id = ?2 WHERE id = ?1", params![session_id, into_room])?;
        tx.execute("UPDATE am_note SET to_room = ?2 WHERE to_session = ?1", params![session_id, into_room])?;
        tx.execute("UPDATE am_note SET from_room = ?2 WHERE from_session = ?1", params![session_id, into_room])?;
        tx.execute("UPDATE am_agent_memory SET room_id = ?2 WHERE session_id = ?1 AND scope != 'global'", params![session_id, into_room])?;
        tx.execute(
            "INSERT OR IGNORE INTO room_members(room_id, provider_id)
             SELECT ?2, sender FROM messages WHERE session_id = ?1 AND sender != 'user'
             UNION
             SELECT ?2, recipient FROM tickets WHERE session_id = ?1 AND recipient != 'user'",
            params![session_id, into_room],
        )?;
        tx.execute("UPDATE rooms SET updated_at = ?2 WHERE id = ?1", params![into_room, now()])?;
        tx.commit()?;
        Ok((title, from_room, into_room.to_string()))
    }

    /// True when a remote bot is allowed to rename `room_id`: never `Inbox`, the bot is a member,
    /// and every ticket/message session in that room involves the bot (no unrelated human/local rooms).
    pub fn remote_can_rename_room(&self, room_id: &str, agent: &str) -> Result<bool> {
        let c = self.conn.lock().unwrap();
        let title: Option<String> = c
            .query_row("SELECT title FROM rooms WHERE id = ?1", params![room_id], |r| r.get(0))
            .optional()?;
        let Some(title) = title else {
            return Ok(false);
        };
        if title.eq_ignore_ascii_case("Inbox") {
            return Ok(false);
        }
        let is_member = c
            .query_row("SELECT 1 FROM room_members WHERE room_id = ?1 AND provider_id = ?2", params![room_id, agent], |r| r.get::<_, i64>(0))
            .optional()?
            .is_some();
        let took_part_any = c
            .query_row("SELECT 1 FROM messages WHERE room_id = ?1 AND (sender = ?2 OR recipient = ?2) LIMIT 1", params![room_id, agent], |r| r.get::<_, i64>(0))
            .optional()?
            .is_some()
            || c.query_row("SELECT 1 FROM tickets WHERE room_id = ?1 AND (sender = ?2 OR recipient = ?2) LIMIT 1", params![room_id, agent], |r| r.get::<_, i64>(0))
                .optional()?
                .is_some();
        if !is_member && !took_part_any {
            return Ok(false);
        }
        let foreign_session = c
            .query_row(
                "SELECT 1 FROM sessions s WHERE s.room_id = ?1
                 AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.session_id = s.id AND (m.sender = ?2 OR m.recipient = ?2))
                 AND NOT EXISTS (SELECT 1 FROM tickets t WHERE t.session_id = s.id AND (t.sender = ?2 OR t.recipient = ?2))
                 LIMIT 1",
                params![room_id, agent],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .is_some();
        Ok(!foreign_session)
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
        for table in ["sessions", "messages", "tickets", "notices", "am_result", "am_decision", "am_pending", "am_thread_fact", "am_thread_cards", "am_plan"] {
            tx.execute(&format!("UPDATE {table} SET room_id = ?2 WHERE room_id = ?1"), params![from, into])?;
        }
        tx.execute("UPDATE am_note SET to_room = ?2 WHERE to_room = ?1", params![from, into])?;
        tx.execute("UPDATE am_note SET from_room = ?2 WHERE from_room = ?1", params![from, into])?;
        tx.execute("UPDATE am_agent_memory SET room_id = ?2 WHERE room_id = ?1 AND scope != 'global'", params![from, into])?;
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
        tx.execute("DELETE FROM am_participant_cursor WHERE session_id IN (SELECT id FROM sessions WHERE room_id = ?1)", params![room])?;
        tx.execute("DELETE FROM am_approval WHERE session_id IN (SELECT id FROM sessions WHERE room_id = ?1)", params![room])?;
        // What hangs off the room's tickets (runs, outbox effects) goes with them.
        for table in ["am_run", "am_effect"] {
            tx.execute(&format!("DELETE FROM {table} WHERE ticket_id IN (SELECT id FROM tickets WHERE room_id = ?1)"), params![room])?;
        }
        for table in ["am_result", "am_decision", "am_pending", "am_thread_fact", "am_job", "am_agent_memory", "am_plan", "messages", "tickets", "notices", "attachments", "embeddings", "summaries", "briefs", "context", "room_members", "room_folders", "route_log", "sessions"] {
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
        let key = if agent.starts_with("grok:") {
            format!("bot.{agent}.since")
        } else {
            format!("profile.{agent}.since")
        };
        Ok(match self.setting(&key)? {
            Some(s) => s,
            None if agent.contains(':') => "~".to_string(),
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
        self.add_message_with_model(session, room, sender, recipient, kind, text, code, ticket, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_message_with_model(
        &self,
        session: &str,
        room: &str,
        sender: &str,
        recipient: Option<&str>,
        kind: &str,
        text: &str,
        code: Option<&str>,
        ticket: Option<&str>,
        model: Option<&str>,
    ) -> Result<Value> {
        self.add_message_with_meta(session, room, sender, recipient, kind, text, code, ticket, model, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_message_with_meta(
        &self,
        session: &str,
        room: &str,
        sender: &str,
        recipient: Option<&str>,
        kind: &str,
        text: &str,
        code: Option<&str>,
        ticket: Option<&str>,
        model: Option<&str>,
        fallback_meta: Option<&Value>,
    ) -> Result<Value> {
        let id = new_id("m");
        let ts = now();
        let m = model.map(str::trim).filter(|s| !s.is_empty());
        let fm_str = fallback_meta.filter(|v| !v.is_null()).map(|v| v.to_string());
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO messages(id, session_id, room_id, sender, recipient, kind, text, code, ticket_id, model, fallback_meta, created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![id, session, room, sender, recipient, kind, text, code, ticket, m, fm_str, ts],
        )?;
        c.execute("UPDATE rooms SET updated_at = ?2 WHERE id = ?1", params![room, ts])?;
        let mut obj = json!({"id": id, "sessionId": session, "roomId": room, "sender": sender, "recipient": recipient,
                  "type": kind, "text": text, "codeBlock": code, "ticketId": ticket, "model": m, "createdAt": ts});
        if let Some(fm) = fallback_meta.filter(|v| !v.is_null()) {
            obj["fallbackMeta"] = fm.clone();
        }
        Ok(obj)
    }

    pub fn messages(&self, session: &str) -> Result<Vec<Value>> {
        let ui_by_msg = self.get_ui_states_for_session(session).unwrap_or_default();
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, sender, recipient, kind, text, code, ticket_id, model, fallback_meta, created_at FROM messages WHERE session_id = ?1 ORDER BY created_at, rowid",
        )?;
        let rows = st.query_map(params![session], |r| {
            let id: String = r.get(0)?;
            let ui_states = ui_by_msg.get(&id).cloned();
            let fm_raw: Option<String> = r.get(8)?;
            let mut obj = json!({"id": id, "sender": r.get::<_, String>(1)?,
                      "recipient": r.get::<_, Option<String>>(2)?, "type": r.get::<_, String>(3)?,
                      "text": r.get::<_, String>(4)?, "codeBlock": r.get::<_, Option<String>>(5)?,
                      "ticketId": r.get::<_, Option<String>>(6)?, "model": r.get::<_, Option<String>>(7)?,
                      "createdAt": r.get::<_, String>(9)?});
            if let Some(fm) = fm_raw.and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
                obj["fallbackMeta"] = fm;
            }
            if let Some(u) = ui_states {
                obj["uiStates"] = u;
            }
            Ok(obj)
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn save_ui_state(
        &self,
        message_id: &str,
        block_index: i64,
        form_state: &Value,
        status: &str,
        action_ticket_id: Option<&str>,
        result_note: Option<&str>,
    ) -> Result<Value> {
        if !matches!(status, "idle" | "submitting" | "submitted" | "rejected" | "error") {
            anyhow::bail!("invalid ui state status '{status}'");
        }
        let ts = now();
        let fs_str = if form_state.is_object() { form_state.to_string() } else { "{}".to_string() };
        self.conn.lock().unwrap().execute(
            "INSERT INTO am_ui_state(message_id, block_index, form_state, status, action_ticket_id, result_note, updated_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(message_id, block_index) DO UPDATE SET
               form_state = excluded.form_state,
               status = excluded.status,
               action_ticket_id = COALESCE(excluded.action_ticket_id, am_ui_state.action_ticket_id),
               result_note = COALESCE(excluded.result_note, am_ui_state.result_note),
               updated_at = excluded.updated_at",
            params![message_id, block_index, fs_str, status, action_ticket_id, result_note, ts],
        )?;
        Ok(json!({
            "messageId": message_id,
            "blockIndex": block_index,
            "formState": serde_json::from_str::<Value>(&fs_str).unwrap_or_else(|_| json!({})),
            "status": status,
            "actionTicketId": action_ticket_id,
            "resultNote": result_note,
            "updatedAt": ts,
        }))
    }

    pub fn get_ui_states_for_session(&self, session: &str) -> Result<std::collections::HashMap<String, Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT u.message_id, u.block_index, u.form_state, u.status, u.action_ticket_id, u.result_note, u.updated_at
             FROM am_ui_state u
             JOIN messages m ON m.id = u.message_id
             WHERE m.session_id = ?1",
        )?;
        let rows = st.query_map(params![session], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        let mut map: std::collections::HashMap<String, serde_json::Map<String, Value>> = std::collections::HashMap::new();
        for row in rows {
            let (mid, idx, fs_raw, status, tid, note, updated_at) = row?;
            let form_state = serde_json::from_str::<Value>(&fs_raw).unwrap_or_else(|_| json!({}));
            let entry = json!({
                "formState": form_state,
                "status": status,
                "actionTicketId": tid,
                "resultNote": note,
                "updatedAt": updated_at,
            });
            map.entry(mid).or_default().insert(idx.to_string(), entry);
        }
        Ok(map.into_iter().map(|(k, v)| (k, Value::Object(v))).collect())
    }

    /// Update any `am_ui_state` rows linked to `ticket_id` when that ticket settles.
    pub fn settle_ui_state_for_ticket(&self, ticket_id: &str, ticket_status: &str, note: Option<&str>) -> Result<Vec<(String, i64, String)>> {
        let new_ui_status = if ticket_status == "answered" { "submitted" } else { "error" };
        let ts = now();
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT message_id, block_index FROM am_ui_state WHERE action_ticket_id = ?1")?;
        let hits: Vec<(String, i64)> = st
            .query_map(params![ticket_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        drop(st);
        if hits.is_empty() {
            return Ok(vec![]);
        }
        c.execute(
            "UPDATE am_ui_state SET status = ?2, result_note = COALESCE(?3, result_note), updated_at = ?4 WHERE action_ticket_id = ?1",
            params![ticket_id, new_ui_status, note, ts],
        )?;
        Ok(hits.into_iter().map(|(m, i)| (m, i, new_ui_status.to_string())).collect())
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
                    COALESCE(read_only, 0), COALESCE(approved, 0), job_id, model, COALESCE(plan_mode, 0)
             FROM tickets WHERE id = ?1",
            params![id],
            |r| {
                Ok(json!({"id": r.get::<_, String>(0)?, "sessionId": r.get::<_, String>(1)?,
                    "roomId": r.get::<_, String>(2)?, "from": r.get::<_, String>(3)?,
                    "to": r.get::<_, String>(4)?, "question": r.get::<_, String>(5)?,
                    "status": r.get::<_, String>(6)?, "hop": r.get::<_, i64>(7)?,
                    "then": r.get::<_, Option<String>>(8)?, "answer": r.get::<_, Option<String>>(9)?,
                    "createdAt": r.get::<_, String>(10)?, "answeredAt": r.get::<_, Option<String>>(11)?,
                    "readOnly": r.get::<_, i64>(12)? != 0,
                    "approved": r.get::<_, i64>(13)? != 0,
                    "jobId": r.get::<_, Option<String>>(14)?,
                    "model": r.get::<_, Option<String>>(15)?,
                    "planMode": r.get::<_, i64>(16)? != 0}))
            },
        )
        .optional()?)
    }

    pub fn set_ticket_plan_mode(&self, id: &str, plan_mode: bool) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE tickets SET plan_mode = ?2 WHERE id = ?1",
            params![id, plan_mode as i64],
        )?;
        Ok(())
    }

    pub fn set_ticket_model(&self, id: &str, model: Option<&str>) -> Result<()> {
        let m = model.map(str::trim).filter(|s| !s.is_empty());
        self.conn.lock().unwrap().execute(
            "UPDATE tickets SET model = ?2 WHERE id = ?1",
            params![id, m],
        )?;
        Ok(())
    }

    pub fn set_ticket_approved(&self, id: &str, approved: bool) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE tickets SET approved = ?2, read_only = CASE WHEN ?2 = 1 THEN 0 ELSE read_only END WHERE id = ?1",
            params![id, approved as i64],
        )?;
        Ok(())
    }

    pub fn set_ticket_job(&self, id: &str, job_id: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("UPDATE tickets SET job_id = ?2 WHERE id = ?1", params![id, job_id])?;
        Ok(())
    }

    // ---------- plan -> approve -> worktree gate ----------

    pub fn approval(&self, session_id: &str) -> Result<Option<Value>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(
            "SELECT session_id, state, plan_hash, approved_ticket, worktree_path, approved_by, approved_at, updated_at
             FROM am_approval WHERE session_id = ?1",
            params![session_id],
            |r| {
                Ok(json!({
                    "sessionId": r.get::<_, String>(0)?,
                    "state": r.get::<_, String>(1)?,
                    "planHash": r.get::<_, Option<String>>(2)?,
                    "approvedTicket": r.get::<_, Option<String>>(3)?,
                    "worktreePath": r.get::<_, Option<String>>(4)?,
                    "approvedBy": r.get::<_, Option<String>>(5)?,
                    "approvedAt": r.get::<_, Option<String>>(6)?,
                    "updatedAt": r.get::<_, String>(7)?,
                }))
            },
        )
        .optional()?)
    }

    pub fn set_approval(
        &self,
        session_id: &str,
        state: &str,
        plan_hash: Option<&str>,
        approved_ticket: Option<&str>,
        worktree_path: Option<&str>,
        approved_by: Option<&str>,
    ) -> Result<()> {
        let ts = now();
        let approved_at = matches!(state, "approved_worktree" | "approved_inplace").then(|| ts.clone());
        let wt = if state == "approved_inplace" { None } else { worktree_path };
        self.conn.lock().unwrap().execute(
            "INSERT INTO am_approval(session_id, state, plan_hash, approved_ticket, worktree_path, approved_by, approved_at, updated_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(session_id) DO UPDATE SET
               state = excluded.state,
               plan_hash = COALESCE(excluded.plan_hash, am_approval.plan_hash),
               approved_ticket = COALESCE(excluded.approved_ticket, am_approval.approved_ticket),
               worktree_path = CASE WHEN excluded.state IN ('approved_inplace', 'plan_only') THEN NULL ELSE COALESCE(excluded.worktree_path, am_approval.worktree_path) END,
               approved_by = COALESCE(excluded.approved_by, am_approval.approved_by),
               approved_at = COALESCE(excluded.approved_at, am_approval.approved_at),
               updated_at = excluded.updated_at",
            params![session_id, state, plan_hash, approved_ticket, wt, approved_by, approved_at, ts],
        )?;
        Ok(())
    }

    pub fn revert_approval_to_plan(&self, session_id: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE am_approval SET state = 'plan_only', approved_ticket = NULL, worktree_path = NULL, updated_at = ?2 WHERE session_id = ?1",
            params![session_id, now()],
        )?;
        Ok(())
    }

    // ---------- thread plans (.plan.md + checklist + executor config) ----------

    #[allow(clippy::too_many_arguments)]
    pub fn save_plan(
        &self,
        session_id: &str,
        title: &str,
        overview: &str,
        body_md: &str,
        agent: Option<&str>,
        model: Option<&str>,
        reasoning_effort: Option<&str>,
        params_val: Option<&Value>,
        goals: &[String],
        todos: &[crate::plans::PlanTodo],
        questions: &[crate::plans::PlanQuestion],
        created_by: &str,
        active_ticket_id: Option<&str>,
    ) -> Result<Value> {
        let title_clean = clean_title(title).unwrap_or_else(|| "Execution Plan".to_string());
        let room_id = self
            .session_room(session_id)?
            .ok_or_else(|| anyhow::anyhow!("unknown session '{session_id}'"))?;
        let id = new_id("plan");
        let base_slug = crate::plans::slugify_title(&title_clean);
        let slug = format!("{base_slug}_{}", &id[id.len().saturating_sub(6)..]);
        let path = crate::plans::plans_dir(session_id).join(format!("{slug}.plan.md"));
        let ts = now();
        let params_json = params_val
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let norm_qs = crate::plans::normalize_questions(questions.to_vec());
        let has_pending_q = norm_qs.iter().any(|q| q.status == "pending");
        let init_status = if has_pending_q {
            "needs_clarification"
        } else if !todos.is_empty() || !goals.is_empty() {
            "ready"
        } else {
            "draft"
        };
        let goals_s = serde_json::to_string(goals)?;
        let todos_s = serde_json::to_string(todos)?;
        let questions_s = serde_json::to_string(&norm_qs)?;
        let params_s = serde_json::to_string(&params_json)?;

        self.conn.lock().unwrap().execute(
            "INSERT INTO am_plan(id, session_id, room_id, slug, title, overview, body_md, file_path, agent, model, reasoning_effort, params_json, goals_json, todos_json, questions_json, status, created_by, active_ticket_id, created_at, updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?19)",
            params![
                id,
                session_id,
                room_id,
                slug,
                title_clean,
                overview.trim(),
                body_md,
                path.to_string_lossy().to_string(),
                agent.map(str::trim).filter(|s| !s.is_empty()),
                model.map(str::trim).filter(|s| !s.is_empty()),
                reasoning_effort.map(str::trim).filter(|s| !s.is_empty()),
                params_s,
                goals_s,
                todos_s,
                questions_s,
                init_status,
                created_by,
                active_ticket_id,
                ts
            ],
        )?;
        let plan = self.get_plan(&id)?.ok_or_else(|| anyhow::anyhow!("saved plan vanished"))?;
        let _ = crate::plans::write_plan_file(&path, &plan);
        Ok(plan)
    }

    pub fn get_plan(&self, plan_id: &str) -> Result<Option<Value>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(
            "SELECT id, session_id, room_id, slug, title, overview, body_md, file_path, agent, model, reasoning_effort, params_json, goals_json, todos_json, COALESCE(questions_json, '[]'), status, created_by, active_ticket_id, created_at, updated_at
             FROM am_plan WHERE id = ?1",
            params![plan_id],
            |r| {
                let params_v: Value = serde_json::from_str(&r.get::<_, String>(11)?).unwrap_or_else(|_| json!({}));
                let goals_v: Value = serde_json::from_str(&r.get::<_, String>(12)?).unwrap_or_else(|_| json!([]));
                let todos_v: Value = serde_json::from_str(&r.get::<_, String>(13)?).unwrap_or_else(|_| json!([]));
                let questions_v: Value = serde_json::from_str(&r.get::<_, String>(14)?).unwrap_or_else(|_| json!([]));
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "sessionId": r.get::<_, String>(1)?,
                    "roomId": r.get::<_, String>(2)?,
                    "slug": r.get::<_, String>(3)?,
                    "title": r.get::<_, String>(4)?,
                    "overview": r.get::<_, String>(5)?,
                    "bodyMd": r.get::<_, String>(6)?,
                    "filePath": r.get::<_, String>(7)?,
                    "agent": r.get::<_, Option<String>>(8)?,
                    "model": r.get::<_, Option<String>>(9)?,
                    "reasoningEffort": r.get::<_, Option<String>>(10)?,
                    "params": params_v,
                    "goals": goals_v,
                    "todos": todos_v,
                    "questions": questions_v,
                    "status": r.get::<_, String>(15)?,
                    "createdBy": r.get::<_, String>(16)?,
                    "activeTicketId": r.get::<_, Option<String>>(17)?,
                    "createdAt": r.get::<_, String>(18)?,
                    "updatedAt": r.get::<_, String>(19)?,
                }))
            },
        )
        .optional()?)
    }

    pub fn list_plans(&self, session_id: &str) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, session_id, room_id, slug, title, overview, body_md, file_path, agent, model, reasoning_effort, params_json, goals_json, todos_json, COALESCE(questions_json, '[]'), status, created_by, active_ticket_id, created_at, updated_at
             FROM am_plan WHERE session_id = ?1 ORDER BY updated_at DESC",
        )?;
        let rows = st
            .query_map(params![session_id], |r| {
                let params_v: Value = serde_json::from_str(&r.get::<_, String>(11)?).unwrap_or_else(|_| json!({}));
                let goals_v: Value = serde_json::from_str(&r.get::<_, String>(12)?).unwrap_or_else(|_| json!([]));
                let todos_v: Value = serde_json::from_str(&r.get::<_, String>(13)?).unwrap_or_else(|_| json!([]));
                let questions_v: Value = serde_json::from_str(&r.get::<_, String>(14)?).unwrap_or_else(|_| json!([]));
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "sessionId": r.get::<_, String>(1)?,
                    "roomId": r.get::<_, String>(2)?,
                    "slug": r.get::<_, String>(3)?,
                    "title": r.get::<_, String>(4)?,
                    "overview": r.get::<_, String>(5)?,
                    "bodyMd": r.get::<_, String>(6)?,
                    "filePath": r.get::<_, String>(7)?,
                    "agent": r.get::<_, Option<String>>(8)?,
                    "model": r.get::<_, Option<String>>(9)?,
                    "reasoningEffort": r.get::<_, Option<String>>(10)?,
                    "params": params_v,
                    "goals": goals_v,
                    "todos": todos_v,
                    "questions": questions_v,
                    "status": r.get::<_, String>(15)?,
                    "createdBy": r.get::<_, String>(16)?,
                    "activeTicketId": r.get::<_, Option<String>>(17)?,
                    "createdAt": r.get::<_, String>(18)?,
                    "updatedAt": r.get::<_, String>(19)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn update_plan(&self, plan_id: &str, patch: &Value) -> Result<Value> {
        let cur = self
            .get_plan(plan_id)?
            .ok_or_else(|| anyhow::anyhow!("unknown plan '{plan_id}'"))?;
        let title = patch["title"]
            .as_str()
            .and_then(clean_title)
            .unwrap_or_else(|| cur["title"].as_str().unwrap_or("Execution Plan").to_string());
        let overview = patch["overview"]
            .as_str()
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| cur["overview"].as_str().unwrap_or("").to_string());
        let body_md = patch["bodyMd"]
            .as_str()
            .or_else(|| patch["body_md"].as_str())
            .map(String::from)
            .unwrap_or_else(|| cur["bodyMd"].as_str().unwrap_or("").to_string());
        let agent = if patch.get("agent").is_some() {
            patch["agent"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
        } else {
            cur["agent"].as_str().map(String::from)
        };
        let model = if patch.get("model").is_some() {
            patch["model"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
        } else {
            cur["model"].as_str().map(String::from)
        };
        let reasoning_effort = if patch.get("reasoningEffort").is_some() || patch.get("reasoning_effort").is_some() {
            patch["reasoningEffort"]
                .as_str()
                .or_else(|| patch["reasoning_effort"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        } else {
            cur["reasoningEffort"].as_str().map(String::from)
        };
        let params_v = if patch["params"].is_object() {
            patch["params"].clone()
        } else {
            cur["params"].clone()
        };
        let goals_v = if patch["goals"].is_array() {
            patch["goals"].clone()
        } else {
            cur["goals"].clone()
        };
        let mut todos: Vec<crate::plans::PlanTodo> = if patch["todos"].is_array() {
            serde_json::from_value(patch["todos"].clone()).unwrap_or_default()
        } else {
            serde_json::from_value(cur["todos"].clone()).unwrap_or_default()
        };
        if let Some(updates) = patch["todoStatus"]
            .as_array()
            .or_else(|| patch["todo_status"].as_array())
        {
            for u in updates {
                if let (Some(id), Some(st)) = (u["id"].as_str(), u["status"].as_str()) {
                    if let Some(item) = todos.iter_mut().find(|t| t.id == id) {
                        item.status = st.to_string();
                    }
                }
            }
        }
        let mut questions: Vec<crate::plans::PlanQuestion> = if patch["questions"].is_array() {
            crate::plans::normalize_questions(
                serde_json::from_value(patch["questions"].clone()).unwrap_or_default(),
            )
        } else {
            serde_json::from_value(cur["questions"].clone()).unwrap_or_default()
        };
        if let Some(ans_arr) = patch["questionAnswers"]
            .as_array()
            .or_else(|| patch["question_answers"].as_array())
        {
            for a in ans_arr {
                let qid = a["id"].as_str().unwrap_or("");
                if let Some(q) = questions.iter_mut().find(|x| x.id == qid) {
                    if a["skipped"].as_bool() == Some(true) || a["status"].as_str() == Some("skipped") {
                        q.status = "skipped".into();
                        q.answer = Some("__skipped__".into());
                    } else if let Some(ans) = a["answer"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        q.status = "answered".into();
                        q.answer = Some(ans.to_string());
                        q.custom_text = a["customText"]
                            .as_str()
                            .or_else(|| a["custom_text"].as_str())
                            .map(String::from);
                    }
                }
            }
        }
        let has_pending_q = questions.iter().any(|q| q.status == "pending");
        let requested_status = patch["status"]
            .as_str()
            .map(str::trim)
            .filter(|s| matches!(*s, "needs_clarification" | "ready" | "draft" | "approved" | "executing" | "completed" | "failed"));
        let cur_status = cur["status"].as_str().unwrap_or("draft");
        let status = if has_pending_q {
            "needs_clarification".to_string()
        } else if let Some(rs) = requested_status {
            rs.to_string()
        } else if cur_status == "needs_clarification" {
            "ready".to_string()
        } else {
            cur_status.to_string()
        };
        let active_ticket_id = if patch.get("activeTicketId").is_some() || patch.get("active_ticket_id").is_some() {
            patch["activeTicketId"]
                .as_str()
                .or_else(|| patch["active_ticket_id"].as_str())
                .map(String::from)
        } else {
            cur["activeTicketId"].as_str().map(String::from)
        };
        let ts = now();
        self.conn.lock().unwrap().execute(
            "UPDATE am_plan
             SET title = ?2, overview = ?3, body_md = ?4, agent = ?5, model = ?6, reasoning_effort = ?7,
                 params_json = ?8, goals_json = ?9, todos_json = ?10, questions_json = ?11, status = ?12, active_ticket_id = ?13, updated_at = ?14
             WHERE id = ?1",
            params![
                plan_id,
                title,
                overview,
                body_md,
                agent,
                model,
                reasoning_effort,
                serde_json::to_string(&params_v)?,
                serde_json::to_string(&goals_v)?,
                serde_json::to_string(&todos)?,
                serde_json::to_string(&questions)?,
                status,
                active_ticket_id,
                ts,
            ],
        )?;
        let next = self.get_plan(plan_id)?.ok_or_else(|| anyhow::anyhow!("updated plan vanished"))?;
        if let Some(fp) = next["filePath"].as_str() {
            let _ = crate::plans::write_plan_file(Path::new(fp), &next);
        }
        Ok(next)
    }

    pub fn delete_plan(&self, plan_id: &str) -> Result<bool> {
        let cur = self.get_plan(plan_id)?;
        let n = self.conn.lock().unwrap().execute("DELETE FROM am_plan WHERE id = ?1", params![plan_id])?;
        if n > 0 {
            if let Some(fp) = cur.as_ref().and_then(|p| p["filePath"].as_str()) {
                let _ = std::fs::remove_file(fp);
            }
        }
        Ok(n > 0)
    }

    pub fn plan_exists_for_ticket(&self, ticket_id: &str) -> Result<bool> {
        let n: i64 = self.conn.lock().unwrap().query_row(
            "SELECT COUNT(*) FROM am_plan WHERE active_ticket_id = ?1",
            params![ticket_id],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    pub fn plans_for_ticket(&self, ticket_id: &str) -> Result<Vec<Value>> {
        let ids: Vec<String> = {
            let c = self.conn.lock().unwrap();
            let mut stmt = c.prepare("SELECT id FROM am_plan WHERE active_ticket_id = ?1 ORDER BY updated_at DESC")?;
            let rows = stmt.query_map(params![ticket_id], |r| r.get::<_, String>(0))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(p) = self.get_plan(&id)? {
                out.push(p);
            }
        }
        Ok(out)
    }

    pub fn session_has_bot(&self, session_id: &str) -> Result<bool> {
        let n: i64 = self.conn.lock().unwrap().query_row(
            "SELECT COUNT(*) FROM messages WHERE session_id = ?1 AND (sender = 'grok' OR sender LIKE 'grok:%' OR recipient = 'grok' OR recipient LIKE 'grok:%')",
            params![session_id],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    // ---------- durable thread facts & active native threads ----------

    /// Record a durable extracted fact (`decision`, `plan`, `artifact`, `blocker`, `result`) for a
    /// thread, skipping consecutive duplicates of the same `(session_id, kind, content)`.
    pub fn record_thread_fact(&self, session_id: &str, room_id: &str, kind: &str, content: &str, git_head: Option<&str>) -> Result<()> {
        let clean = crate::memory::clip(content.trim(), 500);
        if clean.is_empty() {
            return Ok(());
        }
        let c = self.conn.lock().unwrap();
        let last: Option<String> = c
            .query_row(
                "SELECT content FROM am_thread_fact WHERE session_id = ?1 AND kind = ?2 ORDER BY id DESC LIMIT 1",
                params![session_id, kind],
                |r| r.get(0),
            )
            .optional()?;
        if last.as_deref() == Some(clean.as_str()) {
            return Ok(());
        }
        c.execute(
            "INSERT INTO am_thread_fact(session_id, room_id, kind, content, git_head, created_at) VALUES(?1,?2,?3,?4,?5,?6)",
            params![session_id, room_id, kind, clean, git_head, now()],
        )?;
        Ok(())
    }

    /// Most recent extracted durable facts for `session_id`, newest first.
    pub fn thread_facts(&self, session_id: &str, limit: usize) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, kind, content, git_head, created_at FROM am_thread_fact WHERE session_id = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = st
            .query_map(params![session_id, limit as i64], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "kind": r.get::<_, String>(1)?,
                    "content": r.get::<_, String>(2)?,
                    "gitHead": r.get::<_, Option<String>>(3)?,
                    "createdAt": r.get::<_, String>(4)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Most recent extracted durable facts across all sessions, newest first (for Settings UI).
    pub fn recent_thread_facts(&self, limit: usize) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT f.id, f.session_id, s.title, f.room_id, r.title, f.kind, f.content, f.git_head, f.created_at
             FROM am_thread_fact f
             LEFT JOIN sessions s ON s.id = f.session_id
             LEFT JOIN rooms r ON r.id = f.room_id
             ORDER BY f.id DESC LIMIT ?1",
        )?;
        let rows = st
            .query_map(params![limit as i64], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "sessionId": r.get::<_, String>(1)?,
                    "thread": r.get::<_, Option<String>>(2)?,
                    "roomId": r.get::<_, String>(3)?,
                    "roomName": r.get::<_, Option<String>>(4)?,
                    "kind": r.get::<_, String>(5)?,
                    "content": r.get::<_, String>(6)?,
                    "gitHead": r.get::<_, Option<String>>(7)?,
                    "createdAt": r.get::<_, String>(8)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Native CLI session bindings linked to `session_id` (e.g., cursor chatId, claude session UUID).
    pub fn native_threads_for_session(&self, session_id: &str) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT agent, thread_key, cwd, last_seen FROM agent_threads WHERE session_id = ?1 ORDER BY last_seen DESC",
        )?;
        let rows = st
            .query_map(params![session_id], |r| {
                Ok(json!({
                    "agent": r.get::<_, String>(0)?,
                    "threadKey": r.get::<_, String>(1)?,
                    "cwd": r.get::<_, String>(2)?,
                    "lastSeen": r.get::<_, String>(3)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // ---------- per-participant delta watermarks ----------

    pub fn participant_cursor(&self, session_id: &str, agent: &str) -> Result<Option<(i64, i64)>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(
            "SELECT last_msg_rowid, last_fact_id FROM am_participant_cursor WHERE session_id = ?1 AND agent = ?2",
            params![session_id, agent],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
    }

    pub fn advance_participant_cursor(&self, session_id: &str, agent: &str) -> Result<()> {
        let c = self.conn.lock().unwrap();
        let max_msg: i64 = c.query_row(
            "SELECT COALESCE(MAX(rowid), 0) FROM messages WHERE session_id = ?1",
            params![session_id],
            |r| r.get(0),
        )?;
        let max_fact: i64 = c.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM am_thread_fact WHERE session_id = ?1",
            params![session_id],
            |r| r.get(0),
        )?;
        c.execute(
            "INSERT INTO am_participant_cursor(session_id, agent, last_msg_rowid, last_fact_id, updated_at)
             VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(session_id, agent) DO UPDATE SET
               last_msg_rowid = MAX(am_participant_cursor.last_msg_rowid, excluded.last_msg_rowid),
               last_fact_id = MAX(am_participant_cursor.last_fact_id, excluded.last_fact_id),
               updated_at = excluded.updated_at",
            params![session_id, agent, max_msg, max_fact, now()],
        )?;
        Ok(())
    }

    /// Messages in `session_id` with `rowid > after_rowid` (oldest first, last `limit` rows).
    pub fn messages_since(&self, session_id: &str, after_rowid: i64, exclude_ticket: Option<&str>, limit: usize) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, sender, recipient, kind, text, ticket_id, created_at
             FROM messages
             WHERE session_id = ?1 AND rowid > ?2 AND (?3 IS NULL OR COALESCE(ticket_id, '') != ?3)
             ORDER BY rowid DESC LIMIT ?4",
        )?;
        let mut rows = st
            .query_map(params![session_id, after_rowid, exclude_ticket, limit as i64], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "sender": r.get::<_, String>(1)?,
                    "recipient": r.get::<_, Option<String>>(2)?,
                    "type": r.get::<_, String>(3)?,
                    "text": r.get::<_, String>(4)?,
                    "ticketId": r.get::<_, Option<String>>(5)?,
                    "createdAt": r.get::<_, String>(6)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.reverse();
        Ok(rows)
    }

    /// Thread facts in `session_id` with `id > after_fact_id` (oldest first, last `limit` rows).
    pub fn facts_since(&self, session_id: &str, after_fact_id: i64, limit: usize) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, kind, content, git_head, created_at
             FROM am_thread_fact
             WHERE session_id = ?1 AND id > ?2
             ORDER BY id DESC LIMIT ?3",
        )?;
        let mut rows = st
            .query_map(params![session_id, after_fact_id, limit as i64], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "kind": r.get::<_, String>(1)?,
                    "content": r.get::<_, String>(2)?,
                    "gitHead": r.get::<_, Option<String>>(3)?,
                    "createdAt": r.get::<_, String>(4)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.reverse();
        Ok(rows)
    }

    // ---------- tool call audit trail & persistent agent self-memory ----------

    #[allow(clippy::too_many_arguments)]
    pub fn record_tool_call(
        &self,
        agent: &str,
        tool: &str,
        room_id: Option<&str>,
        session_id: Option<&str>,
        ok: bool,
        elapsed_ms: i64,
        summary: &str,
    ) -> Result<()> {
        let c = self.conn.lock().unwrap();
        let sum = crate::memory::clip(summary.trim(), 240);
        c.execute(
            "INSERT INTO am_tool_call(at, agent, tool, room_id, session_id, ok, elapsed_ms, summary)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![now(), agent, tool, room_id, session_id, ok as i64, elapsed_ms, sum],
        )?;
        c.execute(
            "DELETE FROM am_tool_call WHERE id <= COALESCE((SELECT id FROM am_tool_call ORDER BY id DESC LIMIT 1 OFFSET 2000), 0)",
            [],
        )?;
        Ok(())
    }

    pub fn recent_tool_calls(
        &self,
        limit: usize,
        agent_filter: Option<&str>,
        session_filter: Option<&str>,
    ) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, at, agent, tool, room_id, session_id, ok, elapsed_ms, summary
             FROM am_tool_call
             WHERE (?1 IS NULL OR agent = ?1)
               AND (?2 IS NULL OR session_id = ?2)
             ORDER BY id DESC LIMIT ?3",
        )?;
        let rows = st
            .query_map(params![agent_filter, session_filter, limit as i64], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "at": r.get::<_, String>(1)?,
                    "agent": r.get::<_, String>(2)?,
                    "tool": r.get::<_, String>(3)?,
                    "roomId": r.get::<_, Option<String>>(4)?,
                    "sessionId": r.get::<_, Option<String>>(5)?,
                    "ok": r.get::<_, i64>(6)? != 0,
                    "elapsedMs": r.get::<_, i64>(7)?,
                    "summary": r.get::<_, Option<String>>(8)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn recent_runs(&self, limit: usize, agent_filter: Option<&str>, session_filter: Option<&str>) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT r.id, r.ticket_id, r.agent, r.mode, r.native_id, r.reason, r.started_at, r.ended_at, r.ok, r.usage,
                    t.session_id, t.room_id, t.model
             FROM am_run r
             LEFT JOIN tickets t ON t.id = r.ticket_id
             WHERE (?1 IS NULL OR r.agent = ?1)
               AND (?2 IS NULL OR t.session_id = ?2)
             ORDER BY r.id DESC LIMIT ?3",
        )?;
        let rows = st
            .query_map(params![agent_filter, session_filter, limit as i64], |r| {
                let usage_raw: Option<String> = r.get(9)?;
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "ticketId": r.get::<_, String>(1)?,
                    "agent": r.get::<_, String>(2)?,
                    "mode": r.get::<_, String>(3)?,
                    "nativeId": r.get::<_, Option<String>>(4)?,
                    "reason": r.get::<_, Option<String>>(5)?,
                    "startedAt": r.get::<_, String>(6)?,
                    "endedAt": r.get::<_, Option<String>>(7)?,
                    "ok": r.get::<_, Option<i64>>(8)?.map(|v| v != 0),
                    "usage": usage_raw.and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or(Value::Null),
                    "sessionId": r.get::<_, Option<String>>(10)?,
                    "roomId": r.get::<_, Option<String>>(11)?,
                    "model": r.get::<_, Option<String>>(12)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_agent_memory(
        &self,
        agent: &str,
        scope: &str,
        room_id: Option<&str>,
        session_id: Option<&str>,
        kind: &str,
        key: &str,
        content: &str,
    ) -> Result<Value> {
        let scope = match scope {
            "global" | "room" | "thread" => scope,
            _ => anyhow::bail!("scope must be 'global', 'room', or 'thread'"),
        };
        let kind = match kind {
            "rule" | "preference" | "fact" | "workflow" | "self_note" => kind,
            _ => anyhow::bail!("kind must be 'rule', 'preference', 'fact', 'workflow', or 'self_note'"),
        };
        let clean_key = crate::memory::clip(key.trim(), 120);
        let clean_content = crate::memory::clip(content.trim(), 1000);
        if clean_key.is_empty() || clean_content.is_empty() {
            anyhow::bail!("key and content are required");
        }
        let r_id = if scope == "global" { "" } else { room_id.unwrap_or("") };
        let s_id = if scope == "thread" { session_id.unwrap_or("") } else { "" };
        if scope == "room" && r_id.is_empty() {
            anyhow::bail!("room_id is required when scope is 'room'");
        }
        if scope == "thread" && s_id.is_empty() {
            anyhow::bail!("session_id is required when scope is 'thread'");
        }
        let ts = now();
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO am_agent_memory(agent, scope, room_id, session_id, kind, key, content, updated_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(agent, scope, room_id, session_id, key) DO UPDATE SET
               kind = excluded.kind,
               content = excluded.content,
               updated_at = excluded.updated_at",
            params![agent, scope, r_id, s_id, kind, clean_key, clean_content, ts],
        )?;
        let id: i64 = c.query_row(
            "SELECT id FROM am_agent_memory WHERE agent = ?1 AND scope = ?2 AND room_id = ?3 AND session_id = ?4 AND key = ?5",
            params![agent, scope, r_id, s_id, clean_key],
            |r| r.get(0),
        )?;
        Ok(json!({
            "id": id,
            "agent": agent,
            "scope": scope,
            "roomId": (!r_id.is_empty()).then_some(r_id),
            "sessionId": (!s_id.is_empty()).then_some(s_id),
            "kind": kind,
            "key": clean_key,
            "content": clean_content,
            "updatedAt": ts,
        }))
    }

    pub fn list_agent_memory(&self, agent: Option<&str>, scope: Option<&str>, room_id: Option<&str>) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, agent, scope, room_id, session_id, kind, key, content, updated_at
             FROM am_agent_memory
             WHERE (?1 IS NULL OR agent = ?1)
               AND (?2 IS NULL OR scope = ?2)
               AND (?3 IS NULL OR room_id = '' OR room_id = ?3)
             ORDER BY updated_at DESC, id DESC LIMIT 100",
        )?;
        let rows = st
            .query_map(params![agent, scope, room_id], |r| {
                let rid: String = r.get(3)?;
                let sid: String = r.get(4)?;
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "agent": r.get::<_, String>(1)?,
                    "scope": r.get::<_, String>(2)?,
                    "roomId": (!rid.is_empty()).then_some(rid),
                    "sessionId": (!sid.is_empty()).then_some(sid),
                    "kind": r.get::<_, String>(5)?,
                    "key": r.get::<_, String>(6)?,
                    "content": r.get::<_, String>(7)?,
                    "updatedAt": r.get::<_, String>(8)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn delete_agent_memory(&self, agent: Option<&str>, id_or_key: &str) -> Result<usize> {
        let c = self.conn.lock().unwrap();
        let trimmed = id_or_key.trim();
        let n = if let Ok(id) = trimmed.parse::<i64>() {
            c.execute(
                "DELETE FROM am_agent_memory WHERE id = ?1 AND (?2 IS NULL OR agent = ?2)",
                params![id, agent],
            )?
        } else {
            c.execute(
                "DELETE FROM am_agent_memory WHERE key = ?1 AND (?2 IS NULL OR agent = ?2)",
                params![trimmed, agent],
            )?
        };
        Ok(n)
    }

    pub fn memory_snapshot(&self, scope_agent: Option<&str>) -> Result<Value> {
        let c = self.conn.lock().unwrap();
        let count_tbl = |sql: &str| -> i64 { c.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };
        let agent_memories = match scope_agent {
            Some(a) => c.query_row("SELECT COUNT(*) FROM am_agent_memory WHERE agent = ?1", params![a], |r| r.get::<_, i64>(0)).unwrap_or(0),
            None => count_tbl("SELECT COUNT(*) FROM am_agent_memory"),
        };
        let facts = match scope_agent {
            Some(a) => c.query_row(
                "SELECT COUNT(*) FROM am_thread_fact f WHERE EXISTS (SELECT 1 FROM messages m WHERE m.session_id = f.session_id AND (m.sender = ?1 OR m.recipient = ?1))",
                params![a],
                |r| r.get::<_, i64>(0),
            ).unwrap_or(0),
            None => count_tbl("SELECT COUNT(*) FROM am_thread_fact"),
        };
        let cursors = match scope_agent {
            Some(a) => c.query_row("SELECT COUNT(*) FROM am_participant_cursor WHERE agent = ?1", params![a], |r| r.get::<_, i64>(0)).unwrap_or(0),
            None => count_tbl("SELECT COUNT(*) FROM am_participant_cursor"),
        };
        Ok(json!({
            "summaries": count_tbl("SELECT COUNT(*) FROM summaries"),
            "productBriefs": count_tbl("SELECT COUNT(*) FROM briefs"),
            "embeddings": count_tbl("SELECT COUNT(*) FROM embeddings"),
            "threadFacts": facts,
            "agentMemories": agent_memories,
            "participantCursors": cursors,
            "decisions": count_tbl("SELECT COUNT(*) FROM am_decision"),
            "routeLog": count_tbl("SELECT COUNT(*) FROM route_log"),
        }))
    }

    pub fn list_learned_rules(&self, room_filter: Option<&str>) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT d.room_id, r.title, json_extract(d.evidence, '$.topic') AS topic, d.session_id, s.title, COUNT(*) AS cnt
             FROM am_decision d
             LEFT JOIN rooms r ON r.id = d.room_id
             LEFT JOIN sessions s ON s.id = d.session_id
             WHERE d.outcome = 'continue' AND d.reason = 'choice'
               AND json_extract(d.evidence, '$.topic') IS NOT NULL
               AND (?1 IS NULL OR d.room_id = ?1)
             GROUP BY d.room_id, topic, d.session_id
             HAVING cnt >= 3
             ORDER BY cnt DESC",
        )?;
        let rows = st
            .query_map(params![room_filter], |r| {
                Ok(json!({
                    "roomId": r.get::<_, Option<String>>(0)?,
                    "roomName": r.get::<_, Option<String>>(1)?,
                    "topic": r.get::<_, Option<String>>(2)?,
                    "sessionId": r.get::<_, Option<String>>(3)?,
                    "thread": r.get::<_, Option<String>>(4)?,
                    "confirmations": r.get::<_, i64>(5)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn clear_learned_rule(&self, room_id: &str, topic: &str) -> Result<usize> {
        let key = topic_key(topic);
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, json_extract(evidence, '$.topic') FROM am_decision
             WHERE room_id = ?1 AND outcome IN ('continue', 'start_new') AND reason IN ('choice', 'choice-new')",
        )?;
        let ids: Vec<i64> = st
            .query_map(params![room_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)))?
            .filter_map(|r| r.ok())
            .filter_map(|(id, t)| t.filter(|s| topics_match(&topic_key(s), &key)).map(|_| id))
            .collect();
        drop(st);
        let mut removed = 0usize;
        for id in ids {
            removed += c.execute("DELETE FROM am_decision WHERE id = ?1", params![id])?;
        }
        removed += c.execute(
            "DELETE FROM route_log WHERE room_id = ?1 AND lower(topic) = lower(?2) AND resolved IS NOT NULL",
            params![room_id, topic],
        )?;
        Ok(removed)
    }

    pub fn system_snapshot(&self, scope_agent: Option<&str>) -> Result<Value> {
        let c = self.conn.lock().unwrap();
        let count_tbl = |sql: &str| -> i64 { c.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };
        let rooms = count_tbl("SELECT COUNT(*) FROM rooms");
        let sessions = match scope_agent {
            Some(a) => c.query_row(
                "SELECT COUNT(DISTINCT session_id) FROM messages WHERE sender = ?1 OR recipient = ?1",
                params![a],
                |r| r.get::<_, i64>(0),
            ).unwrap_or(0),
            None => count_tbl("SELECT COUNT(*) FROM sessions"),
        };
        let messages = match scope_agent {
            Some(a) => c.query_row(
                "SELECT COUNT(*) FROM messages m WHERE EXISTS (SELECT 1 FROM messages x WHERE x.session_id = m.session_id AND (x.sender = ?1 OR x.recipient = ?1))",
                params![a],
                |r| r.get::<_, i64>(0),
            ).unwrap_or(0),
            None => count_tbl("SELECT COUNT(*) FROM messages"),
        };
        let tool_calls = match scope_agent {
            Some(a) => c.query_row("SELECT COUNT(*) FROM am_tool_call WHERE agent = ?1", params![a], |r| r.get::<_, i64>(0)).unwrap_or(0),
            None => count_tbl("SELECT COUNT(*) FROM am_tool_call"),
        };
        let mut st_open = c.prepare(
            "SELECT t.id, t.sender, t.recipient, t.status, t.room_id, t.session_id, t.model, t.created_at
             FROM tickets t
             WHERE t.status IN ('pending', 'running')
               AND (?1 IS NULL OR t.sender = ?1 OR t.recipient = ?1)
             ORDER BY t.created_at DESC LIMIT 30",
        )?;
        let active_tickets: Vec<Value> = st_open
            .query_map(params![scope_agent], |r| {
                Ok(json!({
                    "ticket": r.get::<_, String>(0)?,
                    "from": r.get::<_, String>(1)?,
                    "to": r.get::<_, String>(2)?,
                    "status": r.get::<_, String>(3)?,
                    "roomId": (scope_agent.is_none()).then(|| r.get::<_, String>(4).ok()).flatten(),
                    "sessionId": r.get::<_, String>(5)?,
                    "model": r.get::<_, Option<String>>(6)?,
                    "createdAt": r.get::<_, String>(7)?,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let active_leases: Vec<Value> = if scope_agent.is_none() {
            let mut st = c.prepare("SELECT path, ticket_id, until FROM am_lease WHERE until >= ?1")?;
            let rows = st.query_map(params![now()], |r| {
                Ok(json!({"path": r.get::<_, String>(0)?, "ticketId": r.get::<_, String>(1)?, "until": r.get::<_, String>(2)?}))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        } else {
            vec![]
        };
        let active_jobs = c
            .query_row("SELECT COUNT(*) FROM am_job WHERE status = 'running'", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0);
        let awaiting_approvals = c
            .query_row("SELECT COUNT(*) FROM am_approval WHERE state = 'awaiting_approval'", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0);
        Ok(json!({
            "counts": {
                "rooms": rooms,
                "threads": sessions,
                "messages": messages,
                "openTickets": active_tickets.len(),
                "activeJobs": active_jobs,
                "awaitingApprovals": awaiting_approvals,
                "activeLeases": active_leases.len(),
                "toolCalls": tool_calls,
            },
            "activeWork": active_tickets,
            "activeLeases": active_leases,
        }))
    }

    // ---------- multi-task chore jobs (am_job / am_job_tasks) ----------

    pub fn create_job(&self, id: &str, session_id: &str, room_id: &str, from_agent: &str, mode: &str, title: Option<&str>) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO am_job(id, session_id, room_id, from_agent, mode, status, title, created_at)
             VALUES(?1, ?2, ?3, ?4, ?5, 'running', ?6, ?7)",
            params![id, session_id, room_id, from_agent, mode, title, now()],
        )?;
        Ok(())
    }

    pub fn add_job_task(&self, job_id: &str, ticket_id: &str, agent: &str, title: &str, idx: i64) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO am_job_tasks(job_id, ticket_id, agent, title, idx, status) VALUES(?1, ?2, ?3, ?4, ?5, 'pending')",
            params![job_id, ticket_id, agent, title, idx],
        )?;
        Ok(())
    }

    pub fn job(&self, job_id: &str) -> Result<Option<Value>> {
        let c = self.conn.lock().unwrap();
        let Some((id, session_id, room_id, from_agent, mode, status, title, created_at, finished_at)) = c
            .query_row(
                "SELECT id, session_id, room_id, from_agent, mode, status, title, created_at, finished_at FROM am_job WHERE id = ?1",
                params![job_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, Option<String>>(8)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        let mut st = c.prepare(
            "SELECT jt.ticket_id, jt.agent, jt.title, jt.idx, COALESCE(t.status, jt.status),
                    COALESCE(t.answer, jt.reply), jt.worktree_path,
                    (SELECT json_object('outcome', r.outcome, 'verification', r.verification, 'summary', r.summary, 'evidence', json(r.evidence))
                     FROM am_result r WHERE r.ticket_id = jt.ticket_id ORDER BY r.seq DESC LIMIT 1)
             FROM am_job_tasks jt
             LEFT JOIN tickets t ON t.id = jt.ticket_id
             WHERE jt.job_id = ?1
             ORDER BY jt.idx ASC",
        )?;
        let tasks: Vec<Value> = st
            .query_map(params![job_id], |r| {
                let res_raw: Option<String> = r.get(7)?;
                let res_val = res_raw.and_then(|s| serde_json::from_str::<Value>(&s).ok());
                Ok(json!({
                    "ticketId": r.get::<_, String>(0)?,
                    "agent": r.get::<_, String>(1)?,
                    "title": r.get::<_, String>(2)?,
                    "idx": r.get::<_, i64>(3)?,
                    "status": r.get::<_, String>(4)?,
                    "reply": r.get::<_, Option<String>>(5)?,
                    "worktreePath": r.get::<_, Option<String>>(6)?,
                    "result": res_val,
                }))
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(Some(json!({
            "jobId": id,
            "sessionId": session_id,
            "roomId": room_id,
            "from": from_agent,
            "mode": mode,
            "status": status,
            "title": title,
            "createdAt": created_at,
            "finishedAt": finished_at,
            "tasks": tasks,
        })))
    }

    /// Synchronize `am_job_tasks` and `am_job` with live `tickets` state.
    /// Returns `Some((just_settled, job_json))` where `just_settled` is `true` for the single
    /// caller that atomically transitioned `finished_at` from `NULL` to a timestamp.
    pub fn sync_job_from_tickets(&self, job_id: &str) -> Result<Option<(bool, Value)>> {
        {
            let mut c = self.conn.lock().unwrap();
            let tx = c.transaction()?;
            let Some((mode, already_finished)): Option<(String, Option<String>)> = tx
                .query_row("SELECT mode, finished_at FROM am_job WHERE id = ?1", params![job_id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?
            else {
                return Ok(None);
            };
            // Sync each task's status/reply/worktree from its ticket & latest run.
            tx.execute(
                "UPDATE am_job_tasks
                 SET status = COALESCE((SELECT t.status FROM tickets t WHERE t.id = am_job_tasks.ticket_id), status),
                     reply = COALESCE((SELECT t.answer FROM tickets t WHERE t.id = am_job_tasks.ticket_id), reply),
                     worktree_path = COALESCE(
                       (SELECT json_extract(r.usage, '$.worktree') FROM am_run r
                        WHERE r.ticket_id = am_job_tasks.ticket_id AND json_extract(r.usage, '$.worktree') IS NOT NULL
                        ORDER BY r.id DESC LIMIT 1),
                       worktree_path
                     )
                 WHERE job_id = ?1",
                params![job_id],
            )?;

            let (total, open, answered): (i64, i64, i64) = tx.query_row(
                "SELECT COUNT(*),
                        SUM(CASE WHEN status IN ('pending', 'running') THEN 1 ELSE 0 END),
                        SUM(CASE WHEN status = 'answered' THEN 1 ELSE 0 END)
                 FROM am_job_tasks WHERE job_id = ?1",
                params![job_id],
                |r| Ok((r.get(0)?, r.get(1).unwrap_or(0), r.get(2).unwrap_or(0))),
            )?;

            let settled = if total > 0 && open == 0 && already_finished.is_none() {
                let next_status = if answered == total {
                    if mode == "plan" { "awaiting_approval" } else { "done" }
                } else if answered > 0 {
                    "partial_failed"
                } else {
                    "failed"
                };
                tx.execute(
                    "UPDATE am_job SET status = ?2, finished_at = ?3 WHERE id = ?1 AND finished_at IS NULL",
                    params![job_id, next_status, now()],
                )?;
                true
            } else {
                false
            };
            tx.commit()?;
            drop(c);
            return Ok(self.job(job_id)?.map(|j| (settled, j)));
        }
    }

    pub fn latest_job_in_session(&self, session_id: &str) -> Result<Option<Value>> {
        let id: Option<String> = self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT id FROM am_job WHERE session_id = ?1 ORDER BY created_at DESC LIMIT 1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?;
        match id {
            Some(jid) => self.job(&jid),
            None => Ok(None),
        }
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
            "SELECT id, sender, question, room_id, session_id, created_at FROM tickets WHERE recipient = ?1 AND status IN ('pending','running') AND created_at >= ?2 ORDER BY created_at",
        )?;
        let rows = st.query_map(params![agent, since], |r| {
            Ok(json!({"ticket": r.get::<_, String>(0)?, "from": r.get::<_, String>(1)?,
                      "question": r.get::<_, String>(2)?, "room": r.get::<_, String>(3)?,
                      "sessionId": r.get::<_, String>(4)?, "createdAt": r.get::<_, String>(5)?}))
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

    /// Aggregate AgentMux run telemetry (`am_run`) for `agent` over today, 7d, and 30d.
    pub fn agent_usage_stats(&self, agent: &str) -> Result<crate::providers::LocalUsageStats> {
        let now_utc = Utc::now();
        let today_start = now_utc.date_naive().and_hms_opt(0, 0, 0).unwrap().and_utc();
        let cut_7d = now_utc - chrono::Duration::days(7);
        let cut_30d = now_utc - chrono::Duration::days(30);
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT started_at, usage FROM am_run WHERE agent = ?1 AND started_at >= ?2",
        )?;
        let rows = st.query_map(params![agent, cut_30d.to_rfc3339()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?;
        let mut stats = crate::providers::LocalUsageStats::default();
        for row in rows {
            let (started_at, usage_raw) = row?;
            let ts = chrono::DateTime::parse_from_rfc3339(&started_at)
                .map(|dt| dt.with_timezone(&Utc))
                .unwrap_or(now_utc);
            stats.runs_30d += 1;
            if ts >= cut_7d {
                stats.runs_7d += 1;
            }
            if ts >= today_start {
                stats.runs_today += 1;
            }
            if let Some(raw) = usage_raw {
                if let Ok(u) = serde_json::from_str::<Value>(&raw) {
                    let inp = u["input"].as_i64().or_else(|| u["input_tokens"].as_i64()).unwrap_or(0);
                    let cached = u["cached"]
                        .as_i64()
                        .or_else(|| u["cached_tokens"].as_i64())
                        .or_else(|| u["cache_read_input_tokens"].as_i64())
                        .unwrap_or(0);
                    let outp = u["output"].as_i64().or_else(|| u["output_tokens"].as_i64()).unwrap_or(0);
                    let cost = u["sessionCostUsd"]
                        .as_f64()
                        .or_else(|| u["cost_usd"].as_f64())
                        .or_else(|| u["total_cost_usd"].as_f64())
                        .unwrap_or(0.0);
                    stats.input_tokens += inp;
                    stats.cached_tokens += cached;
                    stats.output_tokens += outp;
                    stats.total_cost_usd += cost;
                }
            }
        }
        Ok(stats)
    }

    /// Count recent tickets asked by `agent` in the last `1h` and total tickets handled in `7d`.
    pub fn agent_ticket_counts(&self, agent: &str) -> Result<(i64, i64)> {
        let now_utc = Utc::now();
        let cut_1h = (now_utc - chrono::Duration::hours(1)).to_rfc3339();
        let cut_7d = (now_utc - chrono::Duration::days(7)).to_rfc3339();
        let c = self.conn.lock().unwrap();
        let asks_1h: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM tickets WHERE sender = ?1 AND created_at >= ?2",
                params![agent, cut_1h],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let tickets_7d: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM tickets WHERE (recipient = ?1 OR sender = ?1) AND created_at >= ?2",
                params![agent, cut_7d],
                |r| r.get(0),
            )
            .unwrap_or(0);
        Ok((asks_1h, tickets_7d))
    }

    pub fn cached_usage(&self, agent: &str) -> Result<Option<(crate::providers::ProviderUsage, String)>> {
        let c = self.conn.lock().unwrap();
        let res = c.query_row(
            "SELECT payload, fetched_at FROM am_usage_cache WHERE agent = ?1",
            params![agent],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        );
        match res {
            Ok((payload, fetched_at)) => {
                let u = serde_json::from_str::<crate::providers::ProviderUsage>(&payload)?;
                Ok(Some((u, fetched_at)))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save_cached_usage(&self, agent: &str, usage: &crate::providers::ProviderUsage) -> Result<()> {
        let payload = serde_json::to_string(usage)?;
        self.conn.lock().unwrap().execute(
            "INSERT INTO am_usage_cache(agent, payload, fetched_at) VALUES(?1, ?2, ?3)
             ON CONFLICT(agent) DO UPDATE SET payload = excluded.payload, fetched_at = excluded.fetched_at",
            params![agent, payload, usage.fetched_at],
        )?;
        Ok(())
    }

    pub fn open_tickets_for(&self, agent: &str) -> Result<Vec<(String, String)>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, created_at FROM tickets WHERE recipient = ?1 AND status IN ('pending', 'running') ORDER BY created_at ASC",
        )?;
        let rows = st.query_map(params![agent], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn cached_health(&self, agent: &str) -> Result<Option<(crate::providers::ProviderHealth, String)>> {
        let c = self.conn.lock().unwrap();
        let res = c.query_row(
            "SELECT payload, checked_at FROM am_health_cache WHERE agent = ?1",
            params![agent],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        );
        match res {
            Ok((payload, checked_at)) => {
                let h = serde_json::from_str::<crate::providers::ProviderHealth>(&payload)?;
                Ok(Some((h, checked_at)))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save_cached_health(&self, agent: &str, health: &crate::providers::ProviderHealth) -> Result<()> {
        let payload = serde_json::to_string(health)?;
        self.conn.lock().unwrap().execute(
            "INSERT INTO am_health_cache(agent, payload, checked_at) VALUES(?1, ?2, ?3)
             ON CONFLICT(agent) DO UPDATE SET payload = excluded.payload, checked_at = excluded.checked_at",
            params![agent, payload, health.checked_at],
        )?;
        Ok(())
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

    /// Build a compact semantic card (`<= 220` tokens, no IDs or timestamps inside `card_text`)
    /// from a thread's title, room/repo, first user message, last 2 messages, and top `am_thread_fact`s.
    pub fn build_thread_card(&self, session_id: &str) -> Result<Option<ThreadCard>> {
        let c = self.conn.lock().unwrap();
        let row: Option<(String, String, String, String, String, String)> = c
            .query_row(
                "SELECT s.room_id, r.title, r.workspace_path, COALESCE(s.title, ''), COALESCE(s.topic, ''), COALESCE(s.started_at, '')
                 FROM sessions s JOIN rooms r ON r.id = s.room_id WHERE s.id = ?1",
                params![session_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()?;
        let Some((room_id, room_name, repo_path, title, topic, started_at)) = row else {
            return Ok(None);
        };

        let mut st_msgs = c.prepare(
            "SELECT text, created_at FROM messages WHERE session_id = ?1 AND kind != 'system' ORDER BY rowid ASC",
        )?;
        let msgs: Vec<(String, String)> = st_msgs
            .query_map(params![session_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        let n_msgs = msgs.len() as i64;
        let last_active_at = msgs.last().map(|(_, ts)| ts.clone()).unwrap_or(started_at);

        let first_msg = msgs
            .first()
            .map(|(t, _)| crate::memory::clip(t.trim(), 180))
            .unwrap_or_default();
        let recent_msgs: Vec<String> = msgs
            .iter()
            .rev()
            .take(2)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|(t, _)| crate::memory::clip(t.trim(), 140))
            .collect();

        let mut st_facts = c.prepare(
            "SELECT content FROM am_thread_fact WHERE session_id = ?1 ORDER BY id DESC LIMIT 3",
        )?;
        let facts: Vec<String> = st_facts
            .query_map(params![session_id], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?
            .into_iter()
            .map(|f| crate::memory::clip(f.trim(), 120))
            .collect();

        let state = c
            .query_row(
                "SELECT content FROM summaries WHERE session_id = ?1",
                params![session_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_default();

        let repo_label = Path::new(&repo_path)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty() && s != "." && s != "monorepo" && !s.ends_with(".code-workspace"))
            .unwrap_or_else(|| room_name.clone());

        let mut parts = Vec::new();
        if !repo_label.is_empty() {
            parts.push(format!("{repo_label}: {title}"));
        } else {
            parts.push(title.clone());
        }
        if !first_msg.is_empty() {
            parts.push(format!("goal: {first_msg}"));
        }
        if !recent_msgs.is_empty() {
            parts.push(format!("recent: {}", recent_msgs.join(" | ")));
        }
        if !facts.is_empty() {
            parts.push(format!("facts: {}", facts.join("; ")));
        }
        let card_text = crate::memory::clip(&parts.join(" | "), 750);
        let card_hash = sha256_hex(&card_text);

        Ok(Some(ThreadCard {
            session_id: session_id.to_string(),
            room_id,
            room_name,
            repo_path,
            title,
            topic,
            state: crate::memory::clip(&state, 160),
            card_text,
            card_hash,
            last_active_at,
            n_msgs,
        }))
    }

    pub fn get_thread_card(&self, session_id: &str) -> Result<Option<(String, String, String, Vec<f32>)>> {
        let c = self.conn.lock().unwrap();
        let row: Option<(String, String, String, Vec<u8>)> = c
            .query_row(
                "SELECT card_hash, card_text, model, vec FROM am_thread_cards WHERE session_id = ?1",
                params![session_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        Ok(row.map(|(h, t, m, b)| (h, t, m, crate::memory::from_blob(&b))))
    }

    pub fn upsert_thread_card(
        &self,
        session_id: &str,
        room_id: &str,
        card_hash: &str,
        card_text: &str,
        model: &str,
        vec: &[f32],
    ) -> Result<()> {
        let blob = crate::memory::to_blob(vec);
        self.conn.lock().unwrap().execute(
            "INSERT INTO am_thread_cards(session_id, room_id, card_hash, card_text, model, vec, updated_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(session_id) DO UPDATE SET
               room_id = excluded.room_id,
               card_hash = excluded.card_hash,
               card_text = excluded.card_text,
               model = excluded.model,
               vec = excluded.vec,
               updated_at = excluded.updated_at",
            params![session_id, room_id, card_hash, card_text, model, blob, now()],
        )?;
        Ok(())
    }

    pub fn count_thread_cards(&self) -> Result<i64> {
        Ok(self.conn.lock().unwrap().query_row("SELECT COUNT(*) FROM am_thread_cards", [], |r| r.get(0))?)
    }

    pub fn set_route_log_features(&self, log_id: i64, features_json: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE route_log SET features_json = ?2 WHERE id = ?1",
            params![log_id, features_json],
        )?;
        Ok(())
    }

    pub fn export_resolved_route_labels(&self) -> Result<Vec<Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, at, agent, room_id, topic, method, chosen, top, confidence, engine, resolved, features_json
             FROM route_log
             WHERE resolved IS NOT NULL OR method IN ('route_model', 'learned_rule', 'decided', 'semantic')
             ORDER BY id ASC",
        )?;
        let rows = st
            .query_map([], |r| {
                let feats_raw: Option<String> = r.get(11)?;
                let feats = feats_raw
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .unwrap_or(Value::Null);
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "at": r.get::<_, String>(1)?,
                    "agent": r.get::<_, String>(2)?,
                    "roomId": r.get::<_, String>(3)?,
                    "topic": r.get::<_, String>(4)?,
                    "method": r.get::<_, String>(5)?,
                    "chosen": r.get::<_, Option<String>>(6)?,
                    "top": r.get::<_, Option<String>>(7)?,
                    "confidence": r.get::<_, Option<f64>>(8)?,
                    "engine": r.get::<_, Option<String>>(9)?,
                    "resolved": r.get::<_, Option<String>>(10)?,
                    "features": feats,
                }))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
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
        key.starts_with("tunnel.") || crate::config::is_mutable_setting(key)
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
        ("connection_method", "ALTER TABLE providers ADD COLUMN connection_method TEXT"),
        ("profile_dir", "ALTER TABLE providers ADD COLUMN profile_dir TEXT"),
        ("oauth_provider", "ALTER TABLE providers ADD COLUMN oauth_provider TEXT"),
        ("auth_status", "ALTER TABLE providers ADD COLUMN auth_status TEXT"),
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
    let rlcols: Vec<String> = conn
        .prepare("PRAGMA table_info(route_log)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<_, _>>()?;
    if !rlcols.iter().any(|c| c == "features_json") {
        conn.execute("ALTER TABLE route_log ADD COLUMN features_json TEXT", [])?;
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
    if !tcols.iter().any(|c| c == "approved") {
        conn.execute("ALTER TABLE tickets ADD COLUMN approved INTEGER DEFAULT 0", [])?;
    }
    if !tcols.iter().any(|c| c == "job_id") {
        conn.execute("ALTER TABLE tickets ADD COLUMN job_id TEXT", [])?;
    }
    if !tcols.iter().any(|c| c == "model") {
        conn.execute("ALTER TABLE tickets ADD COLUMN model TEXT", [])?;
    }
    if !tcols.iter().any(|c| c == "plan_mode") {
        conn.execute("ALTER TABLE tickets ADD COLUMN plan_mode INTEGER DEFAULT 0", [])?;
    }
    let mcols: Vec<String> = conn
        .prepare("PRAGMA table_info(messages)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<_, _>>()?;
    if !mcols.iter().any(|c| c == "model") {
        conn.execute("ALTER TABLE messages ADD COLUMN model TEXT", [])?;
    }
    if !mcols.iter().any(|c| c == "fallback_meta") {
        conn.execute("ALTER TABLE messages ADD COLUMN fallback_meta TEXT", [])?;
    }
    let ncols: Vec<String> = conn
        .prepare("PRAGMA table_info(notices)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<_, _>>()?;
    if !ncols.iter().any(|c| c == "session_id") {
        // The thread a notice is about, so a bot can follow it back exactly (thread handles).
        conn.execute("ALTER TABLE notices ADD COLUMN session_id TEXT", [])?;
    }
    let pcols: Vec<String> = conn
        .prepare("PRAGMA table_info(am_plan)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<_, _>>()?;
    if !pcols.is_empty() && !pcols.iter().any(|c| c == "questions_json") {
        conn.execute("ALTER TABLE am_plan ADD COLUMN questions_json TEXT NOT NULL DEFAULT '[]'", [])?;
    }
    backfill_bot_since(conn)?;
    mark_legacy_tokens(conn)?;
    // Tickets from before the flag: anything a cloud bot asked is read-only (so a late answer to one
    // can't start a writable handoff). Idempotent, and it only ever tightens.
    conn.execute("UPDATE tickets SET read_only = 1 WHERE read_only IS NOT 1 AND COALESCE(approved, 0) = 0 AND (sender = 'grok' OR sender LIKE 'grok:%')", [])?;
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
        Some("api") => "api",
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
