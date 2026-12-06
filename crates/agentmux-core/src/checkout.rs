//! A git worktree per (thread, repository) for agent runs that may edit (milestone 4).
//!
//! A fresh agent allowed to edit never works in your checkout: it gets its own worktree under
//! `<AgentMux home>/worktrees/`, on a branch `agentmux/<thread>` started from your HEAD, reused by
//! later runs of the same thread. One run edits a worktree at a time (a lease). The worktree is
//! kept afterwards, changes and all, for you to review and merge: AgentMux never deletes it.
//!
//! Hard rule, mechanically: the worker's git uses AgentMux's hooks (`core.hooksPath` through
//! `GIT_CONFIG_*` in its environment), which refuse `commit` and `push`: you commit. A worker can
//! still bypass git hooks with `--no-verify`; that limit is documented, not hidden.
//!
//! Project rules, mechanically: after an editing run, the project's own check runs
//! (`<repo>/.agentmux/check`, taken from your checkout so the agent can't change it) in the worktree,
//! with the changed files. A failure is attached to the answer and the run record.
use crate::vault::Vault;
use anyhow::{anyhow, bail, Result};
use rusqlite::{params, OptionalExtension};
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Checkout {
    pub path: PathBuf,
    pub branch: String,
    /// Extra environment for the worker (the commit/push guard).
    pub env: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct CheckoutRecord {
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    pub base_oid: Option<String>,
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The repository root of `dir`, if it is in one.
fn repo_root(dir: &Path) -> Option<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"]).ok().map(PathBuf::from)
}

/// The hooks every worker's git uses: commit and push are refused.
/// The hooks every worker's git uses: commit and push are refused.
fn guard_hooks() -> Result<PathBuf> {
    let dir = crate::config::home().join("hooks").join("worker");
    std::fs::create_dir_all(&dir)?;
    for hook in ["pre-commit", "pre-push", "pre-merge-commit"] {
        let p = dir.join(hook);
        std::fs::write(&p, "#!/bin/sh\necho \"AgentMux: agent runs don't commit or push; the developer reviews the worktree and commits.\" >&2\nexit 1\n")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(dir)
}

/// Environment variables that mechanically prevent any worker (in `worktree` OR `inplace` mode,
/// including across submodules and even with `--no-verify`) from running `git commit` or `git push`.
pub fn worker_git_env() -> Result<Vec<(String, String)>> {
    let hooks = guard_hooks()?;
    let wrapper_dir = crate::config::home().join("bin").join("worker-git");
    std::fs::create_dir_all(&wrapper_dir)?;
    let wrapper = wrapper_dir.join("git");
    let script = r#"#!/bin/sh
real_git="${AGENTMUX_REAL_GIT:-/usr/bin/git}"
sub=""
expect_arg=""
for arg in "$@"; do
  if [ -n "$expect_arg" ]; then
    expect_arg=""
    continue
  fi
  case "$arg" in
    -C|-c|--git-dir|--work-tree|--namespace|--exec-path|--super-prefix|--config-env)
      expect_arg=1
      ;;
    --git-dir=*|--work-tree=*|--namespace=*|--exec-path=*|--super-prefix=*|--config-env=*)
      ;;
    -p|--paginate|--no-pager|--bare|--no-replace-objects|--literal-pathspecs|--glob-pathspecs|--noglob-pathspecs|--icase-pathspecs|--no-optional-locks|--no-lazy-fetch|--no-advice)
      ;;
    -*)
      ;;
    *)
      sub="$arg"
      break
      ;;
  esac
done
case "$sub" in
  commit|push|tag|merge|rebase|cherry-pick|am)
    echo "AgentMux: agent runs must NOT commit or push ('$sub' is blocked). Leave all edits unstaged so the developer can review, approve, commit, and push from Changes." >&2
    exit 1
    ;;
esac
exec "$real_git" "$@"
"#;
    std::fs::write(&wrapper, script)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))?;
    }

    let wrapper_s = wrapper_dir.to_string_lossy().to_string();
    let base_path = crate::wakers::spawn_path();
    let filtered: Vec<&str> = base_path
        .split(':')
        .filter(|d| !d.is_empty() && *d != wrapper_s)
        .collect();
    let real_git = filtered
        .iter()
        .map(|d| Path::new(d).join("git"))
        .find(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("/usr/bin/git"));
    let guarded_path = if filtered.is_empty() {
        wrapper_s
    } else {
        format!("{wrapper_s}:{}", filtered.join(":"))
    };

    Ok(vec![
        ("PATH".to_string(), guarded_path),
        ("AGENTMUX_REAL_GIT".to_string(), real_git.to_string_lossy().to_string()),
        ("GIT_CONFIG_COUNT".to_string(), "1".to_string()),
        ("GIT_CONFIG_KEY_0".to_string(), "core.hooksPath".to_string()),
        ("GIT_CONFIG_VALUE_0".to_string(), hooks.to_string_lossy().to_string()),
    ])
}

fn ensure_tables(v: &Vault) -> Result<()> {
    v.conn().execute_batch(
        "CREATE TABLE IF NOT EXISTS am_checkout(session_id TEXT NOT NULL, repo TEXT NOT NULL, path TEXT NOT NULL, branch TEXT NOT NULL,
           base_oid TEXT, created_at TEXT NOT NULL, PRIMARY KEY(session_id, repo));
         CREATE TABLE IF NOT EXISTS am_lease(path TEXT PRIMARY KEY, ticket_id TEXT NOT NULL, until TEXT NOT NULL);",
    )?;
    Ok(())
}

/// The worktree for `session` in the repository holding `workspace`, created on first use, and the
/// lease on it for `ticket`. None when `workspace` isn't in a git repository (the run then works
/// where it is). Fails if another run holds the lease.
pub fn prepare(v: &Vault, session: &str, workspace: &str, ticket: &str, lease_secs: i64) -> Result<Option<Checkout>> {
    let Some(repo) = repo_root(Path::new(workspace)) else { return Ok(None) };
    ensure_tables(v)?;
    let repo_s = repo.to_string_lossy().to_string();
    let existing: Option<(String, String)> = v
        .conn()
        .query_row("SELECT path, branch FROM am_checkout WHERE session_id = ?1 AND repo = ?2", params![session, repo_s], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let (path, branch) = match existing.filter(|(p, _)| Path::new(p).is_dir()) {
        Some((p, b)) => (PathBuf::from(p), b),
        None => {
            let name = repo.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "repo".into());
            let short = session.trim_start_matches("sess-");
            let path = crate::config::home().join("worktrees").join(format!("{name}-{short}"));
            let branch = format!("agentmux/{short}");
            std::fs::create_dir_all(path.parent().unwrap())?;
            let base = git(&repo, &["rev-parse", "HEAD"])?;
            // The branch may survive a deleted worktree: reuse it rather than fail.
            let has_branch = git(&repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok();
            let p = path.to_string_lossy().to_string();
            if has_branch {
                git(&repo, &["worktree", "add", &p, &branch])?;
            } else {
                git(&repo, &["worktree", "add", "-b", &branch, &p, "HEAD"])?;
            }
            v.conn().execute(
                "INSERT OR REPLACE INTO am_checkout(session_id, repo, path, branch, base_oid, created_at) VALUES(?1,?2,?3,?4,?5,?6)",
                params![session, repo_s, p, branch, base, crate::vault::now()],
            )?;
            (path, branch)
        }
    };
    // Populate any initialized submodules inside a superproject worktree so monorepo edits & diffs work.
    ensure_submodule_worktrees(v, &repo, &path, &branch, session);
    // One writer at a time.
    let p = path.to_string_lossy().to_string();
    let now = crate::vault::now();
    let until = (chrono::Utc::now() + chrono::Duration::seconds(lease_secs)).to_rfc3339();
    let c = v.conn();
    c.execute("DELETE FROM am_lease WHERE path = ?1 AND until < ?2", params![p, now])?;
    if c.execute("INSERT OR IGNORE INTO am_lease(path, ticket_id, until) VALUES(?1,?2,?3)", params![p, ticket, until])? == 0 {
        let holder: String = c.query_row("SELECT ticket_id FROM am_lease WHERE path = ?1", params![p], |r| r.get(0))?;
        if holder != ticket {
            bail!("another agent run ({holder}) is editing this thread's worktree; ask again when it has finished");
        }
    }
    drop(c);
    let env = worker_git_env()?;
    Ok(Some(Checkout { path, branch, env }))
}

/// For a superproject repository with submodules, create linked `git worktree` checkouts inside
/// `super_wt/<subpath>` for every submodule that is populated in `super_repo/<subpath>`, and
/// register each in `am_checkout` so `worktree_diff` / `Changes` reviews across all submodules.
fn ensure_submodule_worktrees(v: &Vault, super_repo: &Path, super_wt: &Path, branch: &str, session: &str) {
    let Ok(raw) = git(super_repo, &["config", "--file", ".gitmodules", "--get-regexp", r"^submodule\..*\.path$"]) else {
        return;
    };
    for line in raw.lines() {
        let Some(sub_rel) = line.split_whitespace().nth(1) else { continue };
        let sub_rel = sub_rel.trim();
        if sub_rel.is_empty() || sub_rel.contains("..") {
            continue;
        }
        let sub_src = super_repo.join(sub_rel);
        if !sub_src.join(".git").exists() {
            continue;
        }
        // Only populate submodules that are actually tracked as gitlinks in super_wt; untracked
        // nested directories in .gitmodules would otherwise appear as dirty `?? <dir>/` in super_wt.
        let is_tracked = git(super_wt, &["ls-files", "--stage", "--", sub_rel])
            .map(|s| s.starts_with("160000 "))
            .unwrap_or(false);
        if !is_tracked {
            continue;
        }
        let sub_wt = super_wt.join(sub_rel);
        if sub_wt.join(".git").exists() {
            // Ensure it is still recorded in am_checkout
            if let (Ok(base), Ok(canon_src)) = (git(&sub_src, &["rev-parse", "HEAD"]), std::fs::canonicalize(&sub_src)) {
                let _ = v.conn().execute(
                    "INSERT OR IGNORE INTO am_checkout(session_id, repo, path, branch, base_oid, created_at) VALUES(?1,?2,?3,?4,?5,?6)",
                    params![session, canon_src.to_string_lossy().to_string(), sub_wt.to_string_lossy().to_string(), branch, base, crate::vault::now()],
                );
            }
            continue;
        }
        // Only replace an empty placeholder directory created by the superproject checkout.
        if sub_wt.is_dir() {
            let is_empty = std::fs::read_dir(&sub_wt).map(|mut d| d.next().is_none()).unwrap_or(false);
            if !is_empty {
                continue;
            }
            let _ = std::fs::remove_dir(&sub_wt);
        }
        if let Some(parent) = sub_wt.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(base) = git(&sub_src, &["rev-parse", "HEAD"]) else { continue };
        let wt_s = sub_wt.to_string_lossy().to_string();
        let has_branch = git(&sub_src, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok();
        let ok = if has_branch {
            git(&sub_src, &["worktree", "add", &wt_s, branch]).is_ok()
                || git(&sub_src, &["worktree", "add", "--detach", &wt_s, "HEAD"]).is_ok()
        } else {
            git(&sub_src, &["worktree", "add", "-b", branch, &wt_s, "HEAD"]).is_ok()
        };
        if ok {
            let src_s = std::fs::canonicalize(&sub_src).unwrap_or(sub_src).to_string_lossy().to_string();
            let _ = v.conn().execute(
                "INSERT OR REPLACE INTO am_checkout(session_id, repo, path, branch, base_oid, created_at) VALUES(?1,?2,?3,?4,?5,?6)",
                params![session, src_s, wt_s, branch, base, crate::vault::now()],
            );
        }
    }
}

/// Release the lease and say what the run changed (`git status --porcelain` paths).
pub fn finish(v: &Vault, co: &Checkout, ticket: &str) -> Vec<String> {
    let _ = v.conn().execute("DELETE FROM am_lease WHERE path = ?1 AND ticket_id = ?2", params![co.path.to_string_lossy(), ticket]);
    // `-z`: NUL-separated entries "XY path", untrimmed (a leading space is part of the status).
    Command::new("git")
        .arg("-C")
        .arg(&co.path)
        .args(["status", "--porcelain", "--ignore-submodules=all", "-z"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            let mut files = vec![];
            let mut entries = String::from_utf8_lossy(&o.stdout).split('\0').map(String::from).collect::<Vec<_>>().into_iter();
            while let Some(e) = entries.next() {
                if let Some(f) = e.get(3..).filter(|f| !f.is_empty()) {
                    files.push(f.to_string());
                }
                // A rename or copy is followed by an entry with its old path.
                if e.starts_with('R') || e.starts_with('C') {
                    entries.next();
                }
            }
            files
        })
        .unwrap_or_default()
}

/// The worktree a thread's edits are in, if it has one (for the brief and the app).
pub fn for_session(v: &Vault, session: &str) -> Result<Option<(String, String)>> {
    ensure_tables(v)?;
    v.conn()
        .query_row("SELECT path, branch FROM am_checkout WHERE session_id = ?1 ORDER BY created_at DESC LIMIT 1", params![session], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(|e| anyhow!(e))
}

/// Every active git worktree belonging to `session` (supports multi-repo / monorepo threads).
pub fn all_for_session(v: &Vault, session: &str) -> Result<Vec<CheckoutRecord>> {
    ensure_tables(v)?;
    let c = v.conn();
    let mut st = c.prepare(
        "SELECT repo, path, branch, base_oid FROM am_checkout WHERE session_id = ?1 ORDER BY created_at DESC",
    )?;
    let rows = st
        .query_map(params![session], |r| {
            Ok(CheckoutRecord {
                repo: PathBuf::from(r.get::<_, String>(0)?),
                path: PathBuf::from(r.get::<_, String>(1)?),
                branch: r.get(2)?,
                base_oid: r.get(3)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows.into_iter().filter(|r| r.path.is_dir()).collect())
}

/// Ticket ID currently holding a write lease on `worktree`, if any unexpired lease exists.
pub fn active_lease(v: &Vault, worktree: &Path) -> Result<Option<String>> {
    ensure_tables(v)?;
    let p = worktree.to_string_lossy().to_string();
    let now = crate::vault::now();
    let c = v.conn();
    c.execute("DELETE FROM am_lease WHERE path = ?1 AND until < ?2", params![p, now])?;
    Ok(c.query_row("SELECT ticket_id FROM am_lease WHERE path = ?1", params![p], |r| r.get(0)).optional()?)
}

/// Run the project's check (`.agentmux/check` in the developer's checkout, not the worktree the agent
/// could edit) in the worktree. `None` when the project has none. (passed, output clipped to 2 KB).
pub fn project_check(co: &Checkout, files: &[String]) -> Option<(bool, String)> {
    let repo = Command::new("git").arg("-C").arg(&co.path).args(["rev-parse", "--path-format=absolute", "--git-common-dir"]).output().ok()?;
    let repo = PathBuf::from(String::from_utf8_lossy(&repo.stdout).trim()).parent()?.to_path_buf();
    let script = repo.join(".agentmux/check");
    if !script.is_file() {
        return None;
    }
    let mut cmd = Command::new(&script);
    cmd.current_dir(&co.path)
        .env("AGENTMUX_WORKTREE", &co.path)
        .env("AGENTMUX_BRANCH", &co.branch)
        .env("AGENTMUX_FILES_CHANGED", files.join("\n"))
        .stdin(std::process::Stdio::null());
    let out = match run_with_timeout(cmd, std::time::Duration::from_secs(120)) {
        Ok(o) => o,
        Err(e) => return Some((false, format!("the project check couldn't run: {e}"))),
    };
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    Some((out.status.success(), crate::memory::clip(text.trim(), 2000)))
}

fn run_with_timeout(mut cmd: Command, limit: std::time::Duration) -> Result<std::process::Output> {
    let mut child = cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn()?;
    let start = std::time::Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            return Ok(child.wait_with_output()?);
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            bail!("timed out after {}s", limit.as_secs());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}
