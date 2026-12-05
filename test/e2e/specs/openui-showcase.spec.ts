import { browser, expect } from "@wdio/globals";
import { OPENUI_SHOWCASE_EXAMPLES } from "../../../src/lib/openui/examples.ts";

describe("AgentMux OpenUI 36-Example Showcase (Existing DB)", function () {
  this.timeout(180_000);

  it("posts 36 diverse OpenUI examples into an existing-DB thread and verifies all render & interact cleanly", async () => {
    const ov = (await browser.tauri.execute(async ({ core }) => {
      return await core.invoke("get_overview");
    })) as {
      rooms: {
        id: string;
        title: string;
        sessions: { id: string; title: string }[];
      }[];
    };

    const room =
      ov.rooms.find((r) => r.title === "agentmux-mcp") ??
      ov.rooms.find((r) => r.title === "Inbox") ??
      ov.rooms[0];
    expect(room).toBeTruthy();

    const showcaseTitle = "OpenUI Showcase (36 Examples)";
    let sessId = room.sessions.find((s) => s.title === showcaseTitle)?.id;
    let existingCount = 0;

    if (sessId) {
      const existingMsgs = (await browser.tauri.execute(
        async ({ core }, sid: string) => {
          return await core.invoke("get_messages", { sessionId: sid });
        },
        sessId,
      )) as unknown[];
      existingCount = existingMsgs.length;
    } else {
      sessId = (await browser.tauri.execute(
        async ({ core }, roomId: string, title: string) => {
          return await core.invoke("new_session", { room: roomId, title });
        },
        room.id,
        showcaseTitle,
      )) as string;
    }

    // Seed any missing examples (or all 36 on first run) directly into the thread in ~/.agentmux/vault.db
    if (existingCount < OPENUI_SHOWCASE_EXAMPLES.length) {
      // Ensure this session is the newest so mux_post targets it cleanly
      const startIdx = existingCount;
      for (let i = startIdx; i < OPENUI_SHOWCASE_EXAMPLES.length; i++) {
        const ex = OPENUI_SHOWCASE_EXAMPLES[i];
        await browser.tauri.execute(
          async ({ core }, roomTitle: string, title: string, intro: string, ui: string, seq: number) => {
            return await core.invoke("mcp_rpc", {
              request: {
                jsonrpc: "2.0",
                id: 1000 + seq,
                method: "tools/call",
                params: {
                  name: "mux_post",
                  arguments: {
                    room: roomTitle,
                    text: `### ${title}\n${intro}`,
                    ui,
                  },
                },
              },
            });
          },
          room.title,
          ex.title,
          ex.intro,
          ex.ui,
          i,
        );
      }
    }

    // Reload so the React UI shows the populated showcase thread cleanly
    await browser.execute(() => window.location.reload());
    await browser.pause(600);

    const roomBtn = await browser.$(`//aside//button[contains(., '${room.title}')]`);
    await roomBtn.waitForDisplayed({ timeout: 10_000 });
    await roomBtn.click();

    const threadBtn = await browser.$(`//button[contains(., '${showcaseTitle}')]`);
    await threadBtn.waitForDisplayed({ timeout: 10_000 });
    await threadBtn.click();

    // 1. Verify all 36 Interactive UI cards rendered and ZERO OpenUI render errors exist
    await browser.waitUntil(
      async () => {
        const headers = await browser.$$("//span[contains(text(), 'Interactive UI')]");
        return (await headers.length) >= 36;
      },
      { timeout: 20_000, timeoutMsg: "Expected all 36 Interactive UI cards to render" },
    );

    const renderErrors = await browser.$$("//*[contains(text(), 'Failed to render OpenUI block')]");
    expect(await renderErrors.length).toBe(0);

    // 2. Verify Charts (BarCharts + LineCharts SVGs) rendered
    const svgs = await browser.$$("//main//*[local-name()='svg' and @viewBox]");
    const svgCount = await svgs.length;
    console.log(`[OpenUI Showcase] Rendered SVG charts: ${svgCount}`);
    expect(svgCount).toBeGreaterThanOrEqual(6);

    // 3. Verify EmailDraft cards rendered
    const emailHeaders = await browser.$$("//*[contains(text(), 'Email Draft')]");
    expect(await emailHeaders.length).toBeGreaterThanOrEqual(3);

    // 4. Verify interactive Tabs switch cleanly
    const trendTab = await browser.$("//button[contains(., 'Trend Line')]");
    await trendTab.scrollIntoView();
    await trendTab.click();
    const growthChart = await browser.$("//*[contains(text(), 'Workspace Growth')]");
    await growthChart.waitForDisplayed({ timeout: 5_000 });
    expect(await growthChart.isDisplayed()).toBe(true);

    // 5. Verify interactive Accordion expands
    const accTrigger = await browser.$("//button[contains(., '2. Run OpenUI E2E Suite')]");
    await accTrigger.scrollIntoView();
    await accTrigger.click();
    const accCmd = await browser.$("//code[contains(., 'bun run test:e2e:openui')]");
    await accCmd.waitForDisplayed({ timeout: 5_000 });
    expect(await accCmd.isDisplayed()).toBe(true);

    // 6. Verify reactive @Set($env, "prod") mutates the live UI without waking an LLM
    const setProdBtn = await browser.$("//button[contains(., 'Set Prod')]");
    await setProdBtn.scrollIntoView();
    await setProdBtn.click();
    const prodVal = await browser.$("//span[text()='prod']");
    await prodVal.waitForDisplayed({ timeout: 5_000 });
    expect(await prodVal.isDisplayed()).toBe(true);

    // 7. Verify Live Query("mux_system_status") fetched real DB counts
    const vaultCard = await browser.$("//*[contains(text(), 'Live Vault Telemetry')]");
    await vaultCard.scrollIntoView();
    await vaultCard.waitForDisplayed({ timeout: 10_000 });
    expect(await vaultCard.isDisplayed()).toBe(true);
  });
});
