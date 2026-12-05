import { browser, expect } from "@wdio/globals";

describe("AgentMux OpenUI Generative Thread UI E2E", () => {
  it("renders Gmail-style EmailDraft + KPI/BarChart cards, edits & persists formState, and handles Send Email & Discard", async () => {
    // 1. Seed a room + messages with OpenUI blocks via real Rust MCP handler
    let ov = (await browser.tauri.execute(async ({ core }) => {
      return await core.invoke("get_overview");
    })) as { rooms: { id: string; title: string }[] };

    if (ov.rooms.length === 0) {
      await browser.tauri.execute(async ({ core }) => {
        return await core.invoke("create_room", { path: "/tmp" });
      });
      ov = (await browser.tauri.execute(async ({ core }) => {
        return await core.invoke("get_overview");
      })) as { rooms: { id: string; title: string }[] };
    }

    const targetRoom = ov.rooms[0];
    expect(targetRoom).toBeTruthy();

    const draftProgram = [
      'root = EmailDraft("rahim@example.com", "Initial Subject", "Hello Rahim,\\n\\nLet us deploy v2.7.", "fahim@apito.io", null, null, "Gmail via Grok", "Send Email", "Discard")',
    ].join("\n");

    const dashboardProgram = [
      'root = Stack([kpis, chart], "vertical", "md")',
      'kpis = MetricGrid([Metric("Delivered", "24", "+12%", "green"), Metric("Open Rate", "68%", "+5%", "sky")], 2)',
      'chart = BarChart(["Mon", "Tue", "Wed"], [{name: "Emails", data: [8, 10, 6]}], "Daily Sends")',
    ].join("\n");

    // Post message 1: Dashboard (MetricGrid + BarChart)
    await browser.tauri.execute(
      async ({ core }, roomTitle: string, uiCode: string) => {
        return await core.invoke("mcp_rpc", {
          request: {
            jsonrpc: "2.0",
            id: 10,
            method: "tools/call",
            params: {
              name: "mux_post",
              arguments: {
                room: roomTitle,
                text: "Here is today's outreach report:",
                ui: uiCode,
              },
            },
          },
        });
      },
      targetRoom.title,
      dashboardProgram,
    );

    // Post message 2: EmailDraft 1 (will be edited & Sent)
    await browser.tauri.execute(
      async ({ core }, roomTitle: string, uiCode: string) => {
        return await core.invoke("mcp_rpc", {
          request: {
            jsonrpc: "2.0",
            id: 11,
            method: "tools/call",
            params: {
              name: "mux_post",
              arguments: {
                room: roomTitle,
                text: "Draft 1 ready for review:",
                ui: uiCode,
              },
            },
          },
        });
      },
      targetRoom.title,
      draftProgram,
    );

    // Post message 3: EmailDraft 2 (will be Discarded)
    await browser.tauri.execute(
      async ({ core }, roomTitle: string, uiCode: string) => {
        return await core.invoke("mcp_rpc", {
          request: {
            jsonrpc: "2.0",
            id: 12,
            method: "tools/call",
            params: {
              name: "mux_post",
              arguments: {
                room: roomTitle,
                text: "Draft 2 ready for review:",
                ui: uiCode,
              },
            },
          },
        });
      },
      targetRoom.title,
      draftProgram,
    );

    const ovAfter = (await browser.tauri.execute(async ({ core }) => {
      return await core.invoke("get_overview");
    })) as { rooms: { id: string; title: string; sessions: { id: string; title: string }[] }[] };
    const sessId = ovAfter.rooms[0].sessions[0].id;
    expect(sessId).toBeTruthy();

    // Reload once so App mounts with the seeded room, session, and all 3 OpenUI messages
    await browser.execute(() => window.location.reload());
    await browser.pause(500);

    // 2. Open the room in the native WebKit UI
    const roomBtn = await browser.$(`//aside//button[contains(., '${targetRoom.title}')]`);
    await roomBtn.waitForDisplayed({ timeout: 10_000 });
    await roomBtn.click();

    // 3. Verify KPI metrics, SVG BarChart, and EmailDraft compose inputs rendered
    const kpiMetric = await browser.$("//*[contains(text(), 'Delivered')]");
    await kpiMetric.waitForExist({ timeout: 10_000 });
    await kpiMetric.scrollIntoView();
    await kpiMetric.waitForDisplayed({ timeout: 10_000 });
    expect(await kpiMetric.isDisplayed()).toBe(true);

    const chartBox = await browser.$("[data-testid='openui-bar-chart']");
    await chartBox.waitForExist({ timeout: 10_000 });
    await chartBox.scrollIntoView();
    const chartSvg = await browser.$("[data-testid='openui-bar-chart'] svg");
    await chartSvg.waitForExist({ timeout: 10_000 });
    expect(await chartSvg.isDisplayed()).toBe(true);

    const subjectInputs = await browser.$$("input[aria-label='Subject']");
    expect(subjectInputs.length).toBeGreaterThanOrEqual(2);
    await subjectInputs[0].setValue("Updated Deploy Subject");

    const bodyInputs = await browser.$$("textarea[aria-label='Email body']");
    expect(bodyInputs.length).toBeGreaterThanOrEqual(2);
    await bodyInputs[0].setValue("Hi Rahim,\n\nApproved with updated subject.");

    // Wait briefly for debounced onStateUpdate -> save_ui_state to flush to SQLite
    await browser.pause(600);

    // Verify am_ui_state persisted in SQLite via get_messages
    const msgsBeforeSend = (await browser.tauri.execute(
      async ({ core }, sid: string) => {
        return await core.invoke("get_messages", { sessionId: sid });
      },
      sessId,
    )) as { id: string; uiStates?: Record<string, { formState?: { email_draft?: { subject?: { value?: string } } }; status?: string }> }[];

    const persistedDraft = msgsBeforeSend.find(
      (m) => m.uiStates?.["0"]?.formState?.email_draft?.subject?.value === "Updated Deploy Subject",
    );
    expect(persistedDraft).toBeTruthy();

    // 4. Click "Send Email" on Draft 1 — verifies real send_message creates a ticket with the edited formState
    //    and transitions Draft 1 to Sending… (submitting) in SQLite & UI.
    const sendBtns = await browser.$$("//button[contains(., 'Send Email')]");
    expect(sendBtns.length).toBeGreaterThanOrEqual(2);
    await sendBtns[0].scrollIntoView();
    await sendBtns[0].click();

    // Verify Draft 1 transitioned to Sending… (submitting) in the UI and saved actionTicketId in SQLite
    const sendingPill = await browser.$("//*[contains(text(), 'Sending…')]");
    await sendingPill.waitForDisplayed({ timeout: 10_000 });
    expect(await sendingPill.isDisplayed()).toBe(true);

    let submittedDraft:
      | {
          id: string;
          text?: string;
          uiStates?: Record<
            string,
            {
              status?: string;
              actionTicketId?: string | null;
              formState?: { email_draft?: { subject?: { value?: string }; body?: { value?: string } } };
            }
          >;
        }
      | undefined;
    let approvalMsg: { text?: string; ticketId?: string | null } | undefined;

    await browser.waitUntil(
      async () => {
        const msgsAfterSend = (await browser.tauri.execute(
          async ({ core }, sid: string) => {
            return await core.invoke("get_messages", { sessionId: sid });
          },
          sessId,
        )) as NonNullable<typeof submittedDraft>[];
        submittedDraft = msgsAfterSend.find(
          (m) => m.uiStates?.["0"]?.status === "submitting" && Boolean(m.uiStates?.["0"]?.actionTicketId),
        );
        approvalMsg = msgsAfterSend.find((m) =>
          String(m.text ?? "").includes("[Approved via AgentMux OpenUI]"),
        );
        return Boolean(submittedDraft && approvalMsg);
      },
      { timeout: 10_000, timeoutMsg: "Send Email did not persist submitting ticket & approval message" },
    );

    expect(submittedDraft?.uiStates?.["0"]?.actionTicketId).toMatch(/^T-/);
    expect(submittedDraft?.uiStates?.["0"]?.formState?.email_draft?.subject?.value).toBe(
      "Updated Deploy Subject",
    );
    expect(approvalMsg?.text).toContain("Updated Deploy Subject");
    expect(approvalMsg?.text).toContain("send_email");

    // 5. Click Discard on Draft 2 and verify it locks locally as Discarded
    const discardBtns = await browser.$$("//button[contains(., 'Discard')]");
    expect(discardBtns.length).toBeGreaterThanOrEqual(2);
    await discardBtns[1].scrollIntoView();
    await discardBtns[1].click();

    const discardedPill = await browser.$("//*[contains(text(), 'Discarded')]");
    await discardedPill.waitForDisplayed({ timeout: 5_000 });
    expect(await discardedPill.isDisplayed()).toBe(true);
  });
});
