import net from "node:net";
import path from "node:path";
import { browser, expect } from "@wdio/globals";

function callDaemonAsCursor(
  sockPath: string,
  cwd: string,
  toolName: string,
  args: Record<string, unknown>,
  timeoutMs = 100_000,
): Promise<Record<string, unknown>> {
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
        agentmux_hello: { agent: "cursor", cwd, hop: 0, ticket: "" },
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
              reject(new Error(`MCP error: ${text}`));
              return;
            }
            try {
              resolve(JSON.parse(text));
            } catch {
              resolve({ raw: text });
            }
            return;
          }
        } catch {
          // ignore non-json fragments
        }
      }
    });
  });
}

describe("Cursor -> Gemini Thread E2E (Real Gemini CLI + Read-Only Policy + MCP)", function () {
  this.timeout(120_000);

  it("completes a Cursor -> Gemini conversation in a thread with working AgentMux MCP tools and renders it in UI", async () => {
    const repoWs = path.resolve(import.meta.dirname, "../../..");

    // Wait for the embedded daemon in the running Tauri app to bind agentmux.sock
    let sockPath = "";
    await browser.waitUntil(
      async () => {
        const ov = (await browser.tauri.execute(async ({ core }) => {
          return await core.invoke("get_overview");
        })) as { daemon: string; socket: string };
        if (ov.daemon === "embedded" && ov.socket) {
          sockPath = ov.socket;
          return true;
        }
        return false;
      },
      { timeout: 15_000, timeoutMsg: "Embedded daemon did not start inside Tauri app" },
    );

    // 1. Cursor asks Gemini in a new thread via the real daemon Unix socket
    const res = await callDaemonAsCursor(sockPath, repoWs, "mux_ask_peer", {
      to: "gemini",
      topic: "Gemini MCP Health Check",
      question:
        "Call mux_whoami from agentmux, confirm your agent id, and reply with a 1-sentence health check confirming MCP access works in read-only mode. Do not edit any files.",
      wait_s: 95,
    });

    const answer = String(res.answer ?? "");
    console.log("[E2E Gemini Reply]", JSON.stringify(res, null, 2));
    expect(res.status).toBe("answered");
    expect(answer.length).toBeGreaterThan(0);
    expect(answer.toLowerCase()).not.toContain("not available in the current plan mode");
    expect(answer.toLowerCase()).toContain("gemini");

    // 2. Verify the thread and Gemini's reply are rendered in the native AgentMux desktop UI
    const roomBtn = await browser.$("//button[contains(., 'agentmux-mcp')]");
    await roomBtn.waitForDisplayed({ timeout: 10_000 });
    await roomBtn.click();

    const threadBtn = await browser.$("//button[contains(., 'Gemini MCP Health Check')]");
    await threadBtn.waitForDisplayed({ timeout: 10_000 });
    await threadBtn.click();

    const geminiBadge = await browser.$("//*[contains(text(), 'Gemini CLI')]");
    await geminiBadge.waitForDisplayed({ timeout: 10_000 });
    expect(await geminiBadge.isDisplayed()).toBe(true);
  });
});
