import net from "node:net";
import { browser, expect } from "@wdio/globals";

interface McpReply {
  status?: string;
  answer?: string;
  from?: string;
  ticket?: string;
  thread?: string;
  choice?: string;
  options?: { pick?: string; session?: string; thread?: string }[];
  error?: string;
  [k: string]: unknown;
}

function callDaemon(
  sockPath: string,
  agent: string,
  cwd: string,
  toolName: string,
  args: Record<string, unknown>,
  timeoutMs = 105_000,
): Promise<McpReply> {
  return new Promise((resolve, reject) => {
    const sock = net.createConnection(sockPath);
    let buf = "";
    const timer = setTimeout(() => {
      sock.destroy();
      reject(new Error(`Timed out waiting for ${toolName} reply over ${sockPath}`));
    }, timeoutMs);

    sock.on("error", (err) => {
      clearTimeout(timer);
      reject(err);
    });

    sock.on("connect", () => {
      const hello = JSON.stringify({
        agentmux_hello: { agent, cwd, hop: 0, ticket: "" },
      });
      const init = JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: {},
      });
      const call = JSON.stringify({
        jsonrpc: "2.0",
        id: 2,
        method: "tools/call",
        params: { name: toolName, arguments: args },
      });
      sock.write(`${hello}\n${init}\n${call}\n`);
    });

    sock.on("data", (chunk) => {
      buf += chunk.toString("utf8");
      const lines = buf.split("\n");
      buf = lines.pop() ?? "";
      for (const line of lines) {
        if (!line.trim()) continue;
        try {
          const msg = JSON.parse(line);
          if (msg.id === 2) {
            clearTimeout(timer);
            sock.end();
            const text = msg?.result?.content?.[0]?.text ?? "";
            if (msg?.result?.isError) {
              resolve({ status: "error", error: text });
              return;
            }
            try {
              resolve(JSON.parse(text));
            } catch {
              resolve({ answer: text });
            }
            return;
          }
        } catch {
          // ignore partial lines
        }
      }
    });
  });
}

async function askInThread(
  sockPath: string,
  args: Record<string, unknown>,
  timeoutMs = 105_000,
): Promise<McpReply> {
  let res = await callDaemon(sockPath, "cursor", "", "mux_ask_peer", args, timeoutMs);
  for (let step = 0; step < 3 && res.status === "needs_choice" && res.choice; step++) {
    const pickOpt =
      res.options?.find(
        (o) =>
          o.thread === args.topic ||
          o.session === "sess-43b5187cbfd1" ||
          (o as { profile?: string }).profile === args.to ||
          (o as { bot?: string }).bot === args.to,
      ) ?? res.options?.[0];
    res = await callDaemon(
      sockPath,
      "cursor",
      "",
      "mux_ask_peer",
      {
        ...args,
        choice: res.choice,
        pick: pickOpt?.pick ?? "1",
      },
      timeoutMs,
    );
  }
  return res;
}

describe("Existing Inbox Multi-Bot Conversation E2E", function () {
  this.timeout(300_000);

  it("opens the existing Inbox 'live smoke test' thread, checks live Usage & Quotas, and tests Cursor -> Gemini + ChatGPT + Grok bots", async () => {
    let sockPath = "";
    let providers: { id: string; name: string; wakeKind?: string; registered?: boolean }[] = [];

    await browser.waitUntil(
      async () => {
        const ov = (await browser.tauri.execute(async ({ core }) => {
          return await core.invoke("get_overview");
        })) as {
          daemon: string;
          socket: string;
          providers: { id: string; name: string; wakeKind?: string; registered?: boolean }[];
        };
        if (ov.socket) {
          sockPath = ov.socket;
          providers = ov.providers;
          return ov.daemon === "embedded" || ov.daemon === "external";
        }
        return false;
      },
      { timeout: 15_000, timeoutMsg: "AgentMux overview/socket not ready" },
    );

    // 1. Click the existing Inbox room and 'live smoke test' thread in the UI
    const inboxBtn = await browser.$("//button[contains(., 'Inbox')]");
    await inboxBtn.waitForDisplayed({ timeout: 10_000 });
    await inboxBtn.click();

    const topic = "live smoke test";
    const threadBtn = await browser.$(`//button[contains(., '${topic}')]`);
    await threadBtn.waitForDisplayed({ timeout: 10_000 });
    await threadBtn.click();

    // 2. Verify live Provider::ping health across ALL configured providers (and sweep/cancel any stuck ticket)
    const healthAll = (await browser.tauri.execute(async ({ core }) => {
      return await core.invoke("check_provider_health", { agent: null, refresh: true });
    })) as {
      agent: string;
      status: string;
      reachable: boolean;
      detail: string;
      waitingTicket: string | null;
      latencyMs: number;
    }[];
    console.log(
      "[E2E Provider::ping Health]",
      healthAll.map((h) => ({
        agent: h.agent,
        status: h.status,
        reachable: h.reachable,
        ms: h.latencyMs,
        waiting: h.waitingTicket,
        detail: h.detail.slice(0, 80),
      })),
    );
    const claudeH = healthAll.find((h) => h.agent === "claude");
    expect(claudeH?.status).toBe("auth_error");
    expect(claudeH?.reachable).toBe(false);
    const opencodeH = healthAll.find((h) => h.agent === "opencode");
    expect(opencodeH?.status).toBe("offline");
    expect(opencodeH?.reachable).toBe(false);

    // Cancel any leftover waiting ticket from previous run (e.g. T-b7c1f2fe11fa) so UI isn't stuck
    for (const h of healthAll) {
      if (h.waitingTicket) {
        await browser.tauri.execute(
          async ({ core }, tid) => await core.invoke("cancel_ticket", { ticketId: tid }),
          h.waitingTicket,
        );
      }
    }

    // Verify preflight ping refuses offline/auth_error provider before creating any ticket
    const preflightClaude = await callDaemon(sockPath, "cursor", "", "mux_ask_peer", {
      to: "claude",
      room: "Inbox",
      topic,
      question: "Are you logged in?",
      wait_s: 5,
    });
    console.log("[E2E Preflight Claude]", preflightClaude);
    expect(preflightClaude.status).toBe("error");
    expect(String(preflightClaude.error ?? "").toLowerCase()).toContain("auth error");

    // 3. Verify live Usage & Quotas works against existing DB + Keychain
    const usageAll = (await browser.tauri.execute(async ({ core }) => {
      return await core.invoke("get_provider_usage", { agent: null, refresh: true });
    })) as { agent: string; status: string; planType: string | null; windows: { id: string; usedPercent: number | null }[] }[];
    console.log(
      "[E2E Usage & Quotas]",
      usageAll.map((u) => ({
        agent: u.agent,
        status: u.status,
        plan: u.planType,
        windows: u.windows.length,
      })),
    );
    expect(usageAll.length).toBeGreaterThan(0);

    // 3. Cursor -> Gemini in existing Inbox 'live smoke test' thread
    const geminiRes = await askInThread(sockPath, {
      to: "gemini",
      room: "Inbox",
      topic,
      question:
        "Call mux_whoami from agentmux, then reply in one sentence confirming your agent id and that read-only MCP access works inside this Inbox thread.",
      wait_s: 95,
    });
    console.log("[E2E Gemini in Inbox]", JSON.stringify(geminiRes, null, 2));
    expect(geminiRes.status).toBe("answered");
    expect(String(geminiRes.answer ?? "").toLowerCase()).not.toContain(
      "not available in the current plan mode",
    );
    expect(String(geminiRes.answer ?? "").toLowerCase()).toContain("gemini");

    // 4. Cursor -> ChatGPT/Codex in the SAME Inbox thread
    const chatgptRes = await askInThread(sockPath, {
      to: "chatgpt",
      room: "Inbox",
      topic,
      question:
        "Call mux_whoami from agentmux, read the recent messages in this thread, and reply in one sentence confirming ChatGPT/Codex works in this Inbox thread.",
      wait_s: 95,
    });
    console.log("[E2E ChatGPT in Inbox]", JSON.stringify(chatgptRes, null, 2));
    expect(chatgptRes.status).toBe("answered");
    expect(String(chatgptRes.answer ?? "").length).toBeGreaterThan(0);

    // 5. Bring configured Grok bots into the SAME Inbox thread and log each response
    const grokBots = providers
      .filter((p) => p.id === "grok" || p.id.startsWith("grok:"))
      .map((p) => p.id);

    for (const botId of grokBots) {
      const botRes = await askInThread(
        sockPath,
        {
          to: botId,
          room: "Inbox",
          topic,
          question: `Say hello in one sentence and confirm ${botId} received this message in the Inbox 'live smoke test' thread.`,
          wait_s: 45,
        },
        60_000,
      );
      console.log(`[E2E ${botId} in Inbox]`, JSON.stringify(botRes, null, 2));
    }

    // 6. Verify replies render in the live desktop UI thread
    const geminiLabel = await browser.$("//*[contains(text(), 'Gemini CLI')]");
    await geminiLabel.waitForDisplayed({ timeout: 10_000 });
    expect(await geminiLabel.isDisplayed()).toBe(true);

    const chatgptLabel = await browser.$("//*[contains(text(), 'ChatGPT')]");
    await chatgptLabel.waitForDisplayed({ timeout: 10_000 });
    expect(await chatgptLabel.isDisplayed()).toBe(true);
  });
});
