import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import type { TauriCapabilities, TauriServiceOptions } from "@wdio/tauri-service";

const ROOT = import.meta.dirname;
const DEFAULT_BIN = path.resolve(
  ROOT,
  process.platform === "win32"
    ? "target/debug/agentmux-app.exe"
    : "target/debug/agentmux-app",
);
const APP_BINARY = process.env.AGENTMUX_E2E_BINARY
  ? path.resolve(ROOT, process.env.AGENTMUX_E2E_BINARY)
  : DEFAULT_BIN;

// By default use the developer's existing ~/.agentmux setup, DB, Keychain, and rooms.
// Pass AGENTMUX_E2E_ISOLATED=1 (e.g. in CI) to use a clean temporary AGENTMUX_HOME instead.
const ISOLATED = process.env.AGENTMUX_E2E_ISOLATED === "1";
const ISOLATED_HOME = ISOLATED
  ? process.env.AGENTMUX_HOME || path.join(os.tmpdir(), `agentmux-wdio-${process.pid}`)
  : undefined;

const EMBEDDED_PORT = Number(process.env.TAURI_WEBDRIVER_PORT || 4446);

const serviceEnv: Record<string, string> = {
  TAURI_WEBDRIVER_PORT: String(EMBEDDED_PORT),
};
if (ISOLATED && ISOLATED_HOME) {
  fs.mkdirSync(path.join(ISOLATED_HOME, "run"), { recursive: true });
  fs.writeFileSync(path.join(ISOLATED_HOME, "run", "paused"), "wdio-e2e\n");
  process.env.AGENTMUX_HOME = ISOLATED_HOME;
  process.env.AGENTMUX_SKIP_KEYCHAIN = "1";
  serviceEnv.AGENTMUX_HOME = ISOLATED_HOME;
  serviceEnv.AGENTMUX_SKIP_KEYCHAIN = "1";
}

export const config: WebdriverIO.Config = {
  runner: "local",
  specs: ["./test/e2e/specs/app-smoke.spec.ts"],
  suites: {
    smoke: ["./test/e2e/specs/app-smoke.spec.ts"],
    inbox: ["./test/e2e/specs/inbox-multi-bot.spec.ts"],
    gemini: ["./test/e2e/specs/cursor-gemini-thread.spec.ts"],
    openui: ["./test/e2e/specs/openui-generative.spec.ts"],
    showcase: ["./test/e2e/specs/openui-showcase.spec.ts"],
    plans: ["./test/e2e/specs/plans-mode.spec.ts"],
    bots: ["./test/e2e/specs/bots-mode.spec.ts"],
  },
  maxInstances: 1,
  maxInstancesPerCapability: 1,

  services: [
    [
      "tauri",
      {
        appBinaryPath: APP_BINARY,
        driverProvider: "embedded",
        embeddedPort: EMBEDDED_PORT,
        startTimeout: 60000,
        commandTimeout: 30000,
        captureBackendLogs: true,
        captureFrontendLogs: true,
        backendLogLevel: "info",
        frontendLogLevel: "info",
        restoreMocks: true,
        ...(Object.keys(serviceEnv).length > 0 ? { env: serviceEnv } : {}),
      } satisfies TauriServiceOptions,
    ],
  ],

  capabilities: [
    {
      browserName: "tauri",
      "tauri:options": {
        application: APP_BINARY,
      },
    } as TauriCapabilities & WebdriverIO.Capabilities,
  ],

  logLevel: "warn",
  bail: 0,
  waitforTimeout: 15000,
  connectionRetryTimeout: 90000,
  connectionRetryCount: 3,

  framework: "mocha",
  mochaOpts: {
    ui: "bdd",
    timeout: 180000,
  },

  reporters: ["spec"],

  onPrepare: async () => {
    if (!fs.existsSync(APP_BINARY)) {
      throw new Error(
        `AgentMux desktop binary not found at ${APP_BINARY}. Build it first with: bun run test:e2e`,
      );
    }
  },

  onComplete: async () => {
    if (ISOLATED && ISOLATED_HOME) {
      fs.rmSync(ISOLATED_HOME, { recursive: true, force: true });
    }
  },
};
