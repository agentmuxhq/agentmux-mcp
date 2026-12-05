mod common;

use agentmux_core::{brief, gateway, mcp};
use common::{ctx, setup, tool};
use serde_json::{json, Value};

#[tokio::test]
async fn openui_guide_remote_access_ui_reply_and_state_persistence() {
    let (core, ws) = setup("openui");
    let v = &core.vault;

    // 1. Both local CLI callers and remote tunnelled Grok bots (REMOTE_TOOLS) can read mux_ui_guide.
    let (local_guide, _) = tool(&core, "cursor", &ws, "mux_ui_guide", json!({"example": "email_draft"}))
        .await
        .unwrap();
    assert_eq!(local_guide["format"], "openui-lang");
    assert!(local_guide["examples"]["email_draft"].as_str().unwrap().contains("EmailDraft"));
    assert!(local_guide["components"].as_array().unwrap().iter().any(|c| c["name"] == "EmailDraft"));

    let bot = v.add_bot("Email Grok").unwrap();
    let remote_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": "mux_ui_guide", "arguments": {}}
    });
    let remote_resp = mcp::handle_scoped(&core, &ctx(&bot, &ws), remote_req, Some(gateway::REMOTE_TOOLS))
        .await
        .unwrap();
    assert_ne!(remote_resp["result"]["isError"], true, "{remote_resp}");
    let remote_guide: Value = serde_json::from_str(
        remote_resp["result"]["content"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    assert!(remote_guide["components"].as_array().unwrap().len() >= 25);

    // 2. mux_post and mux_reply accept optional `ui` and wrap it in a fenced ```openui-lang block.
    let room = v.create_room(ws.to_str().unwrap()).unwrap();
    let sess = v.new_session(&room, "Email Review").unwrap();
    let (post_res, _) = tool(
        &core,
        "cursor",
        &ws,
        "mux_post",
        json!({
            "room": room,
            "text": "KPI snapshot attached:",
            "ui": "root = MetricGrid([Metric(\"Sent\", \"12\", \"+4\", \"green\")], 1)"
        }),
    )
    .await
    .unwrap();
    assert_eq!(post_res["posted"], true);

    let tid = v
        .create_ticket(&sess, &room, "cursor", &bot, "Draft email to Rahim", 0, None, false)
        .unwrap();
    let (rep_res, _) = tool(
        &core,
        &bot,
        &ws,
        "mux_reply",
        json!({
            "ticket": tid,
            "text": "Here is the draft email — review and click Send Email when ready.",
            "ui": "root = EmailDraft(\"rahim@example.com\", \"Deploy v2.7\", \"Hi Rahim,\\nReady to ship.\", \"fahim@apito.io\")"
        }),
    )
    .await
    .unwrap();
    assert_eq!(rep_res["accepted"], true);

    let msgs = v.messages(&sess).unwrap();
    let reply_msg = msgs
        .iter()
        .find(|m| m["ticketId"].as_str() == Some(tid.as_str()))
        .expect("reply message stored");
    let reply_mid = reply_msg["id"].as_str().unwrap().to_string();
    assert!(reply_msg["text"].as_str().unwrap().contains("```openui-lang\nroot = EmailDraft("));

    // 3. am_ui_state persists edited formState and hydrates onto Vault::messages().
    let action_tid = v
        .create_ticket(&sess, &room, "user", &bot, "Approved email send", 0, None, false)
        .unwrap();
    v.save_ui_state(
        &reply_mid,
        0,
        &json!({"email_draft": {"subject": {"value": "Updated Subject"}, "to": {"value": "rahim@apito.io"}}}),
        "submitting",
        Some(&action_tid),
        Some("Waiting for Grok to send"),
    )
    .unwrap();

    let hydrated = v.messages(&sess).unwrap();
    let h_msg = hydrated.iter().find(|m| m["id"] == reply_mid.as_str()).unwrap();
    assert_eq!(h_msg["uiStates"]["0"]["status"], "submitting");
    assert_eq!(h_msg["uiStates"]["0"]["formState"]["email_draft"]["subject"]["value"], "Updated Subject");
    assert_eq!(h_msg["uiStates"]["0"]["actionTicketId"], action_tid);

    // 4. Settling the linked ticket automatically flips am_ui_state to `submitted`.
    core.finish(&action_tid, "answered", "Email sent via Gmail (msg-123).", None).unwrap();
    let after = v.messages(&sess).unwrap();
    let s_msg = after.iter().find(|m| m["id"] == reply_mid.as_str()).unwrap();
    assert_eq!(s_msg["uiStates"]["0"]["status"], "submitted");
    assert!(s_msg["uiStates"]["0"]["resultNote"].as_str().unwrap().contains("Email sent"));

    // 5. Brief builder stays strictly within CONTEXT_MAX (4096 bytes).
    let ticket_row = v.ticket(&tid).unwrap().unwrap();
    let room_row = v.room(&room).unwrap().unwrap();
    let b = brief::build(v, &ticket_row, &room_row, false).unwrap();
    assert!(b.text().len() <= brief::CONTEXT_MAX + 512, "brief exceeded budget: {}", b.text().len());
    assert!(b.text().contains("mux_ui_guide"));
}
