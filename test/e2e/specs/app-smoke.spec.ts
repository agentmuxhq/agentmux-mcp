import { browser, expect } from "@wdio/globals";

interface OverviewShape {
  rooms: { id: string; name: string }[];
  providers: { id: string }[];
  catalog: { id: string; supportedConnections?: string[] }[];
}

interface ProviderUsageShape {
  agent: string;
  status: string;
  windows: { id: string; limitAmount: number | null }[];
}

describe("AgentMux Tauri Desktop E2E", () => {
  it("initializes @wdio/tauri-plugin inside the native webview", async () => {
    const ready = (await browser.tauri.execute(() => ({
      hasWdioTauri:
        typeof (window as unknown as { wdioTauri?: unknown }).wdioTauri === "object",
      hasTauriCore:
        typeof (window as unknown as { __TAURI__?: { core?: { invoke?: unknown } } }).__TAURI__
          ?.core?.invoke === "function",
    }))) as { hasWdioTauri: boolean; hasTauriCore: boolean };
    expect(ready.hasWdioTauri).toBe(true);
    expect(ready.hasTauriCore).toBe(true);
  });

  it("renders the desktop shell, Bots/Bridge rooms, and Status Usage & Quotas card", async () => {
    const usageHeading = await browser.$("//*[contains(text(), 'Usage & Quotas')]");
    await usageHeading.waitForDisplayed({ timeout: 15000 });
    expect(await usageHeading.isDisplayed()).toBe(true);

    const botsToggle = await browser.$("[data-testid='bots-toggle']");
    await botsToggle.waitForDisplayed({ timeout: 10000 });
    expect(await botsToggle.isDisplayed()).toBe(true);

    const overview = (await browser.tauri.execute(async ({ core }) => {
      return await core.invoke("get_overview");
    })) as { rooms: { title: string }[] };
    expect(overview.rooms.length).toBeGreaterThan(0);
    const firstRoom = await browser.$(`//*[contains(text(), '${overview.rooms[0].title}')]`);
    await firstRoom.waitForDisplayed({ timeout: 10000 });
    expect(await firstRoom.isDisplayed()).toBe(true);
  });

  it("invokes real Rust backend commands (get_overview & get_provider_usage)", async () => {
    const overview = (await browser.tauri.execute(async ({ core }) => {
      return await core.invoke("get_overview");
    })) as OverviewShape;

    expect(Array.isArray(overview.rooms)).toBe(true);
    expect(overview.rooms.length).toBeGreaterThan(0);
    expect(overview.providers.some((p) => p.id === "cursor")).toBe(true);
    expect(overview.providers.some((p) => p.id === "claude")).toBe(true);
    expect(overview.providers.some((p) => p.id === "chatgpt")).toBe(true);
    for (const expectedId of [
      "hermes",
      "nous",
      "deepseek",
      "minimax",
      "openrouter",
      "zai",
      "kimi",
    ]) {
      expect(overview.catalog.some((c) => c.id === expectedId)).toBe(true);
      expect(overview.providers.some((p) => p.id === expectedId)).toBe(true);
    }

    const hermesNousPing = (await browser.tauri.execute(async ({ core }) => {
      const hArr = (await core.invoke("check_provider_health", {
        agent: "hermes",
      })) as { status: string; detail: string }[];
      const nArr = (await core.invoke("check_provider_health", {
        agent: "nous",
      })) as { status: string; detail: string }[];
      const nUsage = (await core.invoke("get_provider_usage", {
        agent: "nous",
        refresh: true,
      })) as { status: string; windows: unknown[] }[];
      const routerSt = (await core.invoke("get_local_router_status")) as {
        available: boolean;
        model: { version: number; topK: number; tau: number };
      };
      return { h: hArr[0], n: nArr[0], nUsage: nUsage[0], routerSt };
    })) as {
      h: { status: string; detail: string };
      n: { status: string; detail: string };
      nUsage: { status: string; windows: unknown[] };
      routerSt: {
        available: boolean;
        model: { version: number; topK: number; tau: number };
      };
    };
    console.log("LIVE HERMES PING:", JSON.stringify(hermesNousPing.h));
    console.log("LIVE NOUS PING:", JSON.stringify(hermesNousPing.n));
    console.log("LIVE NOUS USAGE:", JSON.stringify(hermesNousPing.nUsage));
    console.log("LIVE LOCAL ROUTER:", JSON.stringify(hermesNousPing.routerSt));
    expect(["online", "not_configured", "auth_error", "not_installed"]).toContain(
      hermesNousPing.h.status,
    );
    expect(["online", "not_configured", "auth_error", "offline"]).toContain(
      hermesNousPing.n.status,
    );
    expect(hermesNousPing.routerSt.available).toBe(true);
    expect(hermesNousPing.routerSt.model.version).toBe(1);
    expect(hermesNousPing.routerSt.model.topK).toBe(8);

    const grokUsage = (await browser.tauri.execute(async ({ core }) => {
      return await core.invoke("get_provider_usage", { agent: "grok", refresh: true });
    })) as ProviderUsageShape[];

    expect(grokUsage).toHaveLength(1);
    expect(grokUsage[0].agent).toBe("grok");
    expect(grokUsage[0].status).toBe("ok");
    expect(
      grokUsage[0].windows.some((w) => w.id === "hourly_asks" && w.limitAmount === 30),
    ).toBe(true);
  });

  it("opens Settings modal and navigates Providers & Bots", async () => {
    const settingsBtn = await browser.$("//button[contains(., 'Settings')]");
    await settingsBtn.waitForDisplayed({ timeout: 10000 });
    await settingsBtn.click();

    const agentsTab = await browser.$("//button[contains(., 'Providers & Bots')]");
    await agentsTab.waitForDisplayed({ timeout: 10000 });
    await agentsTab.click();

    const multiProfile = await browser.$("//*[contains(text(), 'Multi-Profile')]");
    await multiProfile.waitForDisplayed({ timeout: 10000 });
    expect(await multiProfile.isDisplayed()).toBe(true);

    const closeBtn = await browser.$("//div[contains(@class,'fixed')]//button[.//*[local-name()='svg']]");
    if (await closeBtn.isExisting()) {
      await closeBtn.click();
    } else {
      await browser.keys("Escape");
    }
  });

  it("shows Bots-only sidebar (with quota rings) and opens live Provider::ping status from Status panel", async () => {
    // Left sidebar must not show the old redundant Providers section
    const oldProvidersToggle = await browser.$("[data-testid='providers-toggle']");
    expect(await oldProvidersToggle.isExisting()).toBe(false);

    // Bots section shows seeded bots + manage providers shortcut
    const manageProvs = await browser.$("[data-testid='manage-providers-btn']");
    expect(await manageProvs.isDisplayed()).toBe(true);

    // Verify Monitor tab (renamed from Status) + Global Daemon/Public pills above version
    const monitorTab = await browser.$("[data-testid='right-tab-monitor']");
    await monitorTab.waitForDisplayed({ timeout: 10000 });
    expect(await monitorTab.getText()).toBe("Monitor");

    const daemonPill = await browser.$("[data-testid='global-daemon-pill']");
    await daemonPill.waitForDisplayed({ timeout: 10000 });
    const tunnelPill = await browser.$("[data-testid='global-tunnel-pill']");
    expect(await tunnelPill.isDisplayed()).toBe(true);

    // Clicking Public pill jumps directly to Settings -> Public Access
    await tunnelPill.click();
    const accessHeading = await browser.$("//*[contains(text(), 'Public Access') or contains(text(), 'Public access')]");
    await accessHeading.waitForDisplayed({ timeout: 10000 });
    const closeSettings = await browser.$("//div[contains(@class,'fixed')]//button[.//*[local-name()='svg']]");
    if (await closeSettings.isExisting()) await closeSettings.click();

    // Clicking a provider inside Monitor -> Health & Handshakes opens ConnectModal with live ping status
    const claudeRow = await browser.$("[data-testid='status-provider-row-claude']");
    await claudeRow.waitForDisplayed({ timeout: 10000 });
    await claudeRow.click();

    const modalTitle = await browser.$("//h2[contains(., 'Edit Claude')]");
    await modalTitle.waitForDisplayed({ timeout: 10000 });

    const pingBtn = await browser.$("//div[contains(@class,'fixed')]//button[contains(., 'Ping') or contains(., 'Send test ping')]");
    await pingBtn.waitForDisplayed({ timeout: 10000 });
    expect(await pingBtn.isDisplayed()).toBe(true);

    const closeBtn = await browser.$("//div[contains(@class,'fixed')]//button[.//*[local-name()='svg']]");
    if (await closeBtn.isExisting()) {
      await closeBtn.click();
    } else {
      await browser.keys("Escape");
    }
  });

  it("supports Tauri command mocking via browser.tauri.mock", async () => {
    const mock = await browser.tauri.mock("get_app_setting");
    await mock.mockReturnValue("wdio-mock-value");

    const val = (await browser.tauri.execute(async ({ core }) => {
      return await core.invoke("get_app_setting", { key: "updates.auto" });
    })) as string;
    expect(val).toBe("wdio-mock-value");

    await mock.mockRestore();
  });
});
