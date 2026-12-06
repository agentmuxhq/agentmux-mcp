//! Pre/post run snapshot & rewind engine for both `worktree` and `inplace` runs.
//!
//! Captures the exact pre-run state across a repository root and all initialized `.gitmodules`
//! submodules (without expanding unrelated untracked directories like 1,000+ file side-projects),
//! isolates only the files touched during the agent run, supports per-file / per-hunk Approve &
//! Reject in `Changes`, and provides a one-click `rewind_snapshot` restore point.

use crate::config;
use crate::vault::{new_id, now, Vault};
use anyhow::{bail, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

#[derive(Clone, Debug)]
pub struct SnapshotFileRecord {
    pub snapshot_id: String,
    pub repo: String,
    pub rel_path: String,
    pub status: String,
    pub pre_existed: bool,
    pub pre_backup_path: Option<String>,
    pub review_status: String,
}

#[derive(Clone, Debug)]
pub struct SnapshotRepoBundle {
    pub snapshot_id: String,
    pub ticket_id: String,
    pub plan_id: Option<String>,
    pub agent: String,
    pub mode: String,
    pub repo: PathBuf,
    pub working_dir: PathBuf,
    pub branch: String,
    pub pre_head_oid: Option<String>,
    pub files: Vec<SnapshotFileRecord>,
}

fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

fn git_out(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&git_bytes(dir, args)?).trim().to_string())
}

fn sha256_bytes(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn ensure_safe_rel_path(rel: &str) -> Result<&str> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        bail!("file path is empty");
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        bail!("absolute paths are not allowed: {trimmed}");
    }
    for comp in p.components() {
        match comp {
            Component::Normal(s) if s != ".git" => {}
            _ => bail!("unsafe path component in '{trimmed}'"),
        }
    }
    Ok(trimmed)
}

/// Discover `(canonical_repo_root, working_dir)` pairs for root + populated `.gitmodules` submodules.
fn discover_repos(base_ws: &Path, worktree_root: Option<&Path>) -> Vec<(PathBuf, PathBuf)> {
    let mut out = vec![];
    let Some(root_raw) = git_out(base_ws, &["rev-parse", "--show-toplevel"]).ok().map(PathBuf::from) else {
        return out;
    };
    let root = std::fs::canonicalize(&root_raw).unwrap_or(root_raw);
    let root_work = worktree_root
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
        .unwrap_or_else(|| root.clone());
    out.push((root.clone(), root_work.clone()));

    if let Ok(raw) = git_out(&root, &["config", "--file", ".gitmodules", "--get-regexp", r"^submodule\..*\.path$"]) {
        for line in raw.lines() {
            let Some(sub_rel) = line.split_whitespace().nth(1) else { continue };
            let sub_rel = sub_rel.trim();
            if sub_rel.is_empty() || sub_rel.contains("..") {
                continue;
            }
            let sub_src = root.join(sub_rel);
            let sub_work = root_work.join(sub_rel);
            if sub_src.join(".git").exists() && sub_work.join(".git").exists() {
                let canon_src = std::fs::canonicalize(&sub_src).unwrap_or(sub_src);
                let canon_work = std::fs::canonicalize(&sub_work).unwrap_or(sub_work);
                if !out.iter().any(|(r, _)| r == &canon_src) {
                    out.push((canon_src, canon_work));
                }
            }
        }
    }
    out
}

fn is_gitlink(repo: &Path, rel: &str) -> bool {
    git_out(repo, &["ls-files", "--stage", "--", rel])
        .map(|s| s.starts_with("160000 "))
        .unwrap_or(false)
}

fn submodule_rel_set(super_repo: &Path) -> HashSet<String> {
    let mut set = HashSet::new();
    if let Ok(raw) = git_out(super_repo, &["config", "--file", ".gitmodules", "--get-regexp", r"^submodule\..*\.path$"]) {
        for line in raw.lines() {
            if let Some(p) = line.split_whitespace().nth(1) {
                set.insert(p.trim().trim_end_matches('/').to_string());
            }
        }
    }
    set
}

#[derive(Clone, Debug)]
struct PorcelainItem {
    xy: String,
    path: String,
}

fn porcelain_entries(dir: &Path, untracked_all: bool) -> Result<Vec<PorcelainItem>> {
    let mut args = vec!["status", "--porcelain", "-z"];
    if untracked_all {
        args.push("-uall");
    }
    let out = git_bytes(dir, &args)?;
    let mut it = out.split(|b| *b == 0).filter(|s| !s.is_empty());
    let mut res = vec![];
    while let Some(raw) = it.next() {
        let s = String::from_utf8_lossy(raw);
        if s.len() < 4 {
            continue;
        }
        let xy = s[..2].to_string();
        let path = s[3..].to_string();
        if xy.starts_with('R') || xy.starts_with('C') {
            let _ = it.next();
        }
        res.push(PorcelainItem { xy, path });
    }
    Ok(res)
}

/// Fast `(size, mtime_ns)` fingerprint map for all files inside an existing untracked directory,
/// skipping `.git`, `node_modules`, and `target`.
fn walk_untracked_dir(root: &Path, rel_dir: &str) -> BTreeMap<String, (u64, u128)> {
    let mut out = BTreeMap::new();
    let start = root.join(rel_dir.trim_end_matches('/'));
    if !start.is_dir() {
        return out;
    }
    let mut stack = vec![start];
    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else { continue };
        for ent in rd.flatten() {
            let p = ent.path();
            let name = ent.file_name().to_string_lossy().to_string();
            if matches!(name.as_str(), ".git" | "node_modules" | "target") {
                continue;
            }
            let Ok(ft) = ent.file_type() else { continue };
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                let Ok(meta) = ent.metadata() else { continue };
                let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().to_string();
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                out.insert(rel, (meta.len(), mtime));
            }
        }
    }
    out
}

/// Capture a pre-run snapshot before an agent wakes with edit permissions.
/// Returns `Ok(Some(snapshot_id))` when the workspace has at least one git repo, or `Ok(None)` otherwise.
pub fn capture_pre(
    v: &Vault,
    session_id: &str,
    ticket_id: &str,
    agent: &str,
    mode: &str,
    base_ws: &str,
    worktree_root: Option<&Path>,
) -> Result<Option<String>> {
    let ws_path = Path::new(base_ws);
    if !ws_path.is_dir() {
        return Ok(None);
    }
    let repos = discover_repos(ws_path, worktree_root);
    if repos.is_empty() {
        return Ok(None);
    }

    let snap_id = new_id("snap");
    let snap_dir = config::home().join("snapshots").join(&snap_id).join("pre");
    std::fs::create_dir_all(&snap_dir)?;

    let plan_info: Option<(String, String)> = {
        let c = v.conn();
        c.query_row(
            "SELECT id, todos_json FROM am_plan WHERE active_ticket_id = ?1 ORDER BY updated_at DESC LIMIT 1",
            params![ticket_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
    };
    let (plan_id, pre_todos_json) = match plan_info {
        Some((pid, todos)) => (Some(pid), Some(todos)),
        None => (None, None),
    };

    let created = now();
    {
        let c = v.conn();
        c.execute(
            "INSERT INTO am_run_snapshot(id, session_id, ticket_id, plan_id, pre_todos_json, agent, mode, status, created_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, 'capturing', ?8)",
            params![snap_id, session_id, ticket_id, plan_id, pre_todos_json, agent, mode, created],
        )?;
    }

    for (repo, working_dir) in repos {
        let branch = git_out(&working_dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
        let pre_head = git_out(&working_dir, &["rev-parse", "HEAD"]).ok();
        let repo_hash = sha256_bytes(repo.to_string_lossy().as_bytes())[..12].to_string();
        let sub_rels = submodule_rel_set(&repo);

        let mut dirty_files: HashMap<String, Value> = HashMap::new();
        let mut untracked_dirs: HashMap<String, Value> = HashMap::new();

        if let Ok(entries) = porcelain_entries(&working_dir, false) {
            for e in entries {
                let rel_trim = e.path.trim_end_matches('/');
                if sub_rels.contains(rel_trim) && is_gitlink(&working_dir, rel_trim) {
                    continue;
                }
                if e.xy == "??" && e.path.ends_with('/') {
                    let walked = walk_untracked_dir(&working_dir, &e.path);
                    let mut map = serde_json::Map::new();
                    for (frel, (sz, mt)) in walked {
                        map.insert(frel, json!({"size": sz, "mtime": mt.to_string()}));
                    }
                    untracked_dirs.insert(e.path, Value::Object(map));
                    continue;
                }
                let full = working_dir.join(&e.path);
                if full.is_file() {
                    if let Ok(bytes) = std::fs::read(&full) {
                        let hash = sha256_bytes(&bytes);
                        let bak = snap_dir.join(&repo_hash).join(&e.path);
                        if let Some(parent) = bak.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(&bak, &bytes);
                        dirty_files.insert(
                            e.path,
                            json!({
                                "xy": e.xy,
                                "sha256": hash,
                                "backup": bak.to_string_lossy().to_string(),
                            }),
                        );
                    }
                } else {
                    dirty_files.insert(e.path, json!({"xy": e.xy, "missing": true}));
                }
            }
        }

        let pre_dirty_json = serde_json::to_string(&json!({
            "files": dirty_files,
            "untrackedDirs": untracked_dirs,
        }))?;
        v.conn().execute(
            "INSERT OR REPLACE INTO am_run_snapshot_repo(snapshot_id, repo, worktree_path, branch, pre_head_oid, pre_dirty_json)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                snap_id,
                repo.to_string_lossy().to_string(),
                working_dir.to_string_lossy().to_string(),
                branch,
                pre_head,
                pre_dirty_json,
            ],
        )?;
    }

    Ok(Some(snap_id))
}

/// Finalize a run snapshot after the agent completes, fails, or times out.
/// Computes the exact delta touched by this run and persists rows into `am_run_snapshot_file`.
pub fn finalize_post(v: &Vault, snap_id: &str) -> Result<usize> {
    let repo_rows: Vec<(String, String, Option<String>, String)> = {
        let c = v.conn();
        let mut st = c.prepare(
            "SELECT repo, worktree_path, pre_head_oid, pre_dirty_json FROM am_run_snapshot_repo WHERE snapshot_id = ?1",
        )?;
        let rows = st.query_map(params![snap_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };

    let mut total_changed = 0usize;
    let ts = now();

    for (repo_s, working_s, pre_head_oid, pre_dirty_raw) in repo_rows {
        let repo = PathBuf::from(&repo_s);
        let working_dir = PathBuf::from(&working_s);
        if !working_dir.is_dir() {
            continue;
        }
        let pre_val: Value = serde_json::from_str(&pre_dirty_raw).unwrap_or_else(|_| json!({}));
        let pre_files = pre_val["files"].as_object().cloned().unwrap_or_default();
        let pre_untracked_dirs = pre_val["untrackedDirs"].as_object().cloned().unwrap_or_default();
        let sub_rels = submodule_rel_set(&repo);

        // Build a fast set of pre-existing untracked files inside known untracked directories
        let mut pre_dir_files: HashMap<String, (u64, String)> = HashMap::new();
        for (_dir_name, file_map) in &pre_untracked_dirs {
            if let Some(obj) = file_map.as_object() {
                for (frel, meta) in obj {
                    let sz = meta["size"].as_u64().unwrap_or(0);
                    let mt = meta["mtime"].as_str().unwrap_or("").to_string();
                    pre_dir_files.insert(frel.clone(), (sz, mt));
                }
            }
        }

        // Check tracked/untracked changes via non-recursive porcelain first; only expand NEW untracked dirs
        let mut candidates: Vec<(String, String)> = vec![];
        if let Ok(entries) = porcelain_entries(&working_dir, false) {
            for e in entries {
                let rel_trim = e.path.trim_end_matches('/');
                if sub_rels.contains(rel_trim) && is_gitlink(&working_dir, rel_trim) {
                    continue;
                }
                if e.xy == "??" && e.path.ends_with('/') {
                    let walked = walk_untracked_dir(&working_dir, &e.path);
                    for (frel, (sz, mt)) in walked {
                        let mt_s = mt.to_string();
                        if let Some((psz, pmt)) = pre_dir_files.get(&frel) {
                            if *psz == sz && *pmt == mt_s {
                                continue;
                            }
                        }
                        candidates.push(("??".to_string(), frel));
                    }
                } else {
                    candidates.push((e.xy, e.path));
                }
            }
        }

        // Also detect if HEAD somehow moved since pre_head_oid
        let cur_head = git_out(&working_dir, &["rev-parse", "HEAD"]).ok();
        if let (Some(ph), Some(ch)) = (&pre_head_oid, &cur_head) {
            if ph != ch {
                if let Ok(raw) = git_out(&working_dir, &["diff", "--name-status", ph, ch]) {
                    for line in raw.lines() {
                        let mut parts = line.splitn(2, '\t');
                        let Some(st_code) = parts.next() else { continue };
                        let Some(p) = parts.next() else { continue };
                        let p = p.trim().to_string();
                        if sub_rels.contains(p.trim_end_matches('/')) && is_gitlink(&working_dir, &p) {
                            continue;
                        }
                        if !candidates.iter().any(|(_, cp)| cp == &p) {
                            candidates.push((st_code.trim().to_string(), p));
                        }
                    }
                }
            }
        }

        // Check for pre-existing dirty files that were deleted/reverted during the run
        for (pre_rel, info) in &pre_files {
            if !candidates.iter().any(|(_, p)| p == pre_rel) && !working_dir.join(pre_rel).exists() && info["missing"].as_bool() != Some(true) {
                candidates.push((" D".to_string(), pre_rel.clone()));
            }
        }

        for (xy, rel) in candidates {
            let full = working_dir.join(&rel);
            let pre_info = pre_files.get(&rel);
            if let Some(pi) = pre_info {
                if let Some(pre_hash) = pi["sha256"].as_str() {
                    if let Ok(cur_bytes) = std::fs::read(&full) {
                        if sha256_bytes(&cur_bytes) == pre_hash {
                            continue; // untouched pre-existing dirty file
                        }
                    }
                } else if pi["missing"].as_bool() == Some(true) && !full.exists() {
                    continue;
                }
            }

            let status = if xy == "??" || xy.contains('A') {
                if pre_info.is_some() || pre_dir_files.contains_key(&rel) {
                    "M"
                } else {
                    "A"
                }
            } else if xy.contains('D') || !full.exists() {
                "D"
            } else if xy.contains('R') {
                "R"
            } else {
                "M"
            };

            let pre_existed = if status == "A" {
                0
            } else if pre_info.is_some() {
                1
            } else if let Some(ph) = &pre_head_oid {
                git_out(&working_dir, &["cat-file", "-e", &format!("{ph}:{rel}")]).is_ok() as i32
            } else {
                0
            };

            let pre_backup_path = pre_info.and_then(|pi| pi["backup"].as_str()).map(String::from);

            v.conn().execute(
                "INSERT OR REPLACE INTO am_run_snapshot_file(snapshot_id, repo, rel_path, status, pre_existed, pre_backup_path, review_status, updated_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, 'pending', ?7)",
                params![snap_id, repo_s, rel, status, pre_existed, pre_backup_path, ts],
            )?;
            total_changed += 1;
        }
    }

    let final_status = if total_changed > 0 { "active" } else { "empty" };
    v.conn().execute(
        "UPDATE am_run_snapshot SET status = ?2, finished_at = ?3 WHERE id = ?1",
        params![snap_id, final_status, ts],
    )?;
    Ok(total_changed)
}

pub fn active_snapshots_for_session(v: &Vault, session_id: &str) -> Result<Vec<Value>> {
    let c = v.conn();
    let mut st = c.prepare(
        "SELECT s.id, s.ticket_id, s.plan_id, s.agent, s.mode, s.status, s.created_at, s.finished_at,
                (SELECT COUNT(*) FROM am_run_snapshot_file f WHERE f.snapshot_id = s.id AND f.review_status != 'rejected') AS live_files
         FROM am_run_snapshot s
         WHERE s.session_id = ?1 AND s.status IN ('active', 'rewound', 'committed')
         ORDER BY s.created_at DESC LIMIT 20",
    )?;
    let rows = st.query_map(params![session_id], |r| {
        Ok(json!({
            "id": r.get::<_, String>(0)?,
            "ticketId": r.get::<_, String>(1)?,
            "planId": r.get::<_, Option<String>>(2)?,
            "agent": r.get::<_, String>(3)?,
            "mode": r.get::<_, String>(4)?,
            "status": r.get::<_, String>(5)?,
            "createdAt": r.get::<_, String>(6)?,
            "finishedAt": r.get::<_, Option<String>>(7)?,
            "fileCount": r.get::<_, i64>(8)?,
        }))
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// Active `inplace` snapshot bundles for `session_id` (only `status = 'active'` with unreviewed or
/// pending/accepted files) so `worktree_diff` can present exact in-place run diffs in `Changes`.
pub fn inplace_bundles_for_session(v: &Vault, session_id: &str) -> Result<Vec<SnapshotRepoBundle>> {
    let snaps: Vec<(String, String, Option<String>, String, String)> = {
        let c = v.conn();
        let mut st = c.prepare(
            "SELECT id, ticket_id, plan_id, agent, mode
             FROM am_run_snapshot
             WHERE session_id = ?1 AND mode = 'inplace' AND status = 'active'
             ORDER BY created_at DESC",
        )?;
        let rows = st.query_map(params![session_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };

    let mut bundles = vec![];
    for (snap_id, ticket_id, plan_id, agent, mode) in snaps {
        let repos: Vec<(String, String, String, Option<String>)> = {
            let c = v.conn();
            let mut st = c.prepare(
                "SELECT repo, worktree_path, branch, pre_head_oid FROM am_run_snapshot_repo WHERE snapshot_id = ?1",
            )?;
            let rows = st.query_map(params![snap_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };

        for (repo_s, working_s, branch, pre_head_oid) in repos {
            let files: Vec<SnapshotFileRecord> = {
                let c = v.conn();
                let mut st = c.prepare(
                    "SELECT rel_path, status, pre_existed, pre_backup_path, review_status
                     FROM am_run_snapshot_file
                     WHERE snapshot_id = ?1 AND repo = ?2 AND review_status != 'rejected'
                     ORDER BY rel_path",
                )?;
                let rows = st.query_map(params![snap_id, repo_s], |r| {
                    Ok(SnapshotFileRecord {
                        snapshot_id: snap_id.clone(),
                        repo: repo_s.clone(),
                        rel_path: r.get(0)?,
                        status: r.get(1)?,
                        pre_existed: r.get::<_, i32>(2)? != 0,
                        pre_backup_path: r.get(3)?,
                        review_status: r.get(4)?,
                    })
                })?;
                rows.collect::<std::result::Result<Vec<_>, _>>()?
            };
            if files.is_empty() {
                continue;
            }
            bundles.push(SnapshotRepoBundle {
                snapshot_id: snap_id.clone(),
                ticket_id: ticket_id.clone(),
                plan_id: plan_id.clone(),
                agent: agent.clone(),
                mode: mode.clone(),
                repo: PathBuf::from(&repo_s),
                working_dir: PathBuf::from(&working_s),
                branch,
                pre_head_oid,
                files,
            });
        }
    }
    Ok(bundles)
}

/// Compute unified git diff bytes for one file inside an in-place snapshot.
pub fn diff_bytes_for_snapshot_file(repo: &Path, pre_head_oid: Option<&str>, f: &SnapshotFileRecord) -> Result<Vec<u8>> {
    let full = repo.join(&f.rel_path);
    if let Some(bak) = &f.pre_backup_path {
        let bak_path = Path::new(bak);
        if bak_path.is_file() {
            return no_index_diff(Some(bak_path), full.is_file().then_some(full.as_path()), &f.rel_path);
        }
    }
    if f.status == "A" && !f.pre_existed {
        return no_index_diff(None, full.is_file().then_some(full.as_path()), &f.rel_path);
    }
    if let Some(ph) = pre_head_oid {
        let out = git_bytes(repo, &["diff", "--no-color", "-U3", ph, "--", &f.rel_path])?;
        if !out.is_empty() {
            return Ok(out);
        }
    }
    Ok(vec![])
}

/// Read `(before_bytes, after_bytes)` for a file in an active in-place snapshot.
pub fn read_snapshot_file_pair(
    v: &Vault,
    session_id: &str,
    repo: &str,
    rel_path: &str,
) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
    let rel = ensure_safe_rel_path(rel_path)?;
    let canon = std::fs::canonicalize(repo).unwrap_or_else(|_| PathBuf::from(repo));
    let bundles = inplace_bundles_for_session(v, session_id)?;
    let Some(bundle) = bundles.into_iter().find(|b| {
        (b.repo == canon || b.repo.to_string_lossy() == repo) && b.files.iter().any(|f| f.rel_path == rel)
    }) else {
        return Ok(None);
    };
    let f = bundle.files.iter().find(|f| f.rel_path == rel).unwrap();

    let before = if !f.pre_existed {
        vec![]
    } else if let Some(bak) = &f.pre_backup_path {
        std::fs::read(bak).unwrap_or_default()
    } else if let Some(ph) = &bundle.pre_head_oid {
        git_bytes(&bundle.repo, &["show", &format!("{ph}:{rel}")]).unwrap_or_default()
    } else {
        vec![]
    };

    let full = bundle.repo.join(rel);
    let after = if f.status == "D" || !full.is_file() {
        vec![]
    } else {
        std::fs::read(&full).unwrap_or_default()
    };
    Ok(Some((before, after)))
}

fn no_index_diff(before: Option<&Path>, after: Option<&Path>, rel: &str) -> Result<Vec<u8>> {
    let a = before.map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| "/dev/null".to_string());
    let b = after.map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| "/dev/null".to_string());
    let out = Command::new("git")
        .args(["diff", "--no-index", "--no-color", "-U3", "--", &a, &b])
        .output()?;
    // `git diff --no-index` returns exit 1 when differences exist
    if !out.status.success() && out.status.code() != Some(1) {
        bail!("git diff --no-index failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut fixed = Vec::with_capacity(text.len() + 64);
    for line in text.lines() {
        if line.starts_with("diff --git ") {
            fixed.push(format!("diff --git a/{rel} b/{rel}"));
        } else if line.starts_with("--- ") && before.is_some() {
            fixed.push(format!("--- a/{rel}"));
        } else if line.starts_with("+++ ") && after.is_some() {
            fixed.push(format!("+++ b/{rel}"));
        } else {
            fixed.push(line.to_string());
        }
    }
    if fixed.is_empty() {
        return Ok(vec![]);
    }
    Ok(format!("{}\n", fixed.join("\n")).into_bytes())
}

fn restore_snapshot_file(repo: &Path, pre_head_oid: Option<&str>, f: &SnapshotFileRecord) -> Result<()> {
    let full = repo.join(&f.rel_path);
    if !f.pre_existed {
        if full.is_file() || full.is_symlink() {
            std::fs::remove_file(&full)?;
            // Clean empty directories created by the agent without crossing repo root
            let mut cur = full.parent();
            while let Some(dir) = cur {
                if dir == repo {
                    break;
                }
                let empty = std::fs::read_dir(dir).map(|mut d| d.next().is_none()).unwrap_or(false);
                if empty {
                    let _ = std::fs::remove_dir(dir);
                    cur = dir.parent();
                } else {
                    break;
                }
            }
        }
        return Ok(());
    }
    if let Some(bak) = &f.pre_backup_path {
        let bak_path = Path::new(bak);
        if bak_path.is_file() {
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(bak_path, &full)?;
            return Ok(());
        }
    }
    let Some(ph) = pre_head_oid else {
        bail!("cannot restore '{}': missing pre-run HEAD oid and backup", f.rel_path);
    };
    git_bytes(repo, &["checkout", ph, "--", &f.rel_path])?;
    Ok(())
}

/// Apply accept or reject on a single file in an active in-place snapshot. Returns `true` if handled.
pub fn review_inplace_file(v: &Vault, session_id: &str, repo: &str, rel_path: &str, action: &str) -> Result<bool> {
    let rel = ensure_safe_rel_path(rel_path)?;
    let canon_repo = std::fs::canonicalize(repo).unwrap_or_else(|_| PathBuf::from(repo));
    let repo_s = canon_repo.to_string_lossy().to_string();

    let bundles = inplace_bundles_for_session(v, session_id)?;
    let mut matched = vec![];
    for b in bundles {
        if b.repo == canon_repo || b.repo.to_string_lossy() == repo {
            for f in b.files {
                if f.rel_path == rel {
                    matched.push((b.repo.clone(), b.pre_head_oid.clone(), f));
                }
            }
        }
    }
    if matched.is_empty() {
        return Ok(false);
    }

    let ts = now();
    if action == "accept" {
        for (rpath, _, f) in &matched {
            v.conn().execute(
                "UPDATE am_run_snapshot_file SET review_status = 'accepted', updated_at = ?4
                 WHERE snapshot_id = ?1 AND repo = ?2 AND rel_path = ?3",
                params![f.snapshot_id, rpath.to_string_lossy().to_string(), rel, ts],
            )?;
        }
        record_approved_file(v, session_id, &repo_s, rel)?;
    } else {
        if let Some((rpath, pre_head, f)) = matched.last() {
            restore_snapshot_file(rpath, pre_head.as_deref(), f)?;
        }
        for (rpath, _, f) in &matched {
            v.conn().execute(
                "UPDATE am_run_snapshot_file SET review_status = 'rejected', updated_at = ?4
                 WHERE snapshot_id = ?1 AND repo = ?2 AND rel_path = ?3",
                params![f.snapshot_id, rpath.to_string_lossy().to_string(), rel, ts],
            )?;
        }
        clear_approved_files(v, session_id, &repo_s, &[rel.to_string()])?;
    }
    Ok(true)
}

/// Apply accept or reject on a single hunk in an active in-place snapshot. Returns `true` if handled.
pub fn review_inplace_hunk(v: &Vault, session_id: &str, repo: &str, rel_path: &str, raw_patch: &str, action: &str) -> Result<bool> {
    let rel = ensure_safe_rel_path(rel_path)?;
    let canon_repo = std::fs::canonicalize(repo).unwrap_or_else(|_| PathBuf::from(repo));
    let bundles = inplace_bundles_for_session(v, session_id)?;
    let Some(bundle) = bundles.into_iter().find(|b| {
        (b.repo == canon_repo || b.repo.to_string_lossy() == repo) && b.files.iter().any(|f| f.rel_path == rel)
    }) else {
        return Ok(false);
    };

    let ts = now();
    let repo_s = bundle.repo.to_string_lossy().to_string();
    if action == "accept" {
        // Edit is already on disk in-place; record as accepted / approved
        v.conn().execute(
            "UPDATE am_run_snapshot_file SET review_status = 'accepted', updated_at = ?4
             WHERE snapshot_id = ?1 AND repo = ?2 AND rel_path = ?3",
            params![bundle.snapshot_id, repo_s, rel, ts],
        )?;
        record_approved_file(v, session_id, &repo_s, rel)?;
    } else {
        // Reverse-apply just this hunk on disk
        let mut child = Command::new("git")
            .arg("-C")
            .arg(&bundle.repo)
            .args(["apply", "-R", "--unidiff-zero"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(raw_patch.as_bytes())?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            // Retry without --unidiff-zero for standard context hunks
            let mut child2 = Command::new("git")
                .arg("-C")
                .arg(&bundle.repo)
                .args(["apply", "-R"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            if let Some(mut stdin) = child2.stdin.take() {
                stdin.write_all(raw_patch.as_bytes())?;
            }
            let out2 = child2.wait_with_output()?;
            if !out2.status.success() {
                bail!("failed to revert hunk on '{rel}': {}", String::from_utf8_lossy(&out2.stderr).trim());
            }
        }
        // If file now matches pre-run state completely, mark rejected
        if let Some(f) = bundle.files.iter().find(|f| f.rel_path == rel) {
            let remaining = diff_bytes_for_snapshot_file(&bundle.repo, bundle.pre_head_oid.as_deref(), f).unwrap_or_default();
            if remaining.is_empty() {
                v.conn().execute(
                    "UPDATE am_run_snapshot_file SET review_status = 'rejected', updated_at = ?4
                     WHERE snapshot_id = ?1 AND repo = ?2 AND rel_path = ?3",
                    params![bundle.snapshot_id, repo_s, rel, ts],
                )?;
                clear_approved_files(v, session_id, &repo_s, &[rel.to_string()])?;
            }
        }
    }
    Ok(true)
}

/// Bulk accept or reject all active in-place snapshot files for `repo`. Returns `true` if handled.
pub fn review_inplace_all(v: &Vault, session_id: &str, repo: &str, action: &str) -> Result<bool> {
    let canon_repo = std::fs::canonicalize(repo).unwrap_or_else(|_| PathBuf::from(repo));
    let bundles = inplace_bundles_for_session(v, session_id)?;
    let matching: Vec<SnapshotRepoBundle> = bundles
        .into_iter()
        .filter(|b| b.repo == canon_repo || b.repo.to_string_lossy() == repo)
        .collect();
    if matching.is_empty() {
        return Ok(false);
    }
    let ts = now();
    let repo_s = matching[0].repo.to_string_lossy().to_string();
    let mut paths = vec![];
    for b in &matching {
        for f in &b.files {
            if action == "reject" {
                restore_snapshot_file(&b.repo, b.pre_head_oid.as_deref(), f)?;
            }
            let next_st = if action == "accept" { "accepted" } else { "rejected" };
            v.conn().execute(
                "UPDATE am_run_snapshot_file SET review_status = ?4, updated_at = ?5
                 WHERE snapshot_id = ?1 AND repo = ?2 AND rel_path = ?3",
                params![b.snapshot_id, repo_s, f.rel_path, next_st, ts],
            )?;
            paths.push(f.rel_path.clone());
        }
    }
    if action == "accept" {
        for p in &paths {
            record_approved_file(v, session_id, &repo_s, p)?;
        }
    } else {
        clear_approved_files(v, session_id, &repo_s, &paths)?;
    }
    Ok(true)
}

/// Rewind an entire snapshot (`worktree` OR `inplace`) across root + all submodules back to the
/// exact pre-run state, resetting the linked plan back to `ready` with pre-run todo statuses.
pub fn rewind_snapshot(v: &Vault, session_id: &str, snapshot_id: &str) -> Result<Value> {
    let snap: Option<(String, String, Option<String>, Option<String>, String, String)> = {
        let c = v.conn();
        c.query_row(
            "SELECT session_id, ticket_id, plan_id, pre_todos_json, mode, status FROM am_run_snapshot WHERE id = ?1",
            params![snapshot_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()?
    };
    let Some((snap_sess, _ticket_id, plan_id, pre_todos_json, mode, snap_status)) = snap else {
        bail!("snapshot '{snapshot_id}' not found");
    };
    if snap_sess != session_id {
        bail!("snapshot '{snapshot_id}' does not belong to thread {session_id}");
    }
    if snap_status == "rewound" {
        bail!("snapshot '{snapshot_id}' was already rewound");
    }

    let repos: Vec<(String, String, Option<String>)> = {
        let c = v.conn();
        let mut st = c.prepare(
            "SELECT repo, worktree_path, pre_head_oid FROM am_run_snapshot_repo WHERE snapshot_id = ?1",
        )?;
        let rows = st.query_map(params![snapshot_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };

    let mut restored_count = 0usize;
    let ts = now();

    for (repo_s, working_s, pre_head_oid) in &repos {
        let target_dir = if mode == "worktree" {
            PathBuf::from(working_s)
        } else {
            PathBuf::from(repo_s)
        };
        let files: Vec<SnapshotFileRecord> = {
            let c = v.conn();
            let mut st = c.prepare(
                "SELECT rel_path, status, pre_existed, pre_backup_path, review_status
                 FROM am_run_snapshot_file
                 WHERE snapshot_id = ?1 AND repo = ?2",
            )?;
            let rows = st.query_map(params![snapshot_id, repo_s], |r| {
                Ok(SnapshotFileRecord {
                    snapshot_id: snapshot_id.to_string(),
                    repo: repo_s.clone(),
                    rel_path: r.get(0)?,
                    status: r.get(1)?,
                    pre_existed: r.get::<_, i32>(2)? != 0,
                    pre_backup_path: r.get(3)?,
                    review_status: r.get(4)?,
                })
            })?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };

        let mut rels = vec![];
        for f in &files {
            if f.review_status != "rejected" && target_dir.is_dir() {
                // If worktree files were already accepted into main repo, restore main repo too
                if mode == "worktree" && f.review_status == "accepted" {
                    let main_dir = PathBuf::from(repo_s);
                    if main_dir.is_dir() {
                        let _ = restore_snapshot_file(&main_dir, pre_head_oid.as_deref(), f);
                    }
                }
                restore_snapshot_file(&target_dir, pre_head_oid.as_deref(), f)?;
                restored_count += 1;
            }
            rels.push(f.rel_path.clone());
        }

        if mode == "worktree" && target_dir.is_dir() {
            if let Some(ph) = pre_head_oid {
                if git_out(&target_dir, &["rev-parse", "HEAD"]).ok().as_deref() != Some(ph.as_str()) {
                    let _ = git_out(&target_dir, &["reset", "--hard", ph]);
                }
            }
        }

        v.conn().execute(
            "UPDATE am_run_snapshot_file SET review_status = 'rejected', updated_at = ?3
             WHERE snapshot_id = ?1 AND repo = ?2",
            params![snapshot_id, repo_s, ts],
        )?;
        clear_approved_files(v, session_id, repo_s, &rels)?;
    }

    v.conn().execute(
        "UPDATE am_run_snapshot SET status = 'rewound', finished_at = COALESCE(finished_at, ?2) WHERE id = ?1",
        params![snapshot_id, ts],
    )?;

    if let Some(pid) = plan_id.as_deref() {
        let mut patch = serde_json::Map::new();
        patch.insert("status".into(), json!("ready"));
        if let Some(raw_todos) = pre_todos_json.as_deref() {
            if let Ok(todos_val) = serde_json::from_str::<Value>(raw_todos) {
                if let Some(arr) = todos_val.as_array() {
                    let updates: Vec<Value> = arr
                        .iter()
                        .filter_map(|td| {
                            Some(json!({
                                "id": td["id"].as_str()?,
                                "status": td["status"].as_str().unwrap_or("pending"),
                            }))
                        })
                        .collect();
                    if !updates.is_empty() {
                        patch.insert("todoStatus".into(), Value::Array(updates));
                    }
                }
            }
        }
        let _ = v.update_plan(pid, &Value::Object(patch));
    }

    if let Ok(Some(room)) = v.session_room(session_id) {
        let _ = v.record_thread_fact(
            session_id,
            &room,
            "decision",
            &format!("User rewound run snapshot {snapshot_id} ({restored_count} file(s) restored to pre-run state)"),
            None,
        );
    }

    Ok(json!({
        "snapshotId": snapshot_id,
        "restoredFiles": restored_count,
        "planId": plan_id,
    }))
}

pub fn record_approved_file(v: &Vault, session_id: &str, repo: &str, rel_path: &str) -> Result<()> {
    let canon = std::fs::canonicalize(repo).unwrap_or_else(|_| PathBuf::from(repo));
    let repo_s = canon.to_string_lossy().to_string();
    v.conn().execute(
        "INSERT OR REPLACE INTO am_repo_approved(session_id, repo, rel_path, updated_at) VALUES(?1, ?2, ?3, ?4)",
        params![session_id, repo_s, rel_path, now()],
    )?;
    Ok(())
}

pub fn approved_files_for_repo(v: &Vault, session_id: &str, repo: &str) -> Result<Vec<String>> {
    let canon = std::fs::canonicalize(repo).unwrap_or_else(|_| PathBuf::from(repo));
    let repo_s = canon.to_string_lossy().to_string();
    let c = v.conn();
    let mut st = c.prepare(
        "SELECT rel_path FROM am_repo_approved WHERE session_id = ?1 AND (repo = ?2 OR repo = ?3) ORDER BY rel_path",
    )?;
    let rows = st.query_map(params![session_id, repo_s, repo], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

pub fn clear_approved_files(v: &Vault, session_id: &str, repo: &str, files: &[String]) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let canon = std::fs::canonicalize(repo).unwrap_or_else(|_| PathBuf::from(repo));
    let repo_s = canon.to_string_lossy().to_string();
    let c = v.conn();
    for f in files {
        c.execute(
            "DELETE FROM am_repo_approved WHERE session_id = ?1 AND (repo = ?2 OR repo = ?3) AND rel_path = ?4",
            params![session_id, repo_s, repo, f],
        )?;
    }
    Ok(())
}

pub fn mark_snapshot_committed(v: &Vault, session_id: &str, repo: &str, files: &[String]) -> Result<()> {
    let canon = std::fs::canonicalize(repo).unwrap_or_else(|_| PathBuf::from(repo));
    let repo_s = canon.to_string_lossy().to_string();
    let ts = now();
    {
        let c = v.conn();
        for f in files {
            c.execute(
                "UPDATE am_run_snapshot_file SET review_status = 'committed', updated_at = ?4
                 WHERE repo IN (?1, ?2) AND rel_path = ?3
                   AND snapshot_id IN (SELECT id FROM am_run_snapshot WHERE session_id = ?5 AND status = 'active')",
                params![repo_s, repo, f, ts, session_id],
            )?;
        }
        // Any active snapshot whose files are now all committed/rejected transitions to 'committed'
        c.execute(
            "UPDATE am_run_snapshot SET status = 'committed'
             WHERE session_id = ?1 AND status = 'active'
               AND NOT EXISTS (
                 SELECT 1 FROM am_run_snapshot_file f
                 WHERE f.snapshot_id = am_run_snapshot.id AND f.review_status IN ('pending', 'accepted')
               )",
            params![session_id],
        )?;
    }
    clear_approved_files(v, session_id, &repo_s, files)?;
    Ok(())
}
