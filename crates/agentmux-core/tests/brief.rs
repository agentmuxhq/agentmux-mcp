//! Milestone 4: the brief a fresh agent gets. Bounded context, cache-friendly stable prefix, hard
//! rules whole (or no run), the question in full, and a typed result read back from the answer.

mod common;
use agentmux_core::brief;
use common::*;
use serde_json::json;
use std::time::Duration;

fn fake_claude(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join("claude");
    std::fs::write(&p, format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\nprintf '%s\\n' 'Fixed the double init.' 'AGENTMUX-RESULT {{\"outcome\": \"fixed\", \"verification\": \"tested\", \"summary\": \"guarded init\", \"evidence\": {{\"commands\": [\"npm test\"], \"passed\": [\"init once\"]}}}}'\n", dir.join("claude.log").display())).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: the only test binary-wide setting, set before any CLI lookup.
    unsafe { std::env::set_var("PATH", format!("{}:/usr/bin:/bin", dir.display())) };
}

#[tokio::test]
async fn a_fresh_agent_gets_a_bounded_cache_friendly_brief() {
    let (core, ws) = setup("brief");
    let v = &core.vault;
    fake_claude(&ws.parent().unwrap().join("bin"));
    std::fs::create_dir_all(ws.join(".knowledge")).unwrap();
    let rules = "- Never commit secrets.\n- OSS must never import Pro.";
    std::fs::write(ws.join(".knowledge/HARD_RULES.md"), rules).unwrap();

    // A thread with some history and a long note in it.
    let t0 = exchange(&core, "cursor", &ws, "claude-desktop", Some("PostHog double init"), &"context ".repeat(400), "noted");
    let session = session_of(&core, &t0);
    let room_id = v.session_room(&session).unwrap().unwrap();
    let room = v.room(&room_id).unwrap().unwrap();
    let mk = |q: &str| v.create_ticket(&session, &room_id, "cursor", "claude", q, 1, None, false).unwrap();
    let long_q = format!("Please fix it. {}", "detail ".repeat(900));
    let (ta, tb) = (mk(&long_q), mk("Short question"));
    let a = brief::build(v, &v.ticket(&ta).unwrap().unwrap(), &room, false).unwrap();
    let b = brief::build(v, &v.ticket(&tb).unwrap().unwrap(), &room, false).unwrap();
    assert!(a.prefix.contains(rules), "hard rules verbatim:\n{}", a.prefix);
    assert!(a.prefix.contains("read-only"));
    assert_eq!(a.prefix, b.prefix, "the prefix is byte-identical across wakes of the thread");
    let context = a.text().len() - long_q.len();
    assert!(context <= brief::CONTEXT_MAX + 64, "context {context} bytes");
    assert!(a.text().contains(&long_q), "the question goes in whole");
    assert!(!a.prefix.contains(&ta) && !a.prefix.contains("20"), "no ticket ids or timestamps in the prefix");
    for t in [&ta, &tb] {
        v.answer_ticket(t, "answered", "n/a").unwrap();
    }

    // Hard rules too long to fit: no agent is started; the ticket says why.
    std::fs::write(ws.join(".knowledge/HARD_RULES.md"), "- rule\n".repeat(200)).unwrap();
    let starts = v.counter("worker_start").unwrap();
    let t = core.start_ticket_in(&ctx("cursor", &ws), None, Some(&session), "claude", "fix it", None).unwrap();
    let done = core.wait_ticket(&t, 10).await.unwrap();
    assert_eq!(done["status"], "failed");
    assert!(done["answer"].as_str().unwrap().contains("hard rules"), "{done}");
    assert_eq!(v.counter("worker_start").unwrap(), starts);

    // Rules that fit: the fresh run's answer ends with a typed result, recorded as such.
    std::fs::write(ws.join(".knowledge/HARD_RULES.md"), rules).unwrap();
    let t = core.start_ticket_in(&ctx("cursor", &ws), None, Some(&session), "claude", "fix the double init", None).unwrap();
    let done = core.wait_ticket(&t, 10).await.unwrap();
    assert_eq!(done["answer"], "Fixed the double init.", "the result line is taken out of the answer");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let r = v.latest_result(&session).unwrap().unwrap();
    assert_eq!((r["outcome"].as_str(), r["verification"].as_str()), (Some("fixed"), Some("tested")));
    assert_eq!(v.runs(&t).unwrap()[0]["mode"], "fresh");
    let log = std::fs::read_to_string(ws.parent().unwrap().join("bin/claude.log")).unwrap();
    assert!(log.contains("Hard rules") && log.contains("OSS must never import Pro"), "the agent got the brief");

    // "tested" without commands is only "reported"; a malformed line is left alone.
    let (_, r) = brief::parse_result("done\nAGENTMUX-RESULT {\"outcome\": \"fixed\", \"verification\": \"tested\"}");
    assert_eq!(r.unwrap()["verification"], "reported");
    let (text, r) = brief::parse_result("done\nAGENTMUX-RESULT {oops");
    assert!(r.is_none() && text.contains("oops"));
    let _ = json!({});
}
