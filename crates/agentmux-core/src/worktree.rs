//! Plan-to-Worktree isolation, verification, and PR-style diff review (Phase 2 + PR Review).
//!
//! Wraps [`crate::checkout`] with:
//! - High-level worktree provisioning (`ensure_worktree`)
//! - `.agentmux/check` verification (`run_verify_hook`)
//! - Summary stats (`worktree_diff_summary`)
//! - Structured unified diff parsing (`worktree_diff`) and safe per-file / per-hunk / bulk
//!   Accept (unstaged into main checkout) & Reject (`review_file`, `review_hunk`, `review_all`).

use crate::checkout::{self, Checkout, CheckoutRecord};
use crate::vault::Vault;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug)]
pub struct VerifyOutput {
    pub passed: bool,
    pub output: String,
}

#[derive(Clone, Debug)]
struct DiffLine {
    kind: &'static str, // "add" | "del" | "ctx" | "meta"
    old_line: Option<usize>,
    new_line: Option<usize>,
    text: String,
}

#[derive(Clone, Debug)]
struct DiffHunk {
    index: usize,
    header: String,
    old_start: usize,
    old_count: usize,
    new_start: usize,
    new_count: usize,
    additions: usize,
    deletions: usize,
    lines: Vec<DiffLine>,
    raw_patch: String,
}

#[derive(Clone, Debug)]
struct ParsedFileDiff {
    path: String,
    old_path: Option<String>,
    binary: bool,
    additions: usize,
    deletions: usize,
    hunks: Vec<DiffHunk>,
}

/// Ensure an isolated git worktree exists for `(repo_root, session_id)` without holding an
/// active ticket lease (each woken agent acquires and releases its own per-ticket lease via
/// [`checkout::prepare`] / [`checkout::finish`]). Returns `None` if `repo_root` is not inside a
/// git repository.
pub fn ensure_worktree(v: &Vault, repo_root: &Path, session_id: &str) -> Result<Option<(PathBuf, String)>> {
    let probe_ticket = format!("probe-{}", crate::vault::new_id("wt"));
    let Some(co) = checkout::prepare(v, session_id, &repo_root.to_string_lossy(), &probe_ticket, 5)? else {
        return Ok(None);
    };
    let path = co.path.clone();
    let branch = co.branch.clone();
    let _ = checkout::finish(v, &co, &probe_ticket);
    Ok(Some((path, branch)))
}

/// Run `<repo>/.agentmux/check` in `worktree` if present, returning `VerifyOutput`.
pub fn run_verify_hook(worktree: &Path, branch: &str, files: &[String]) -> Option<VerifyOutput> {
    let co = Checkout {
        path: worktree.to_path_buf(),
        branch: branch.to_string(),
        env: vec![],
    };
    checkout::project_check(&co, files).map(|(passed, output)| VerifyOutput { passed, output })
}

/// Capture `git status --porcelain` and `git diff --stat` inside `worktree` so callers (and Grok)
/// receive exact changed files and diff stats without guessing.
pub fn worktree_diff_summary(worktree: &Path) -> Result<Value> {
    if !worktree.is_dir() {
        return Err(anyhow!("worktree does not exist: {}", worktree.display()));
    }
    let branch = git_out(worktree, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    let status_out = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["status", "--porcelain"])
        .output()?;
    let status_raw = String::from_utf8_lossy(&status_out.stdout);
    let files_changed: Vec<String> = status_raw
        .lines()
        .filter_map(|l| l.get(3..).map(|f| f.trim().to_string()).filter(|f| !f.is_empty()))
        .collect();

    let diff_out = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["diff", "--stat"])
        .output()?;
    let diff_stat = crate::memory::clip(String::from_utf8_lossy(&diff_out.stdout).trim(), 2000);

    Ok(json!({
        "worktree": worktree.to_string_lossy(),
        "branch": branch,
        "filesChanged": files_changed,
        "diffStat": diff_stat,
    }))
}

// ───────── PR-style diff viewer & file/hunk review engine ─────────

fn git_out(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

fn git_apply_stdin(dir: &Path, args: &[&str], patch: &[u8]) -> Result<()> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(patch)?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        bail!("{msg}");
    }
    Ok(())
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

/// Porcelain entry from `git status --porcelain -z -uall`.
#[derive(Clone, Debug)]
struct StatusEntry {
    xy: String,
    path: String,
    old_path: Option<String>,
}

fn status_entries(wt: &Path, path_filter: Option<&str>) -> Result<Vec<StatusEntry>> {
    let mut args = vec!["status", "--porcelain", "-z", "-uall"];
    if let Some(pf) = path_filter {
        args.push("--");
        args.push(pf);
    }
    let out = git_bytes(wt, &args)?;
    let mut it = out.split(|b| *b == 0).filter(|s| !s.is_empty());
    let mut res = vec![];
    while let Some(raw) = it.next() {
        let s = String::from_utf8_lossy(raw);
        if s.len() < 4 {
            continue;
        }
        let xy = s[..2].to_string();
        let path = s[3..].to_string();
        let old_path = if xy.starts_with('R') || xy.starts_with('C') {
            it.next().map(|o| String::from_utf8_lossy(o).to_string())
        } else {
            None
        };
        res.push(StatusEntry { xy, path, old_path });
    }
    Ok(res)
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize, usize, usize)> {
    // @@ -12,4 +12,6 @@ optional context
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let (old_s, new_s) = ranges.split_once(" +")?;
    let parse_pair = |p: &str| -> Option<(usize, usize)> {
        if let Some((a, b)) = p.split_once(',') {
            Some((a.parse().ok()?, b.parse().ok()?))
        } else {
            Some((p.parse().ok()?, 1))
        }
    };
    let (os, oc) = parse_pair(old_s)?;
    let (ns, nc) = parse_pair(new_s)?;
    Some((os, oc, ns, nc))
}

fn parse_git_path(prefixed: &str, prefix: &str) -> Option<String> {
    let s = prefixed.trim();
    if s == "/dev/null" {
        return None;
    }
    let unquoted = if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        &s[1..s.len() - 1]
    } else {
        s
    };
    Some(unquoted.strip_prefix(prefix).unwrap_or(unquoted).to_string())
}

fn parse_unified_diff(diff_text: &str) -> Vec<ParsedFileDiff> {
    let mut files = vec![];
    let mut sections: Vec<Vec<&str>> = vec![];
    for line in diff_text.lines() {
        if line.starts_with("diff --git ") {
            sections.push(vec![line]);
        } else if let Some(cur) = sections.last_mut() {
            cur.push(line);
        }
    }

    for sec in sections {
        let mut header_lines: Vec<&str> = vec![];
        let mut idx = 0usize;
        let mut minus_path: Option<String> = None;
        let mut plus_path: Option<String> = None;
        let mut rename_from: Option<String> = None;
        let mut rename_to: Option<String> = None;
        let mut binary = false;

        while idx < sec.len() && !sec[idx].starts_with("@@ ") {
            let l = sec[idx];
            if l.starts_with("--- ") {
                minus_path = parse_git_path(&l[4..], "a/");
            } else if l.starts_with("+++ ") {
                plus_path = parse_git_path(&l[4..], "b/");
            } else if let Some(rf) = l.strip_prefix("rename from ") {
                rename_from = Some(rf.to_string());
            } else if let Some(rt) = l.strip_prefix("rename to ") {
                rename_to = Some(rt.to_string());
            } else if l.starts_with("Binary files ") || l == "GIT binary patch" {
                binary = true;
            }
            header_lines.push(l);
            idx += 1;
        }

        let path = plus_path
            .clone()
            .or_else(|| rename_to.clone())
            .or_else(|| minus_path.clone())
            .or_else(|| {
                sec.first()
                    .and_then(|l| l.strip_prefix("diff --git "))
                    .and_then(|rest| rest.split(" b/").nth(1))
                    .map(String::from)
            })
            .unwrap_or_default();
        if path.is_empty() {
            continue;
        }
        let old_path = rename_from.or_else(|| {
            if plus_path.is_some() && minus_path.as_deref() != plus_path.as_deref() {
                minus_path
            } else {
                None
            }
        });

        let header_prefix = header_lines.join("\n");
        let mut hunks = vec![];
        let mut total_add = 0usize;
        let mut total_del = 0usize;

        while idx < sec.len() {
            let h_line = sec[idx];
            if !h_line.starts_with("@@ ") {
                idx += 1;
                continue;
            }
            let (os, oc, ns, nc) = parse_hunk_header(h_line).unwrap_or((1, 0, 1, 0));
            let mut old_ln = os;
            let mut new_ln = ns;
            let mut lines = vec![];
            let mut hunk_raw = vec![h_line];
            let mut h_add = 0usize;
            let mut h_del = 0usize;
            idx += 1;
            while idx < sec.len() && !sec[idx].starts_with("@@ ") {
                let l = sec[idx];
                hunk_raw.push(l);
                if let Some(rest) = l.strip_prefix('+') {
                    lines.push(DiffLine {
                        kind: "add",
                        old_line: None,
                        new_line: Some(new_ln),
                        text: rest.to_string(),
                    });
                    new_ln += 1;
                    h_add += 1;
                } else if let Some(rest) = l.strip_prefix('-') {
                    lines.push(DiffLine {
                        kind: "del",
                        old_line: Some(old_ln),
                        new_line: None,
                        text: rest.to_string(),
                    });
                    old_ln += 1;
                    h_del += 1;
                } else if let Some(rest) = l.strip_prefix(' ') {
                    lines.push(DiffLine {
                        kind: "ctx",
                        old_line: Some(old_ln),
                        new_line: Some(new_ln),
                        text: rest.to_string(),
                    });
                    old_ln += 1;
                    new_ln += 1;
                } else {
                    lines.push(DiffLine {
                        kind: "meta",
                        old_line: None,
                        new_line: None,
                        text: l.to_string(),
                    });
                }
                idx += 1;
            }
            total_add += h_add;
            total_del += h_del;
            let raw_patch = format!("{header_prefix}\n{}\n", hunk_raw.join("\n"));
            hunks.push(DiffHunk {
                index: hunks.len(),
                header: h_line.to_string(),
                old_start: os,
                old_count: oc,
                new_start: ns,
                new_count: nc,
                additions: h_add,
                deletions: h_del,
                lines,
                raw_patch,
            });
        }

        files.push(ParsedFileDiff {
            path,
            old_path,
            binary,
            additions: total_add,
            deletions: total_del,
            hunks,
        });
    }
    files
}

fn untracked_file_diff(wt: &Path, rel: &str) -> ParsedFileDiff {
    let full = wt.join(rel);
    let Ok(bytes) = std::fs::read(&full) else {
        return ParsedFileDiff {
            path: rel.to_string(),
            old_path: None,
            binary: true,
            additions: 0,
            deletions: 0,
            hunks: vec![],
        };
    };
    const MAX_PREVIEW_BYTES: usize = 512 * 1024;
    if bytes.len() > MAX_PREVIEW_BYTES || bytes.contains(&0) {
        return ParsedFileDiff {
            path: rel.to_string(),
            old_path: None,
            binary: true,
            additions: 0,
            deletions: 0,
            hunks: vec![],
        };
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return ParsedFileDiff {
            path: rel.to_string(),
            old_path: None,
            binary: true,
            additions: 0,
            deletions: 0,
            hunks: vec![],
        };
    };
    let text_lines: Vec<&str> = text.lines().collect();
    let count = text_lines.len();
    let lines: Vec<DiffLine> = text_lines
        .iter()
        .enumerate()
        .map(|(i, l)| DiffLine {
            kind: "add",
            old_line: None,
            new_line: Some(i + 1),
            text: (*l).to_string(),
        })
        .collect();
    let header = format!("@@ -0,0 +1,{count} @@");
    let body = text_lines.iter().map(|l| format!("+{l}")).collect::<Vec<_>>().join("\n");
    let raw_patch = format!("diff --git a/{rel} b/{rel}\nnew file mode 100644\n--- /dev/null\n+++ b/{rel}\n{header}\n{body}\n");
    ParsedFileDiff {
        path: rel.to_string(),
        old_path: None,
        binary: false,
        additions: count,
        deletions: 0,
        hunks: if count == 0 {
            vec![]
        } else {
            vec![DiffHunk {
                index: 0,
                header,
                old_start: 0,
                old_count: 0,
                new_start: 1,
                new_count: count,
                additions: count,
                deletions: 0,
                lines,
                raw_patch,
            }]
        },
    }
}

fn latest_check_for_session(v: &Vault, session_id: &str, wt: &Path) -> Option<Value> {
    let wt_str = wt.to_string_lossy().to_string();
    let c = v.conn();
    let raw: Option<String> = c
        .query_row(
            "SELECT r.usage FROM am_run r
             JOIN tickets t ON t.id = r.ticket_id
             WHERE t.session_id = ?1
               AND json_extract(r.usage, '$.projectCheck') IS NOT NULL
               AND (json_extract(r.usage, '$.worktree') = ?2 OR json_extract(r.usage, '$.worktree') IS NULL)
             ORDER BY r.id DESC LIMIT 1",
            rusqlite::params![session_id, wt_str],
            |r| r.get(0),
        )
        .ok()
        .flatten();
    raw.and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|u| u.get("projectCheck").cloned())
        .filter(|v| !v.is_null())
}

fn checkouts_for_session(v: &Vault, session_id: &str) -> Result<Vec<CheckoutRecord>> {
    let mut records = checkout::all_for_session(v, session_id)?;
    if let Some(app) = v.approval(session_id)? {
        if let Some(wp) = app["worktreePath"].as_str().filter(|p| !p.is_empty()) {
            let wp_buf = PathBuf::from(wp);
            if wp_buf.is_dir() && !records.iter().any(|r| r.path == wp_buf) {
                if let Ok(common) = git_out(&wp_buf, &["rev-parse", "--path-format=absolute", "--git-common-dir"]) {
                    if let Some(repo) = Path::new(&common).parent() {
                        let branch = git_out(&wp_buf, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
                        records.push(CheckoutRecord {
                            repo: repo.to_path_buf(),
                            path: wp_buf,
                            branch,
                            base_oid: None,
                        });
                    }
                }
            }
        }
    }
    Ok(records)
}

fn require_repo_checkout(v: &Vault, session_id: &str, repo: &str) -> Result<CheckoutRecord> {
    let records = checkouts_for_session(v, session_id)?;
    let target = Path::new(repo);
    let rec = records
        .into_iter()
        .find(|r| r.repo == target || r.repo.to_string_lossy() == repo || r.path == target)
        .ok_or_else(|| anyhow!("no active worktree found for repo '{repo}' in thread {session_id}"))?;
    if let Some(holder) = checkout::active_lease(v, &rec.path)? {
        bail!("worktree is currently locked by active agent run {holder}; wait for it to finish before reviewing");
    }
    Ok(rec)
}

fn diff_file_to_json(status: &str, f: ParsedFileDiff) -> Value {
    json!({
        "path": f.path,
        "oldPath": f.old_path,
        "status": status,
        "binary": f.binary,
        "additions": f.additions,
        "deletions": f.deletions,
        "hunks": f.hunks.into_iter().map(|h| json!({
            "index": h.index,
            "header": h.header,
            "oldStart": h.old_start,
            "oldCount": h.old_count,
            "newStart": h.new_start,
            "newCount": h.new_count,
            "additions": h.additions,
            "deletions": h.deletions,
            "lines": h.lines.into_iter().map(|l| json!({
                "kind": l.kind,
                "oldLine": l.old_line,
                "newLine": l.new_line,
                "text": l.text,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

fn status_code(xy: &str) -> &'static str {
    if xy == "??" || xy.contains('A') {
        "A"
    } else if xy.contains('D') {
        "D"
    } else if xy.contains('R') {
        "R"
    } else {
        "M"
    }
}

/// Inspect all pending worktree diffs across every repository touched by `session_id`.
pub fn worktree_diff(v: &Vault, session_id: &str) -> Result<Value> {
    let checkouts = checkouts_for_session(v, session_id)?;
    let mut repos = vec![];
    let mut total_files = 0usize;
    let mut total_additions = 0usize;
    let mut total_deletions = 0usize;

    for co in checkouts {
        let entries = status_entries(&co.path, None)?;
        let raw_diff = git_bytes(&co.path, &["diff", "--no-color", "-U3", "HEAD"]).unwrap_or_default();
        let parsed = parse_unified_diff(&String::from_utf8_lossy(&raw_diff));

        let mut files_json = vec![];
        let mut repo_adds = 0usize;
        let mut repo_dels = 0usize;

        for e in &entries {
            let st = status_code(&e.xy);
            let fdiff = if e.xy == "??" {
                untracked_file_diff(&co.path, &e.path)
            } else if let Some(found) = parsed.iter().find(|p| p.path == e.path).cloned() {
                found
            } else {
                ParsedFileDiff {
                    path: e.path.clone(),
                    old_path: e.old_path.clone(),
                    binary: false,
                    additions: 0,
                    deletions: 0,
                    hunks: vec![],
                }
            };
            repo_adds += fdiff.additions;
            repo_dels += fdiff.deletions;
            files_json.push(diff_file_to_json(st, fdiff));
        }

        total_files += files_json.len();
        total_additions += repo_adds;
        total_deletions += repo_dels;

        let lease = checkout::active_lease(v, &co.path).ok().flatten();
        let check = latest_check_for_session(v, session_id, &co.path);
        repos.push(json!({
            "repo": co.repo.to_string_lossy(),
            "repoName": co.repo.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
            "worktree": co.path.to_string_lossy(),
            "branch": co.branch,
            "baseOid": co.base_oid,
            "activeLease": lease,
            "latestCheck": check,
            "additions": repo_adds,
            "deletions": repo_dels,
            "files": files_json,
        }));
    }

    Ok(json!({
        "sessionId": session_id,
        "repos": repos,
        "totalFiles": total_files,
        "totalAdditions": total_additions,
        "totalDeletions": total_deletions,
    }))
}

fn wt_commit(wt: &Path, message: &str) -> Result<()> {
    let out = Command::new("git")
        .arg("-C")
        .arg(wt)
        .args([
            "-c",
            "user.name=AgentMux",
            "-c",
            "user.email=agentmux@local",
            "commit",
            "--no-verify",
            "-m",
            message,
        ])
        .output()?;
    if !out.status.success() {
        bail!(
            "git commit in worktree failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

fn check_untracked_accept(main_repo: &Path, wt: &Path, rel: &str) -> Result<()> {
    let src = wt.join(rel);
    if !src.is_file() {
        bail!("worktree file does not exist: {rel}");
    }
    let dst = main_repo.join(rel);
    if dst.exists() {
        let a = std::fs::read(&src)?;
        let b = std::fs::read(&dst)?;
        if a != b {
            bail!("conflict in main checkout: '{rel}' already exists with different content. Resolve or stash it before approving.");
        }
    }
    Ok(())
}

fn copy_untracked_to_main(main_repo: &Path, wt: &Path, rel: &str) -> Result<()> {
    let src = wt.join(rel);
    let dst = main_repo.join(rel);
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(&src, &dst)?;
    Ok(())
}

fn record_review_fact(v: &Vault, session_id: &str, wt: &Path, content: &str) {
    if let Ok(Some(room)) = v.session_room(session_id) {
        let head = git_out(wt, &["rev-parse", "--short", "HEAD"]).ok();
        let _ = v.record_thread_fact(session_id, &room, "decision", content, head.as_deref());
    }
}

/// Accept or reject all changes for a single `rel_path` in `repo`.
/// - `accept`: validates no conflict on main, applies **unstaged** into `repo`, and commits only
///   `rel_path` on the worktree's private branch so it clears from `Changes (N)`.
/// - `reject`: reverts `rel_path` inside the worktree and records a `decision` fact.
pub fn review_file(v: &Vault, session_id: &str, repo: &str, rel_path: &str, action: &str) -> Result<Value> {
    if !matches!(action, "accept" | "reject") {
        bail!("action must be 'accept' or 'reject'");
    }
    let rel = ensure_safe_rel_path(rel_path)?;
    let co = require_repo_checkout(v, session_id, repo)?;
    let entries = status_entries(&co.path, Some(rel))?;
    let entry = entries
        .into_iter()
        .find(|e| e.path == rel)
        .ok_or_else(|| anyhow!("no pending changes for '{rel}'"))?;

    if action == "accept" {
        if entry.xy == "??" {
            check_untracked_accept(&co.repo, &co.path, rel)?;
            copy_untracked_to_main(&co.repo, &co.path, rel)?;
        } else {
            let mut diff_args = vec!["diff", "--no-color", "--binary", "HEAD", "--"];
            if let Some(op) = &entry.old_path {
                diff_args.push(op.as_str());
            }
            diff_args.push(rel);
            let patch = git_bytes(&co.path, &diff_args)?;
            if patch.is_empty() {
                bail!("no pending tracked diff for '{rel}'");
            }
            git_apply_stdin(&co.repo, &["apply", "--check"], &patch)
                .map_err(|e| anyhow!("conflict applying '{rel}' to main checkout: {e}"))?;
            git_apply_stdin(&co.repo, &["apply"], &patch)
                .map_err(|e| anyhow!("failed applying '{rel}' to main checkout: {e}"))?;
        }
        let _ = git_out(&co.path, &["reset", "--quiet"]);
        let mut add_args = vec!["add", "-A", "--"];
        if let Some(op) = &entry.old_path {
            add_args.push(op.as_str());
        }
        add_args.push(rel);
        git_out(&co.path, &add_args)?;
        wt_commit(&co.path, &format!("AgentMux review: accepted {rel}"))?;
        record_review_fact(v, session_id, &co.path, &format!("User accepted changes to {rel} into main checkout (unstaged)"));
    } else {
        if entry.xy == "??" {
            let target = co.path.join(rel);
            if target.is_file() {
                std::fs::remove_file(&target)?;
            } else if target.is_dir() {
                std::fs::remove_dir_all(&target)?;
            }
        } else {
            let _ = git_out(&co.path, &["reset", "--quiet", "HEAD", "--", rel]);
            if let Some(op) = &entry.old_path {
                let _ = git_out(&co.path, &["reset", "--quiet", "HEAD", "--", op]);
                let _ = git_out(&co.path, &["checkout", "HEAD", "--", op]);
                let target = co.path.join(rel);
                if target.is_file() {
                    let _ = std::fs::remove_file(&target);
                }
            } else {
                git_out(&co.path, &["checkout", "HEAD", "--", rel])?;
            }
        }
        record_review_fact(
            v,
            session_id,
            &co.path,
            &format!("User rejected changes to {rel}; do not re-apply without new approval"),
        );
    }
    worktree_diff(v, session_id)
}

/// Accept or reject a single hunk (`hunk_index`, 0-based) of `rel_path` in `repo`.
pub fn review_hunk(v: &Vault, session_id: &str, repo: &str, rel_path: &str, hunk_index: usize, action: &str) -> Result<Value> {
    if !matches!(action, "accept" | "reject") {
        bail!("action must be 'accept' or 'reject'");
    }
    let rel = ensure_safe_rel_path(rel_path)?;
    let co = require_repo_checkout(v, session_id, repo)?;
    let entries = status_entries(&co.path, Some(rel))?;
    let entry = entries
        .into_iter()
        .find(|e| e.path == rel)
        .ok_or_else(|| anyhow!("no pending changes for '{rel}'"))?;

    if entry.xy == "??" {
        if hunk_index != 0 {
            bail!("hunk index {hunk_index} out of bounds for untracked file '{rel}'");
        }
        return review_file(v, session_id, repo, rel, action);
    }

    let raw = git_bytes(&co.path, &["diff", "--no-color", "-U3", "HEAD", "--", rel])?;
    let parsed = parse_unified_diff(&String::from_utf8_lossy(&raw));
    let file_diff = parsed
        .into_iter()
        .find(|f| f.path == rel)
        .ok_or_else(|| anyhow!("no unified diff found for '{rel}'"))?;
    if file_diff.binary {
        return review_file(v, session_id, repo, rel, action);
    }
    let hunk = file_diff
        .hunks
        .get(hunk_index)
        .ok_or_else(|| anyhow!("hunk index {hunk_index} out of bounds for '{rel}' ({} hunks)", file_diff.hunks.len()))?;
    let patch = hunk.raw_patch.as_bytes();

    if action == "accept" {
        git_apply_stdin(&co.repo, &["apply", "--check"], patch)
            .map_err(|e| anyhow!("conflict applying hunk #{} of '{rel}' to main checkout: {e}", hunk_index + 1))?;
        git_apply_stdin(&co.repo, &["apply"], patch)
            .map_err(|e| anyhow!("failed applying hunk #{} of '{rel}' to main checkout: {e}", hunk_index + 1))?;

        let _ = git_out(&co.path, &["reset", "--quiet"]);
        git_apply_stdin(&co.path, &["apply", "--cached"], patch)?;
        wt_commit(&co.path, &format!("AgentMux review: accepted hunk #{} of {rel}", hunk_index + 1))?;
        record_review_fact(
            v,
            session_id,
            &co.path,
            &format!("User accepted hunk #{} of {rel} into main checkout (unstaged)", hunk_index + 1),
        );
    } else {
        let _ = git_out(&co.path, &["reset", "--quiet", "HEAD", "--", rel]);
        git_apply_stdin(&co.path, &["apply", "-R"], patch)
            .map_err(|e| anyhow!("failed reverting hunk #{} of '{rel}' in worktree: {e}", hunk_index + 1))?;
        record_review_fact(
            v,
            session_id,
            &co.path,
            &format!("User rejected hunk #{} of {rel}", hunk_index + 1),
        );
    }
    worktree_diff(v, session_id)
}

/// Accept or reject every pending change in `repo` for `session_id`.
/// Validates all files before mutating main checkout or worktree on `accept`.
pub fn review_all(v: &Vault, session_id: &str, repo: &str, action: &str) -> Result<Value> {
    if !matches!(action, "accept" | "reject") {
        bail!("action must be 'accept' or 'reject'");
    }
    let co = require_repo_checkout(v, session_id, repo)?;
    let entries = status_entries(&co.path, None)?;
    if entries.is_empty() {
        return worktree_diff(v, session_id);
    }
    let count = entries.len();

    if action == "accept" {
        let untracked: Vec<String> = entries
            .iter()
            .filter(|e| e.xy == "??")
            .map(|e| e.path.clone())
            .collect();
        for rel in &untracked {
            ensure_safe_rel_path(rel)?;
            check_untracked_accept(&co.repo, &co.path, rel)?;
        }
        let patch = git_bytes(&co.path, &["diff", "--no-color", "--binary", "HEAD"])?;
        if !patch.is_empty() {
            git_apply_stdin(&co.repo, &["apply", "--check"], &patch)
                .map_err(|e| anyhow!("conflict applying worktree changes to main checkout: {e}"))?;
        }
        // All conflict checks passed; now apply unstaged into main checkout.
        if !patch.is_empty() {
            git_apply_stdin(&co.repo, &["apply"], &patch)
                .map_err(|e| anyhow!("failed applying worktree changes to main checkout: {e}"))?;
        }
        for rel in &untracked {
            copy_untracked_to_main(&co.repo, &co.path, rel)?;
        }
        git_out(&co.path, &["add", "-A"])?;
        wt_commit(&co.path, &format!("AgentMux review: accepted all ({count} files)"))?;
        record_review_fact(
            v,
            session_id,
            &co.path,
            &format!("User accepted all {count} changed files into main checkout (unstaged)"),
        );
    } else {
        git_out(&co.path, &["reset", "--hard", "HEAD"])?;
        git_out(&co.path, &["clean", "-fd"])?;
        record_review_fact(
            v,
            session_id,
            &co.path,
            &format!("User rejected all {count} worktree changes"),
        );
    }
    worktree_diff(v, session_id)
}

/// Inventory of every thread worktree tracked in `am_checkout`, including pending file count and
/// active lease status, for the Settings → Worktrees & Safety panel.
pub fn list_all_worktrees(v: &Vault) -> Result<Value> {
    let rows: Vec<(String, String, String, String, String)> = {
        let c = v.conn();
        let mut st = match c.prepare(
            "SELECT session_id, repo, path, branch, created_at FROM am_checkout ORDER BY created_at DESC",
        ) {
            Ok(s) => s,
            Err(_) => return Ok(json!([])),
        };
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    let mut out = vec![];
    for (sess, repo, path_s, branch, created_at) in rows {
        let p = Path::new(&path_s);
        let exists = p.is_dir();
        let pending_files = if exists {
            status_entries(p, None).map(|e| e.len()).unwrap_or(0)
        } else {
            0
        };
        let lease = if exists {
            checkout::active_lease(v, p).ok().flatten()
        } else {
            None
        };
        let thread = v.session_title(&sess).ok().flatten();
        let room_id = v.session_room(&sess).ok().flatten();
        out.push(json!({
            "sessionId": sess,
            "roomId": room_id,
            "thread": thread,
            "repo": repo,
            "repoName": Path::new(&repo).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
            "path": path_s,
            "branch": branch,
            "exists": exists,
            "pendingFiles": pending_files,
            "activeLease": lease,
            "createdAt": created_at,
        }));
    }
    Ok(json!(out))
}

/// Remove a worktree cleanly from git + `am_checkout`. Refuses if an agent holds an active lease
/// or if unreviewed pending files remain (unless `force` is true).
pub fn prune_worktree(v: &Vault, worktree_path: &str, force: bool) -> Result<()> {
    let row: Option<(String, String)> = {
        let c = v.conn();
        c.query_row(
            "SELECT session_id, repo FROM am_checkout WHERE path = ?1",
            rusqlite::params![worktree_path],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()
    };
    let p = Path::new(worktree_path);
    if let Some(holder) = checkout::active_lease(v, p)? {
        bail!("worktree is locked by active agent run {holder}");
    }
    if p.is_dir() && !force {
        let pending = status_entries(p, None)?.len();
        if pending > 0 {
            bail!("worktree has {pending} unreviewed pending file(s); approve/reject them or pass force");
        }
    }
    if let Some((_, repo)) = &row {
        if p.is_dir() {
            let mut args = vec!["worktree", "remove"];
            if force {
                args.push("--force");
            }
            args.push(worktree_path);
            let _ = git_out(Path::new(repo), &args);
        }
        let _ = git_out(Path::new(repo), &["worktree", "prune"]);
    }
    if p.is_dir() && force {
        let _ = std::fs::remove_dir_all(p);
    }
    let c = v.conn();
    c.execute("DELETE FROM am_checkout WHERE path = ?1", rusqlite::params![worktree_path])?;
    c.execute(
        "UPDATE am_approval SET worktree_path = NULL WHERE worktree_path = ?1",
        rusqlite::params![worktree_path],
    )?;
    Ok(())
}
