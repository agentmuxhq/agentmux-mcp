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

    // 3. Verify Changes tab renders in-place snapshot diffs, Rewind Run, and explicit Commit -> Push Gate
    const mockRepoPath = "/tmp/agentmux-e2e-repo";
    const baseSnap = (status: string, fileCount: number) => ({
      id: "snap-e2e-1",
      ticketId: "T-e2e-1",
      planId: created.id,
      agent: "gemini",
      mode: "inplace",
      status,
      createdAt: new Date().toISOString(),
      finishedAt: new Date().toISOString(),
      fileCount,
    });
    const diffState = {
      sessionId: targetSession,
      initialDiff: {
        sessionId: targetSession,
        snapshots: [baseSnap("active", 1)],
        repos: [
          {
            repo: mockRepoPath,
            repoName: "e2e-cli",
            worktree: `inplace:${mockRepoPath}`,
            mode: "inplace",
            snapshotId: "snap-e2e-1",
            branch: "main",
            mainBranch: "main",
            remoteName: "origin",
            remoteUrl: "git@github.com:apito-io/cli.git",
            aheadCount: 0,
            approvedFiles: ["README.md"],
            baseOid: "abc123",
            activeLease: null,
            latestCheck: null,
            additions: 1,
            deletions: 1,
            files: [
              {
                path: "README.md",
                oldPath: null,
                status: "M",
                binary: false,
                additions: 1,
                deletions: 1,
                reviewStatus: "accepted",
                hunks: [
                  {
                    index: 0,
                    header: "@@ -1,1 +1,1 @@",
                    oldStart: 1,
                    oldCount: 1,
                    newStart: 1,
                    newCount: 1,
                    additions: 1,
                    deletions: 1,
                    lines: [
                      { kind: "del", oldLine: 1, newLine: null, text: "Old text" },
                      { kind: "add", oldLine: null, newLine: 1, text: "New text" },
                    ],
                  },
                ],
              },
            ],
          },
        ],
        totalFiles: 0,
        totalAdditions: 1,
        totalDeletions: 1,
      },
      committedDiff: {
        sessionId: targetSession,
        snapshots: [baseSnap("committed", 0)],
        repos: [
          {
            repo: mockRepoPath,
            repoName: "e2e-cli",
            worktree: `inplace:${mockRepoPath}`,
            mode: "inplace",
            snapshotId: "snap-e2e-1",
            branch: "main",
            mainBranch: "main",
            remoteName: "origin",
            remoteUrl: "git@github.com:apito-io/cli.git",
            aheadCount: 1,
            approvedFiles: [],
            baseOid: "abc123",
            activeLease: null,
            latestCheck: null,
            additions: 0,
            deletions: 0,
            files: [],
          },
        ],
        totalFiles: 0,
        totalAdditions: 0,
        totalDeletions: 0,
      },
    };
    const pushedDiff = {
      sessionId: targetSession,
      snapshots: [baseSnap("committed", 0)],
      repos: [{ ...diffState.committedDiff.repos[0], aheadCount: 0 }],
      totalFiles: 0,
      totalAdditions: 0,
      totalDeletions: 0,
    };

    await browser.tauri.execute(
      (_tauri, payload: { initialDiff: unknown; committedDiff: unknown; pushedDiff: unknown }) => {
        const w = window as unknown as {
          __TAURI__: { core: { invoke: (cmd: string, args?: unknown) => Promise<unknown> } };
          __AGENTMUX_MOCK_INVOKE__?: (cmd: string, args?: unknown) => Promise<unknown>;
          __e2eDiffStage?: string;
        };
        w.__e2eDiffStage = "initial";
        w.__AGENTMUX_MOCK_INVOKE__ = async (cmd: string, args?: unknown) => {
          if (cmd === "get_thread_diff") {
            if (w.__e2eDiffStage === "committed") return payload.committedDiff;
            if (w.__e2eDiffStage === "pushed") return payload.pushedDiff;
            return payload.initialDiff;
          }
          if (cmd === "get_thread_file_contents") {
            return {
              path: "README.md",
              binary: false,
              beforeText: "line 1\nline 2\nOld text\nline 4\nline 5\nline 6\nline 7\nline 8\nline 9\nline 10\n",
              afterText: "line 1\nline 2\nNew text\nline 4\nline 5\nline 6\nline 7\nline 8\nline 9\nline 10\n",
            };
          }
          if (cmd === "commit_thread_repo") {
            w.__e2eDiffStage = "committed";
            return payload.committedDiff;
          }
          if (cmd === "push_thread_repo") {
            w.__e2eDiffStage = "pushed";
            return payload.pushedDiff;
          }
          return await w.__TAURI__.core.invoke(cmd, args);
        };
      },
      {
        initialDiff: diffState.initialDiff,
        committedDiff: diffState.committedDiff,
        pushedDiff,
      },
    );

    const changesTab = await browser.$("[data-testid='tab-changes']");
    await changesTab.waitForDisplayed({ timeout: 10000 });
    await changesTab.click();

    // Double-click file row to open full two-column Split Diff editor
    const fileRow = await browser.$("[data-testid='changed-file-README.md']");
    await fileRow.waitForDisplayed({ timeout: 10000 });
    await browser.tauri.execute(() => {
      const el = document.querySelector("[data-testid='changed-file-README.md']");
      el?.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });

    const splitModal = await browser.$("[data-testid='split-diff-modal']");
    await splitModal.waitForDisplayed({ timeout: 10000 });
    expect(await splitModal.getText()).toContain("Before (Old)");
    expect(await splitModal.getText()).toContain("Modified (New)");
    expect(await splitModal.getText()).toContain("Old text");
    expect(await splitModal.getText()).toContain("New text");

    const closeSplit = await browser.$("[data-testid='split-diff-close-btn']");
    await closeSplit.click();
    await browser.waitUntil(async () => !(await splitModal.isExisting()), {
      timeout: 5000,
    });

    const commitBtn = await browser.$("[data-testid='commit-approved-btn']");
    await commitBtn.waitForDisplayed({ timeout: 10000 });
    const commitInput = await browser.$("[data-testid='commit-msg-input']");
    await commitInput.setValue("docs(readme): verified by user");
    await commitBtn.click();

    const pushBtn = await browser.$("[data-testid='push-repo-btn']");
    await pushBtn.waitForDisplayed({ timeout: 10000 });
    expect(await pushBtn.getText()).toContain("Push to origin/main (1 ahead)");
    await pushBtn.click();

    await browser.waitUntil(async () => !(await pushBtn.isExisting()), {
      timeout: 5000,
    });

    await browser.tauri.execute(() => {
      const w = window as unknown as {
        __AGENTMUX_MOCK_INVOKE__?: unknown;
      };
      delete w.__AGENTMUX_MOCK_INVOKE__;
    });
  });
});
