import { browser, expect } from "@wdio/globals";

interface OverviewShape {
  rooms: { id: string; title: string; sessions: { id: string; title: string }[] }[];
}

describe("AgentMux Plan Mode & Plans Tab E2E", () => {
  it("renders Plan Mode toggle in composer, switches to Plans tab, inspects execution header and toggles todo", async () => {
    let ov = (await browser.tauri.execute(async ({ core }) => {
      return await core.invoke("get_overview");
    })) as OverviewShape;

    if (ov.rooms.length === 0) {
      await browser.tauri.execute(async ({ core }) => {
        const rid = (await core.invoke("create_room", { path: "/tmp" })) as string;
        await core.invoke("new_session", { room: rid, title: "Plan Mode E2E Thread" });
        return rid;
      });
      ov = (await browser.tauri.execute(async ({ core }) => {
        return await core.invoke("get_overview");
      })) as OverviewShape;
    } else if (!ov.rooms.some((r) => r.sessions.length > 0)) {
      await browser.tauri.execute(
        async ({ core }, rid: string) => {
          return await core.invoke("new_session", {
            room: rid,
            title: "Plan Mode E2E Thread",
          });
        },
        ov.rooms[0].id,
      );
      ov = (await browser.tauri.execute(async ({ core }) => {
        return await core.invoke("get_overview");
      })) as OverviewShape;
    }

    const planToggle = await browser.$("[data-testid='plan-mode-toggle']");
    await planToggle.waitForDisplayed({ timeout: 15000 });
    expect(await planToggle.isDisplayed()).toBe(true);

    // Typing a plan-like prompt suggests Plan Mode without turning it on automatically
    const composer = await browser.$("textarea");
    await composer.setValue("now create a plan on this");
    await browser.waitUntil(
      async () => (await planToggle.getText()).includes("Suggested"),
      { timeout: 5000 },
    );
    await composer.setValue("");

    await planToggle.click();

    const targetSession =
      ov.rooms.find((r) => r.sessions.length > 0)?.sessions[0]?.id ?? null;
    expect(targetSession).toBeTruthy();

    const created = (await browser.tauri.execute(
      async ({ core }, sessId: string) => {
        return await core.invoke("save_thread_plan", {
          session: sessId,
          title: "WDIO Test Plan",
          overview: "Verify Plans tab end-to-end",
          bodyMd:
            "## Goal\nVerify the Plans tab renders .plan.md with model/thinking controls.\n\n## Tasks\n### Task 1: Check UI\n- [ ] Toggle todo",
          agent: "gemini",
          model: "gemini-2.5-pro",
          reasoningEffort: "high",
          params: { instructions: "Run smoke checks", useWorktree: false },
          goals: ["Plans tab renders cleanly", "Todos toggle live"],
          todos: [
            { id: "wdio-t1", content: "Inspect Plan Mode UI", status: "pending" },
          ],
        });
      },
      targetSession!,
    )) as { id: string; title: string };
    expect(created.title).toBe("WDIO Test Plan");

    const plansTab = await browser.$("[data-testid='tab-plans']");
    await plansTab.waitForDisplayed({ timeout: 10000 });
    await plansTab.click();

    const switcher = await browser.$("[data-testid='plan-switcher-btn']");
    await switcher.waitForDisplayed({ timeout: 10000 });
    await switcher.click();

    const planItem = await browser.$(`[data-testid='plan-list-item-${created.id}']`);
    await planItem.waitForDisplayed({ timeout: 10000 });
    await planItem.click();

    const execBar = await browser.$("[data-testid='plan-execution-bar']");
    await execBar.waitForDisplayed({ timeout: 10000 });
    expect(await execBar.isDisplayed()).toBe(true);

    const goalsTodos = await browser.$("[data-testid='plan-goals-and-todos']");
    await goalsTodos.waitForDisplayed({ timeout: 10000 });
    expect(await goalsTodos.getText()).toContain("Plans tab renders cleanly");

    const todoBtn = await browser.$("[data-testid='plan-todo-wdio-t1']");
    await todoBtn.waitForDisplayed({ timeout: 10000 });
    await todoBtn.click();

    await browser.waitUntil(
      async () => (await todoBtn.getText()).includes("completed"),
      { timeout: 10000 },
    );

    const implementBtn = await browser.$("[data-testid='implement-plan-btn']");
    expect(await implementBtn.isDisplayed()).toBe(true);
    expect(await implementBtn.isEnabled()).toBe(true);

    // 2. Verify Clarification Gate: plan with open questions locks Implement until answered/skipped
    const clarPlan = (await browser.tauri.execute(
      async ({ core }, sessId: string) => {
        return await core.invoke("save_thread_plan", {
          session: sessId,
          title: "Clarify Gate Plan",
          overview: "Plan with open ambiguities",
          bodyMd: "## Goal\nResolve ambiguity before executing.",
          agent: "gemini",
          questions: [
            {
              id: "q1",
              prompt: "Keep legacy phrase?",
              context: "Line 108 in CLI README",
              options: [
                { id: "o1", label: "Keep as-is (Recommended)", recommended: true },
                { id: "o2", label: "Reword to Token Auth" },
                { id: "o3", label: "Remove section" },
              ],
              allow_custom: true,
            },
            {
              id: "q2",
              prompt: "Add UTM param?",
              options: [
                { id: "o1", label: "Add UTM (Recommended)", recommended: true },
                { id: "o2", label: "Leave bare" },
                { id: "o3", label: "Skip" },
              ],
            },
          ],
        });
      },
      targetSession!,
    )) as { id: string; status: string };
    expect(clarPlan.status).toBe("needs_clarification");

    await switcher.click();
    const clarItem = await browser.$(`[data-testid='plan-list-item-${clarPlan.id}']`);
    await clarItem.waitForDisplayed({ timeout: 10000 });
    await clarItem.click();

    // Implement must be disabled while questions are pending
    await browser.waitUntil(async () => !(await implementBtn.isEnabled()), {
      timeout: 10000,
    });

    // Pick option 0 on q1 and enter custom text on q2, then submit
    const q1Opt0 = await browser.$("[data-testid='plan-question-q1-opt-0']");
    await q1Opt0.waitForDisplayed({ timeout: 10000 });
    await q1Opt0.click();

    const q2Custom = await browser.$("[data-testid='plan-question-q2-custom']");
    await q2Custom.setValue("Use utm_campaign=oss-launch");

    const submitQs = await browser.$(`[data-testid='submit-plan-questions-${clarPlan.id}']`);
    await browser.waitUntil(async () => await submitQs.isEnabled(), { timeout: 5000 });
    await submitQs.click();

    // Once resolved, Implement unlocks
    await browser.waitUntil(async () => await implementBtn.isEnabled(), {
      timeout: 10000,
    });
  });
});
