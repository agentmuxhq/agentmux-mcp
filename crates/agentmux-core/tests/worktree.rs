//! Milestone 4: an agent run that may edit works in the thread's own git worktree, never the
//! developer's checkout; its git refuses commit and push; one run edits a worktree at a time.

mod common;
use common::*;
use std::path::Path;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[tokio::test]
async fn an_editing_run_gets_its_own_worktree_and_cannot_commit() {
    let (core, ws) = setup("worktree");
    let v = &core.vault;
    let base = ws.parent().unwrap().to_path_buf();
    // SAFETY: the only test in this binary; set before AgentMux reads them.
    unsafe {
        std::env::set_var("AGENTMUX_HOME", base.join("home"));
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", base.join("bin").display()));
    }
    // A fake Claude that edits a file, then tries to commit, and says where it ran.
    std::fs::create_dir_all(base.join("bin")).unwrap();
    let log = base.join("claude.log");
    std::fs::write(base.join("bin/claude"), format!(
        "#!/bin/sh\necho changed > app.txt\ngit commit -qam 'agent commit' >/dev/null 2>&1; echo \"commit-exit=$? pwd=$(pwd)\" >> {}\necho \"edited in $(pwd)\"\n",
        log.display()
    )).unwrap();
    std::fs::set_permissions(base.join("bin/claude"), std::fs::Permissions::from_mode(0o755)).unwrap();

    // The developer's repository, with edits allowed in its room.
    git(&ws, &["init", "-q", "-b", "main"]);
    std::fs::write(ws.join("app.txt"), "original\n").unwrap();
    // The project's own rules check: app.txt must never say "changed" (stands in for e.g. an
    // OSS-must-not-import-Pro checker). It gets the changed files.
    std::fs::create_dir_all(ws.join(".agentmux")).unwrap();
    std::fs::write(ws.join(".agentmux/check"), "#!/bin/sh\necho \"checked: $AGENTMUX_FILES_CHANGED\"\nif grep -q changed app.txt; then echo 'RULE: app.txt must not say changed'; exit 1; fi\n").unwrap();
    std::fs::set_permissions(ws.join(".agentmux/check"), std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&ws, &["add", "."]);
    git(&ws, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "init"]);
    let t = exchange(&core, "cursor", &ws, "claude-desktop", Some("Fix app"), "seed", "ok");
    let session = session_of(&core, &t);
    let room = v.session_room(&session).unwrap().unwrap();
    v.set_allow_edits(&room, true).unwrap();

    let t1 = core.start_ticket_in(&ctx("cursor", &ws), None, Some(&session), "claude", "fix app.txt", None).unwrap();
    let done = core.wait_ticket(&t1, 15).await.unwrap();
    assert_eq!(done["status"], "answered", "{done}");
    let wt = base.join("home/worktrees").join(format!("ws-{}", session.trim_start_matches("sess-")));
    assert!(done["answer"].as_str().unwrap().contains(&wt.canonicalize().unwrap().to_string_lossy().to_string()) || done["answer"].as_str().unwrap().contains(&wt.to_string_lossy().to_string()), "{done}");
    // The edit is in the worktree; the developer's checkout is untouched.
    assert_eq!(std::fs::read_to_string(wt.join("app.txt")).unwrap().trim(), "changed");
    assert_eq!(std::fs::read_to_string(ws.join("app.txt")).unwrap().trim(), "original");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "", "the developer's checkout is clean");
    // The agent's commit was refused by the guard hooks; nothing was committed on the branch.
    let l = std::fs::read_to_string(&log).unwrap();
    assert!(l.contains("commit-exit=1"), "{l}");
    assert_eq!(git(&wt, &["log", "--oneline"]).lines().count(), 1, "no agent commit");
    assert_eq!(git(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]), format!("agentmux/{}", session.trim_start_matches("sess-")));
    // The run records where it worked and what it changed, and the project's check flagged it.
    let run = &v.runs(&t1).unwrap()[0];
    assert_eq!(run["usage"]["filesChanged"][0], "app.txt", "{run}");
    assert_eq!(run["usage"]["projectCheck"]["passed"], false, "{run}");
    assert!(run["usage"]["projectCheck"]["output"].as_str().unwrap().contains("RULE") && run["usage"]["projectCheck"]["output"].as_str().unwrap().contains("checked: app.txt"), "{run}");
    assert!(done["answer"].as_str().unwrap().contains("project's check (.agentmux/check) failed"), "{done}");

    // The next run of the thread reuses the worktree (its changes are still there).
    let t2 = core.start_ticket_in(&ctx("cursor", &ws), None, Some(&session), "claude", "again", None).unwrap();
    assert_eq!(core.wait_ticket(&t2, 15).await.unwrap()["status"], "answered");
    assert_eq!(std::fs::read_dir(base.join("home/worktrees")).unwrap().count(), 1);

    // Two runs edit the same thread at once (different askers): the second is refused while the first
    // holds the lease; afterwards the lease is free again.
    std::fs::write(base.join("bin/claude"), format!(
        "#!/bin/sh\nsleep 1\necho changed > app.txt\necho \"edited in $(pwd)\" >> {}\necho \"edited in $(pwd)\"\n",
        log.display()
    )).unwrap();
    let a = core.start_ticket_in(&ctx("cursor", &ws), None, Some(&session), "claude", "first editor", None).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let b = core.start_ticket_in(&ctx("gemini", &ws), None, Some(&session), "claude", "second editor", None).unwrap();
    let (ra, rb) = (core.wait_ticket(&a, 15).await.unwrap(), core.wait_ticket(&b, 15).await.unwrap());
    assert_eq!(ra["status"], "answered", "{ra}");
    assert!(rb["answer"].as_str().unwrap().contains("another agent run"), "{rb}");
    let c = core.start_ticket_in(&ctx("gemini", &ws), None, Some(&session), "claude", "after the first", None).unwrap();
    assert_eq!(core.wait_ticket(&c, 15).await.unwrap()["status"], "answered", "the lease was released");

    // One writer at a time: while another run holds the lease, a run is refused with the reason.
    {
        let c = rusqlite::Connection::open(ws.parent().unwrap().join("vault.db")).unwrap();
        c.execute("INSERT INTO am_lease(path, ticket_id, until) VALUES(?1, 'T-other', '9999')", [wt.to_string_lossy().to_string()]).unwrap();
    }
    let t3 = core.start_ticket_in(&ctx("cursor", &ws), None, Some(&session), "claude", "third", None).unwrap();
    let done = core.wait_ticket(&t3, 15).await.unwrap();
    assert!(done["answer"].as_str().unwrap().contains("another agent run"), "{done}");

    // A read-only run works where it is: no worktree.
    v.set_allow_edits(&room, false).unwrap();
    let t4 = core.start_ticket_in(&ctx("cursor", &ws), None, Some(&session), "claude", "just look", None).unwrap();
    let done = core.wait_ticket(&t4, 15).await.unwrap();
    assert!(done["answer"].as_str().unwrap().ends_with("/ws") || done["answer"].as_str().unwrap().contains(&ws.to_string_lossy().to_string()), "{done}");
}
