import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open as openDialog } from "@tauri-apps/plugin-dialog";

/** `cursor`, `claude`, `chatgpt`, `grok`, or an added bot such as `grok:job-hunter`. */
export type AgentId = string;
/** A provider type as the backend registry describes it (`providers::catalog`). */
export type ConnectionMethod =
  | "cli"
  | "isolated_cli"
  | "oauth"
  | "api_key"
  | "webhook"
  | "inbox";

export interface CatalogEntry {
  id: string;
  name: string;
  color: string;
  hint: string;
  multiInstance: boolean;
  remoteAccess: boolean;
  wake: "cli" | "api" | "webhook" | "inbox";
  contextHook: boolean;
  defaultConnection?: ConnectionMethod;
  supportedConnections?: ConnectionMethod[];
}

/** Shown before the first overview arrives; the backend catalog replaces it. */
const FALLBACK: CatalogEntry[] = [
  {
    id: "cursor",
    name: "Cursor",
    color: "#1C1C1C",
    hint: "MCP stdio · ~/.cursor/mcp.json",
    multiInstance: false,
    remoteAccess: false,
    wake: "cli",
    contextHook: false,
  },
  {
    id: "grok",
    name: "Grok Bot",
    color: "#000000",
    hint: "MCP stdio · added in Grok Bot settings",
    multiInstance: true,
    remoteAccess: true,
    wake: "webhook",
    contextHook: false,
  },
  {
    id: "claude",
    name: "Claude Code",
    color: "#D97757",
    hint: "MCP stdio · claude mcp add",
    multiInstance: false,
    remoteAccess: false,
    wake: "cli",
    contextHook: true,
  },
  {
    id: "chatgpt",
    name: "ChatGPT",
    color: "#10A37F",
    hint: "MCP stdio · ~/.codex/config.toml",
    multiInstance: false,
    remoteAccess: false,
    wake: "cli",
    contextHook: false,
  },
  {
    id: "gemini",
    name: "Gemini CLI",
    color: "#1A73E8",
    hint: "MCP stdio · ~/.gemini/settings.json",
    multiInstance: false,
    remoteAccess: false,
    wake: "cli",
    contextHook: false,
  },
  {
    id: "claude-desktop",
    name: "Claude Desktop",
    color: "#D97757",
    hint: "MCP stdio · Claude app chats (claude_desktop_config.json)",
    multiInstance: false,
    remoteAccess: false,
    wake: "inbox",
    contextHook: false,
  },
  {
    id: "opencode",
    name: "OpenCode",
    color: "#211E1E",
    hint: "MCP stdio · ~/.config/opencode/opencode.json",
    multiInstance: false,
    remoteAccess: false,
    wake: "cli",
    contextHook: false,
  },
  {
    id: "hermes",
    name: "Hermes Agent",
    color: "#7C3AED",
    hint: "MCP stdio · ~/.hermes/config.yaml",
    multiInstance: false,
    remoteAccess: false,
    wake: "cli",
    contextHook: false,
  },
  {
    id: "nous",
    name: "Nous Portal",
    color: "#6366F1",
    hint: "Nous Portal · OAuth or inference-api.nousresearch.com",
    multiInstance: false,
    remoteAccess: false,
    wake: "api",
    contextHook: false,
  },
  {
    id: "deepseek",
    name: "DeepSeek",
    color: "#4D6BFE",
    hint: "DeepSeek API · api.deepseek.com",
    multiInstance: false,
    remoteAccess: false,
    wake: "api",
    contextHook: false,
  },
  {
    id: "minimax",
    name: "MiniMax",
    color: "#F43F5E",
    hint: "MiniMax Coding Plan · api.minimax.io/anthropic",
    multiInstance: false,
    remoteAccess: false,
    wake: "api",
    contextHook: false,
  },
  {
    id: "openrouter",
    name: "OpenRouter",
    color: "#6467F2",
    hint: "OpenRouter · openrouter.ai/api/v1",
    multiInstance: false,
    remoteAccess: false,
    wake: "api",
    contextHook: false,
  },
  {
    id: "zai",
    name: "Z.ai (GLM)",
    color: "#0EA5E9",
    hint: "Z.ai GLM Coding Plan · api.z.ai/api/coding/paas/v4",
    multiInstance: false,
    remoteAccess: false,
    wake: "api",
    contextHook: false,
  },
  {
    id: "kimi",
    name: "Kimi (Moonshot)",
    color: "#111827",
    hint: "Kimi Coding / Moonshot · api.kimi.com/coding/v1",
    multiInstance: false,
    remoteAccess: false,
    wake: "api",
    contextHook: false,
  },
];

let known: Provider[] = [];
let knownBots: BotConfig[] = [];
let catalog: CatalogEntry[] = FALLBACK;
/** Called whenever the overview refreshes so names/colours of added bots and custom providers resolve everywhere. */
export const setKnownProviders = (
  ps: Provider[],
  cat?: CatalogEntry[],
  bots?: BotConfig[],
) => {
  known = ps;
  if (cat?.length) catalog = cat;
  if (bots) knownBots = bots;
};
export const getCatalog = () => catalog;
export const getKnownBots = () => knownBots;

/** The provider type an agent id belongs to: `grok:job-hunter` → grok, `bot:cursor-rev` → cursor. */
export function providerOf(id: string): CatalogEntry | undefined {
  const bot = knownBots.find((b) => b.id === id);
  const lookupId = bot ? bot.primaryProvider : id;
  const base = lookupId.split(":")[0];
  return (
    catalog.find((c) => c.id === lookupId) ??
    catalog.find((c) => c.id === base)
  );
}

/**
 * One provider's real state, shared by the sidebar and the Connect screen: is AgentMux registered
 * in the agent's config (from detection), and has the agent connected over MCP since.
 * Without detection yet, falls back to the handshake alone.
 */
export interface ProviderHealth {
  agent: string;
  status:
    | "online"
    | "waiting"
    | "offline"
    | "auth_error"
    | "not_installed"
    | "not_configured"
    | "inbox_only"
    | string;
  reachable: boolean;
  detail: string;
  checkedAt: string;
  latencyMs: number;
  openTickets: number;
  waitingTicket: string | null;
  waitingSecs: number | null;
}

export function providerState(
  id: string,
  seen: boolean,
  d?: Detect,
  h?: ProviderHealth,
): {
  label: string;
  on: boolean;
  pulse?: boolean;
  tone: "green" | "amber" | "red" | "zinc";
} {
  if (h) {
    if (h.status === "waiting") {
      const dur = h.waitingSecs != null ? ` (${h.waitingSecs}s)` : "";
      return {
        label: `waiting${dur}`,
        on: false,
        pulse: true,
        tone: "amber",
      };
    }
    if (h.status === "online") {
      return { label: "online", on: true, tone: "green" };
    }
    if (h.status === "inbox_only") {
      return { label: "inbox only", on: false, tone: "amber" };
    }
    if (h.status === "auth_error") {
      return { label: "auth error", on: false, tone: "red" };
    }
    if (h.status === "offline") {
      return { label: "offline", on: false, tone: "red" };
    }
    if (h.status === "not_installed") {
      return { label: "not found", on: false, tone: "zinc" };
    }
    if (h.status === "not_configured") {
      return { label: "not registered", on: false, tone: "zinc" };
    }
  }
  // Remote providers (Grok) are set up in their own app, so only the handshake tells before ping completes.
  if (providerOf(id)?.remoteAccess || !d)
    return seen
      ? { label: "connected", on: true, tone: "green" }
      : { label: "not connected", on: false, tone: "zinc" };
  if (!d.installed) return { label: "not found", on: false, tone: "zinc" };
  if (!d.configured)
    return { label: "not registered", on: false, tone: "zinc" };
  return seen
    ? { label: "connected", on: true, tone: "green" }
    : { label: "restart to connect", on: false, pulse: true, tone: "amber" };
}

export const isGrok = (id: string) => providerOf(id)?.id === "grok";

/** Display info for any agent id, including bots and their self-registered names. */
export function agentMeta(id: string): {
  name: string;
  handle: string;
  color: string;
  subtitle: string | null;
  providerId: string;
  role?: string;
} {
  const bot = knownBots.find((b) => b.id === id);
  const p = known.find((x) => x.id === id);
  const type = providerOf(id);
  const name = bot?.name ?? p?.name ?? type?.name ?? id;
  const roleTag =
    bot && !bot.isDefault ? `${bot.role} · ${type?.name ?? bot.primaryProvider}` : null;
  return {
    name,
    handle: `@${id}`,
    color: bot?.color ?? type?.color ?? "#6B7280",
    subtitle:
      roleTag ??
      (type?.multiInstance && type.id !== id && name !== type.name
        ? type.name
        : null),
    providerId: bot?.primaryProvider ?? id,
    role: bot?.role,
  };
}

export interface SyncStatus {
  configured: boolean;
  remote: string | null;
  includeDiffs: boolean;
  auto: boolean;
  last: string | null;
  error: string | null;
  visibility: "private" | "unverified" | null;
  gitInstalled: boolean;
  dir: string;
}
export interface SyncReport {
  imported: { rooms: number; sessions: number; messages: number; bots: number };
  pushed: boolean;
}

export interface Provider {
  id: AgentId;
  name: string;
  wakeKind: "cli" | "api" | "inbox" | "webhook" | "oauth" | null;
  connectedAt: string | null;
  lastSeen: string | null;
  calls: number;
  description: string | null;
  family: string | null;
  registered: boolean;
  canAsk: boolean;
  connectionMethod?: ConnectionMethod;
  profileDir?: string | null;
  oauthProvider?: string | null;
  authStatus?: string | null;
  multiProfile?: boolean;
  defaultConnection?: ConnectionMethod;
  supportedConnections?: ConnectionMethod[];
}
export interface ProfileAuthStatus {
  profileId: string;
  family: string;
  connectionMethod: ConnectionMethod;
  authenticated: boolean;
  hasApiKey?: boolean;
  baseUrl?: string | null;
  accountLabel: string | null;
  expiresAt: string | null;
  isolatedDir: string | null;
  hasClientConfig: boolean;
  oauthConfig: {
    authUrl: string | null;
    tokenUrl: string | null;
    clientId: string | null;
    scopes: string | null;
  };
}
export interface PkceStart {
  profileId: string;
  authorizeUrl: string;
  redirectUri: string;
  state: string;
}
export interface Session {
  id: string;
  title: string;
  status: string;
  startedAt: string;
}
export interface Room {
  id: string;
  title: string;
  kind: string;
  workspacePath: string;
  branch: string | null;
  allowEdits: boolean;
  updatedAt: string;
  participants: AgentId[];
  sessions: Session[];
  context: { notes?: string; terminal?: string; diff?: string };
}
export type BotRole = "coder" | "reviewer" | "researcher" | "architect" | "custom";
export type HarnessKind = "native" | "hermes" | "remote";
export interface BotModelSlot {
  providerId: string;
  model?: string | null;
  reasoningEffort?: string | null;
}
export interface BotConfig {
  id: string;
  name: string;
  avatar: string | null;
  color: string | null;
  role: BotRole;
  harness: HarnessKind;
  primaryProvider: string;
  primaryModel: string | null;
  primaryEffort: string | null;
  fallbacks: BotModelSlot[];
  auxiliaryProvider: string | null;
  auxiliaryModel: string | null;
  canEdit: boolean;
  allowedPaths: string[];
  deniedCommands: string[];
  dos: string[];
  donts: string[];
  memoryCharLimit: number;
  isDefault: boolean;
  enabled: boolean;
  createdAt: string;
  updatedAt: string;
}
export interface BotFiles {
  soulMd: string;
  rulesMd: string;
  memoryMd: string;
  memoryChars: number;
  memoryLimit: number;
  dir: string;
}
export interface FallbackMeta {
  fallbackFrom: string;
  fallbackReason: string;
  usedProvider: string;
  usedModel?: string | null;
  harness?: string | null;
}
export interface Overview {
  daemon: string;
  socket: string;
  home: string;
  providers: Provider[];
  bots?: BotConfig[];
  catalog: CatalogEntry[];
  rooms: Room[];
}
export interface Attachment {
  id: string;
  message: string | null;
  name: string;
  mime: string;
  size: number;
  path: string;
  caption: string | null;
}
export interface ThreadHit {
  room: string;
  roomName: string;
  session: string;
  thread: string;
  score: number;
  matched: string[];
  lastActivity: string | null;
  currentState: string | null;
  snippets: { message: string; from: string; at: string; text: string }[];
}
export interface EngineRole {
  role: string;
  kind: string;
  url: string;
  model: string;
  agent: string;
  enabled: boolean;
  cloud: boolean;
}
export interface EnginesStatus {
  writer: EngineRole;
  embed: EngineRole;
  decide: EngineRole;
  guard: EngineRole;
  apiKey: boolean;
  ramGb: number;
  recommendation: string;
}
export interface UiBlockState {
  formState: Record<string, unknown>;
  status: "idle" | "submitting" | "submitted" | "rejected" | "error" | string;
  actionTicketId: string | null;
  resultNote: string | null;
  updatedAt: string;
}
export interface Message {
  attachments?: Attachment[];
  id: string;
  sender: string;
  recipient: string | null;
  type: string;
  text: string;
  codeBlock: string | null;
  ticketId: string | null;
  model?: string | null;
  fallbackMeta?: FallbackMeta | null;
  createdAt: string;
  uiStates?: Record<string, UiBlockState>;
}
export interface ReasoningLevel {
  id: string;
  label: string;
  description?: string | null;
  modelId: string;
}
export interface AgentModelOption {
  id: string;
  label: string;
  defaultReasoningLevel?: string | null;
  reasoningLevels?: ReasoningLevel[];
}
export interface AgentModels {
  agent: string;
  supportsModel: boolean;
  models: AgentModelOption[];
  defaultModel: string | null;
  source: "live" | "cache" | "preset" | "none";
  note: string | null;
}
/** The process listening on the HTTP gateway port when this app couldn't bind it. */
export interface PortHolder {
  pid: number;
  path: string;
  agentmux: boolean;
  /** This app itself holds the port (while the background service owns the socket and the tunnel). */
  isSelf: boolean;
}
export interface Detect {
  agent: AgentId;
  installed: boolean;
  configured: boolean;
  detail: string;
  contextHook: boolean;
  options: Record<string, boolean>;
}
export interface VaultFile {
  filename: string;
  diskPath: string;
  sizeBytes: number;
  content: string;
}
export interface GrokWebhook {
  agent: string;
  configured: boolean;
  url: string | null;
  hasKey: boolean;
  instructions: string;
}
export type TunnelProvider = "cloudflared" | "ngrok";
export interface Gateway {
  /** Served by another AgentMux process (the login service) that owns the port; this app relays to it. */
  remote?: boolean;
  /** A permanent tunnel host that was configured and has since been cleared (null when fine). */
  lostPermanent?: string | null;
  provider: TunnelProvider;
  ngrokDomain: string | null;
  ngrokAuthtoken: boolean;
  cfMode: "quick" | "named" | "token";
  cfHostname: string | null;
  cfZone: string | null;
  cfLoggedIn: boolean;
  permanent: boolean;
  verified: boolean;
  autostart: boolean;
  installed: Record<TunnelProvider, boolean>;
  state: "stopped" | "starting" | "running" | "error" | "needs_reauth";
  /** When state is needs_reauth, what fixes it: sign in to Cloudflare again, paste a fresh
   * dashboard token, or a new ngrok authtoken. */
  reauth?: "cloudflare-login" | "cloudflare-token" | "ngrok-authtoken" | null;
  /** cloudflared warned it's outdated. */
  cloudflaredUpdate?: { current: string; latest: string; via: string } | null;
  url: string | null;
  mcpUrl: string | null;
  error: string | null;
  port: number;
  http: string | null;
  tools: string[];
}
export interface DiffLine {
  kind: "add" | "del" | "ctx" | "meta";
  oldLine: number | null;
  newLine: number | null;
  text: string;
}
export interface DiffHunk {
  index: number;
  header: string;
  oldStart: number;
  oldCount: number;
  newStart: number;
  newCount: number;
  additions: number;
  deletions: number;
  lines: DiffLine[];
}
export interface DiffFile {
  path: string;
  oldPath: string | null;
  status: "M" | "A" | "D" | "R";
  binary: boolean;
  additions: number;
  deletions: number;
  reviewStatus?: "pending" | "accepted" | "rejected" | "committed";
  hunks: DiffHunk[];
}
export interface RepoDiff {
  repo: string;
  repoName: string;
  worktree: string;
  mode?: "worktree" | "inplace";
  snapshotId?: string;
  branch: string;
  mainBranch?: string;
  remoteName?: string;
  remoteUrl?: string;
  aheadCount?: number;
  approvedFiles?: string[];
  baseOid: string | null;
  activeLease: string | null;
  latestCheck: { passed: boolean; output: string } | null;
  additions: number;
  deletions: number;
  files: DiffFile[];
}
export interface RunSnapshotSummary {
  id: string;
  ticketId: string;
  planId: string | null;
  agent: string;
  mode: string;
  status: "capturing" | "active" | "rewound" | "committed" | "empty";
  createdAt: string;
  finishedAt: string | null;
  fileCount: number;
}
export interface FileDiffPair {
  path: string;
  binary: boolean;
  beforeText: string;
  afterText: string;
}
export interface ThreadDiff {
  sessionId: string;
  repos: RepoDiff[];
  snapshots?: RunSnapshotSummary[];
  totalFiles: number;
  totalAdditions: number;
  totalDeletions: number;
}
export interface AgentMemoryItem {
  id: number;
  agent: string;
  scope: "global" | "room" | "thread";
  roomId: string | null;
  sessionId: string | null;
  kind: "rule" | "preference" | "fact" | "workflow" | "self_note";
  key: string;
  content: string;
  updatedAt: string;
}
export interface WorktreeItem {
  sessionId: string;
  roomId: string | null;
  thread: string | null;
  repo: string;
  repoName: string;
  path: string;
  branch: string;
  exists: boolean;
  pendingFiles: number;
  activeLease: string | null;
  createdAt: string;
}
export interface ThreadFactItem {
  id: number;
  sessionId: string;
  thread: string | null;
  roomId: string;
  roomName: string | null;
  kind: string;
  content: string;
  gitHead: string | null;
  createdAt: string;
}
export interface LearnedRuleItem {
  roomId: string | null;
  roomName: string | null;
  topic: string | null;
  sessionId: string | null;
  thread: string | null;
  confirmations: number;
}
export interface ToolCallItem {
  id: number;
  at: string;
  agent: string;
  tool: string;
  roomId: string | null;
  sessionId: string | null;
  ok: boolean;
  elapsedMs: number;
  summary: string | null;
}
export interface RunItem {
  id: number;
  ticketId: string;
  agent: string;
  mode: string;
  nativeId: string | null;
  reason: string | null;
  startedAt: string;
  endedAt: string | null;
  ok: boolean | null;
  usage: Record<string, unknown> | null;
  sessionId: string | null;
  roomId: string | null;
  model: string | null;
}
export interface SystemStatus {
  counts: {
    rooms: number;
    threads: number;
    messages: number;
    openTickets: number;
    activeJobs: number;
    awaitingApprovals: number;
    activeLeases: number;
    toolCalls: number;
  };
  activeWork: {
    ticket: string;
    from: string;
    to: string;
    status: string;
    roomId: string | null;
    sessionId: string;
    model: string | null;
    createdAt: string;
  }[];
  activeLeases: { path: string; ticketId: string; until: string }[];
  wakeTimeoutSecs: number;
  maxHops: number;
}
export interface LocalRouterStatus {
  available: boolean;
  llamaServerPath: string | null;
  embedModelPath: string | null;
  rerankModelPath: string | null;
  embedRunning: boolean;
  rerankRunning: boolean;
  idleSecs: number;
  cachedCards: number;
  model: {
    version: number;
    trainedAt: string;
    topK: number;
    tau: number;
    certified: boolean;
    effectiveTau: number;
  };
}

export interface MemoryStatus {
  counts: {
    summaries: number;
    productBriefs: number;
    embeddings: number;
    threadFacts: number;
    agentMemories: number;
    participantCursors: number;
    decisions: number;
    routeLog: number;
  };
  engines: EnginesStatus;
  learnedRules: LearnedRuleItem[];
  routerStats: Record<string, unknown>;
  contextBudgetBytes: number;
  deltaBudgetBytes: number;
}
export interface PlanTodo {
  id: string;
  content: string;
  status: "pending" | "in_progress" | "completed" | "cancelled" | string;
}

export interface PlanQuestionOption {
  id: string;
  label: string;
  description?: string | null;
  recommended?: boolean;
}

export interface PlanQuestion {
  id: string;
  prompt: string;
  context?: string | null;
  options: PlanQuestionOption[];
  allowCustom?: boolean;
  answer?: string | null;
  customText?: string | null;
  status: "pending" | "answered" | "skipped" | string;
}

export interface ThreadPlan {
  id: string;
  sessionId: string;
  roomId: string;
  slug: string;
  title: string;
  overview: string;
  bodyMd: string;
  filePath: string;
  agent: string | null;
  model: string | null;
  reasoningEffort: string | null;
  params: Record<string, unknown>;
  goals: string[];
  todos: PlanTodo[];
  questions: PlanQuestion[];
  status:
    | "needs_clarification"
    | "ready"
    | "draft"
    | "approved"
    | "executing"
    | "completed"
    | "failed"
    | string;
  createdBy: string;
  activeTicketId: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface MuxEvent {
  kind:
    | "message"
    | "ticket"
    | "provider_connected"
    | "room"
    | "context"
    | "tunnel"
    | "health"
    | "ui_state"
    | "plan"
    | "browser"
    | "routine"
    | "bot";
  data: any;
}

export const inTauri = () =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export const IS_WEB_MODE = () => !inTauri();

type AuthListener = () => void;
const authListeners = new Set<AuthListener>();
export const onWebAuthRequired = (cb: AuthListener) => {
  authListeners.add(cb);
  return () => {
    authListeners.delete(cb);
  };
};

let webBearerToken: string | null =
  typeof window !== "undefined"
    ? window.sessionStorage?.getItem("meshbot_owner_token") || null
    : null;

export function setWebBearerToken(token: string | null) {
  webBearerToken = token;
  if (typeof window !== "undefined") {
    if (token) window.sessionStorage?.setItem("meshbot_owner_token", token);
    else window.sessionStorage?.removeItem("meshbot_owner_token");
  }
}

const call = async <T>(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<T> => {
  const w = window as unknown as {
    __AGENTMUX_MOCK_INVOKE__?: typeof invoke;
    __TAURI__?: { core?: { invoke?: typeof invoke } };
  };
  if (w.__AGENTMUX_MOCK_INVOKE__) {
    return w.__AGENTMUX_MOCK_INVOKE__<T>(cmd, args);
  }
  if (inTauri()) {
    const globalInvoke = w.__TAURI__?.core?.invoke;
    return (globalInvoke ?? invoke)<T>(cmd, args);
  }
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
  };
  if (webBearerToken) {
    headers["Authorization"] = `Bearer ${webBearerToken}`;
  }
  const res = await fetch("/api/rpc", {
    method: "POST",
    credentials: "include",
    headers,
    body: JSON.stringify({ cmd, args: args ?? {} }),
  });
  if (res.status === 401) {
    authListeners.forEach((cb) => cb());
    throw new Error("Owner authentication required");
  }
  const body = (await res.json().catch(() => ({}))) as {
    ok?: boolean;
    result?: T;
    error?: string;
  };
  if (!res.ok || body.ok === false) {
    throw new Error(body.error || `RPC ${cmd} failed (${res.status})`);
  }
  return body.result as T;
};

/** Invoke a core RPC command through the unified dispatcher (`rpc_invoke` in Tauri, `/api/rpc` in Web). */
export const callRpc = <T>(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<T> => {
  if (inTauri()) {
    return call<T>("rpc_invoke", { cmd, args: args ?? {} });
  }
  return call<T>(cmd, args);
};

export interface UsageWindow {
  id: string;
  label: string;
  period: "5h" | "hourly" | "daily" | "weekly" | "monthly" | "custom" | string;
  usedPercent: number | null;
  usedAmount: number | null;
  limitAmount: number | null;
  unit: string | null;
  resetsAt: string | null;
  scope: string | null;
}

export interface LocalUsageStats {
  runsToday: number;
  runs7d: number;
  runs30d: number;
  inputTokens: number;
  cachedTokens: number;
  outputTokens: number;
  totalCostUsd: number;
}

export interface ProviderUsage {
  agent: string;
  providerName: string;
  planType: string | null;
  status: "ok" | "stale" | "unavailable" | "unsupported" | string;
  source: "api" | "cli" | "local_only" | string;
  fetchedAt: string;
  note: string | null;
  windows: UsageWindow[];
  local: LocalUsageStats;
}

export const api = {
  overview: () => call<Overview>("get_overview"),
  detect: () => call<Detect[]>("detect_providers"),
  agentModels: (agent: string) =>
    call<AgentModels>("list_agent_models", { agent }),
  connect: (id: string) => call<string>("connect_provider", { id }),
  disconnect: (id: string) => call<string>("disconnect_provider", { id }),
  setProviderOption: (id: string, name: string, on: boolean) =>
    call<string>("set_provider_option", { id, name, on }),
  messages: (sessionId: string) =>
    call<Message[]>("get_messages", { sessionId }),
  send: (
    room: string,
    session: string | null,
    to: string,
    text: string,
    then?: string,
    attachments?: unknown[],
    model?: string | null,
    planMode?: boolean,
  ) =>
    call<string>("send_message", {
      room,
      session,
      to,
      text,
      then: then ?? null,
      attachments: attachments ?? null,
      model: model ?? null,
      planMode: planMode ?? false,
    }),
  listThreadPlans: (session: string) =>
    call<ThreadPlan[]>("list_thread_plans", { session }),
  getThreadPlan: (planId: string) =>
    call<ThreadPlan | null>("get_thread_plan", { planId }),
  saveThreadPlan: (args: {
    session: string;
    title: string;
    overview?: string;
    bodyMd: string;
    agent?: string | null;
    model?: string | null;
    reasoningEffort?: string | null;
    params?: Record<string, unknown>;
    goals?: string[];
    todos?: PlanTodo[];
    questions?: PlanQuestion[];
  }) =>
    call<ThreadPlan>("save_thread_plan", {
      session: args.session,
      title: args.title,
      overview: args.overview ?? "",
      bodyMd: args.bodyMd,
      agent: args.agent ?? null,
      model: args.model ?? null,
      reasoningEffort: args.reasoningEffort ?? null,
      params: args.params ?? {},
      goals: args.goals ?? [],
      todos: args.todos ?? [],
      questions: args.questions ?? [],
    }),
  answerPlanQuestions: (
    planId: string,
    answers: {
      id: string;
      answer?: string;
      customText?: string;
      skipped?: boolean;
    }[],
    refine = true,
  ) =>
    call<{
      plan: ThreadPlan;
      pendingQuestions: number;
      refinementTicket: string | null;
    }>("answer_plan_questions", {
      planId,
      answers,
      refine,
    }),
  updateThreadPlan: (planId: string, patch: Record<string, unknown>) =>
    call<ThreadPlan>("update_thread_plan", { planId, patch }),
  deleteThreadPlan: (planId: string) =>
    call<boolean>("delete_thread_plan", { planId }),
  executeThreadPlan: (args: {
    planId: string;
    agent?: string | null;
    model?: string | null;
    reasoningEffort?: string | null;
    params?: Record<string, unknown>;
    useWorktree?: boolean;
    mode?: "worktree" | "inplace" | "review";
    waitS?: number;
  }) =>
    call<{
      status: string;
      ticket: string;
      planId: string;
      to: string;
      approvalState?: string;
      answer?: string;
    }>("execute_thread_plan", {
      planId: args.planId,
      agent: args.agent ?? null,
      model: args.model ?? null,
      reasoningEffort: args.reasoningEffort ?? null,
      params: args.params ?? {},
      useWorktree: args.useWorktree ?? false,
      mode: args.mode ?? (args.useWorktree ? "worktree" : "review"),
      waitS: args.waitS ?? 0,
    }),
  askAll: (
    room: string,
    session: string,
    text: string,
    attachments?: unknown[],
  ) =>
    call<{ to: string; ticket?: string; error?: string }[]>("ask_all", {
      room,
      session,
      text,
      attachments: attachments ?? null,
    }),
  memorySearch: (query: string) =>
    call<ThreadHit[]>("memory_search", { query }),
  threadSummary: (session: string, refresh: boolean) =>
    call<{ summary: string; engine?: string }>("thread_summary", {
      session,
      refresh,
    }),
  roomBrief: (room: string, refresh: boolean) =>
    call<string>("room_brief", { room, refresh }),
  enginesStatus: () => call<EnginesStatus>("engines_status"),
  enginesConfigure: (role: string, cfg: Record<string, string>) =>
    call<EngineRole>("engines_configure", { role, cfg }),
  enginesTest: (role: string) => call<string>("engines_test", { role }),
  routerStats: () => call<Record<string, unknown>>("router_stats"),
  localRouterStatus: () => call<LocalRouterStatus>("get_local_router_status"),
  exportRouterLabels: () =>
    call<Record<string, unknown>[]>("export_router_labels"),
  openTickets: () =>
    call<{ id: string; from: string; to: string; status: string }[]>(
      "open_tickets",
    ),
  ticketStatus: (id: string) =>
    call<{ status: string; answer: string | null } | null>("ticket_status", {
      id,
    }),
  getSetting: (key: string) => call<string | null>("get_app_setting", { key }),
  setSetting: (key: string, value: string) =>
    call<void>("set_app_setting", { key, value }),
  allSettings: () => call<Record<string, string | null>>("get_all_settings"),
  systemStatus: () => call<SystemStatus>("get_system_status"),
  recentActivity: (agent?: string, session?: string, limit = 40) =>
    call<{
      toolCalls: ToolCallItem[];
      runs: RunItem[];
      decisions: Record<string, unknown>[];
    }>("get_recent_activity", {
      agent: agent ?? null,
      session: session ?? null,
      limit,
    }),
  memoryStatus: () => call<MemoryStatus>("get_memory_status"),
  agentMemories: (agent?: string, scope?: string, room?: string) =>
    call<AgentMemoryItem[]>("list_agent_memories", {
      agent: agent ?? null,
      scope: scope ?? null,
      room: room ?? null,
    }),
  saveAgentMemory: (
    agent: string,
    scope: string,
    kind: string,
    key: string,
    content: string,
    room?: string,
    session?: string,
  ) =>
    call<AgentMemoryItem>("save_agent_memory", {
      agent,
      scope,
      room: room ?? null,
      session: session ?? null,
      kind,
      key,
      content,
    }),
  deleteAgentMemory: (idOrKey: string, agent?: string) =>
    call<number>("delete_agent_memory", {
      idOrKey,
      agent: agent ?? null,
    }),
  worktrees: () => call<WorktreeItem[]>("list_worktrees"),
  pruneWorktree: (path: string, force = false) =>
    call<void>("prune_worktree", { path, force }),
  learnedRules: () => call<LearnedRuleItem[]>("list_learned_rules"),
  threadFacts: (limit = 30) =>
    call<ThreadFactItem[]>("list_thread_facts", { limit }),
  clearLearnedRule: (roomId: string, topic: string) =>
    call<number>("clear_learned_rule", { roomId, topic }),
  ping: (id: string) => call<string>("ping_provider", { id }),
  createRoom: (path: string, members: string[] = []) =>
    call<string>("create_room", { path, members }),
  addBot: (name: string) => call<string>("add_bot", { name }),
  removeBot: (id: string) => call<void>("remove_bot", { id }),
  addProfile: (
    family: string,
    name: string,
    connectionMethod?: ConnectionMethod,
  ) =>
    call<string>("add_profile", {
      family,
      name,
      connectionMethod: connectionMethod ?? null,
    }),
  removeProfile: (id: string) => call<void>("remove_profile", { id }),
  setFamilyConnection: (family: string, method: ConnectionMethod) =>
    call<void>("set_family_connection", { family, method }),
  setFamilyMultiProfile: (family: string, on: boolean) =>
    call<void>("set_family_multi_profile", { family, on }),
  profileAuth: (profileId: string) =>
    call<ProfileAuthStatus>("get_profile_auth", { profileId }),
  configureOAuthClient: (
    family: string,
    clientId: string,
    authUrl?: string,
    tokenUrl?: string,
    scopes?: string,
  ) =>
    call<Record<string, unknown>>("configure_oauth_client", {
      family,
      authUrl: authUrl ?? null,
      tokenUrl: tokenUrl ?? null,
      clientId,
      scopes: scopes ?? null,
    }),
  startProfileOAuth: (profileId: string, openBrowser = true) =>
    call<PkceStart>("start_profile_oauth", { profileId, openBrowser }),
  saveProfileToken: (
    profileId: string,
    accessToken: string,
    accountLabel?: string,
  ) =>
    call<ProfileAuthStatus>("save_profile_token", {
      profileId,
      accessToken,
      refreshToken: null,
      expiresAt: null,
      accountLabel: accountLabel ?? null,
    }),
  saveProfileApiKey: (
    profileId: string,
    apiKey: string,
    baseUrl?: string | null,
  ) =>
    call<ProfileAuthStatus>("save_profile_api_key", {
      profileId,
      apiKey,
      baseUrl: baseUrl ?? null,
    }),
  clearProfileAuth: (profileId: string) =>
    call<ProfileAuthStatus>("clear_profile_auth", { profileId }),
  openIsolatedLogin: (profileId: string) =>
    call<string>("open_isolated_login", { profileId }),
  setBotCanAsk: (id: string, on: boolean) =>
    call<void>("set_bot_can_ask", { id, on }),
  renameAgent: (id: string, name: string, description?: string) =>
    call<void>("rename_agent", { id, name, description: description ?? null }),
  newSession: (room: string, title: string) =>
    call<string>("new_session", { room, title }),
  renameRoom: (room: string, title: string) =>
    call<void>("rename_room", { room, title }),
  mergeRooms: (from: string, into: string) =>
    call<void>("merge_rooms", { from, into }),
  deleteRoom: (room: string) => call<void>("delete_room", { room }),
  openLogin: (agent: string) => call<string>("open_login", { agent }),
  renameSession: (session: string, title: string) =>
    call<void>("rename_session", { session, title }),
  setContext: (
    room: string,
    kind: "notes" | "terminal" | "diff",
    content: string,
  ) => call<void>("set_context", { room, kind, content }),
  refreshGit: (room: string) => call<void>("refresh_git", { room }),
  setAllowEdits: (room: string, allow: boolean) =>
    call<void>("set_allow_edits", { room, allow }),
  search: (query: string) =>
    call<{ roomId: string; sender: string; text: string; createdAt: string }[]>(
      "search",
      { query },
    ),
  vaultFiles: () => call<VaultFile[]>("vault_files"),
  saveVaultFile: (filename: string, content: string) =>
    call<void>("save_vault_file", { filename, content }),
  mcp: (request: unknown, cwd?: string) =>
    call<any>("mcp_rpc", { request, cwd: cwd ?? null }),
  grokStatus: (agent: string) =>
    call<GrokWebhook>("grok_webhook_status", { agent }),
  grokSave: (agent: string, url: string, key: string) =>
    call<GrokWebhook>("grok_webhook_save", { agent, url, key }),
  grokClear: (agent: string) =>
    call<GrokWebhook>("grok_webhook_clear", { agent }),
  grokTest: (agent: string) => call<string>("grok_webhook_test", { agent }),
  syncStatus: () => call<SyncStatus>("sync_status"),
  syncConnect: (remote: string, includeDiffs: boolean, auto: boolean) =>
    call<{ status: SyncStatus; report: SyncReport }>("sync_connect", {
      remote,
      includeDiffs,
      auto,
    }),
  syncNow: () => call<{ status: SyncStatus; report: SyncReport }>("sync_now"),
  syncSetOptions: (includeDiffs: boolean, auto: boolean) =>
    call<SyncStatus>("sync_set_options", { includeDiffs, auto }),
  syncDisconnect: () => call<SyncStatus>("sync_disconnect"),
  setDaemon: (on: boolean) => call<string>("set_daemon", { on }),
  appVersion: () =>
    call<{ version: string; autoCheck: boolean }>("app_version"),
  setAutoUpdate: (on: boolean) => call<void>("set_auto_update", { on }),
  checkUpdate: () =>
    call<{ available: boolean; version?: string; notes?: string | null }>(
      "check_update",
    ),
  installUpdate: () => call<void>("install_update"),
  gatewayStatus: () => call<Gateway>("gateway_status"),
  gatewayStart: () => call<Gateway>("gateway_start"),
  gatewayStop: () => call<Gateway>("gateway_stop"),
  gatewaySetProvider: (provider: TunnelProvider, ngrokDomain?: string) =>
    call<Gateway>("gateway_set_provider", {
      provider,
      ngrokDomain: ngrokDomain ?? null,
    }),
  cfLogin: () => call<Gateway>("tunnel_cf_login"),
  /** Credentials refused: sign in / refresh them (or store a new ngrok authtoken), same URL. */
  tunnelReauth: (authtoken?: string) =>
    call<Gateway>("tunnel_reauth", { authtoken: authtoken ?? null }),
  /** cloudflared is outdated: upgrade it (brew or `cloudflared update`). */
  upgradeCloudflared: () => call<Gateway>("tunnel_upgrade_cloudflared"),
  cfCreate: (hostname: string) =>
    call<Gateway>("tunnel_cf_create", { hostname }),
  cfToken: (token: string, hostname: string) =>
    call<Gateway>("tunnel_cf_token", { token, hostname }),
  cfSwitchDomain: () => call<Gateway>("tunnel_cf_switch_domain"),
  tunnelVerify: () => call<string>("tunnel_verify"),
  tunnelRestore: () => call<string>("tunnel_restore"),
  tunnelKeepTemporary: () => call<Gateway>("tunnel_keep_temporary"),
  portHolder: () => call<PortHolder | null>("gateway_port_holder"),
  takeOverPort: () => call<string>("gateway_take_over_port"),
  cfReset: () => call<Gateway>("tunnel_cf_reset"),
  cfStartOver: () => call<Gateway>("tunnel_cf_start_over"),
  ngrokSetup: (authtoken: string | null, domain: string | null) =>
    call<Gateway>("tunnel_ngrok_setup", { authtoken, domain }),
  setAutostart: (on: boolean) => call<Gateway>("tunnel_set_autostart", { on }),
  gatewayReveal: (agent: string) =>
    call<{ token: string; mcpUrl: string | null }>("gateway_reveal", { agent }),
  gatewayRotate: (agent: string) =>
    call<{ token: string; mcpUrl: string | null }>("gateway_rotate_token", {
      agent,
    }),
  threadDiff: (session: string) =>
    call<ThreadDiff>("get_thread_diff", { session }),
  threadFileContents: (session: string, repo: string, path: string) =>
    call<FileDiffPair>("get_thread_file_contents", { session, repo, path }),
  approveThread: (
    thread: string,
    action: "approve" | "revise" | "reject",
    instruction?: string,
    useWorktree?: boolean,
  ) =>
    call<Record<string, unknown>>("approve_thread", {
      thread,
      action,
      instruction: instruction ?? null,
      useWorktree: useWorktree ?? true,
    }),
  reviewFile: (
    session: string,
    repo: string,
    path: string,
    action: "accept" | "reject",
  ) => call<ThreadDiff>("review_worktree_file", { session, repo, path, action }),
  reviewHunk: (
    session: string,
    repo: string,
    path: string,
    hunkIndex: number,
    action: "accept" | "reject",
  ) =>
    call<ThreadDiff>("review_worktree_hunk", {
      session,
      repo,
      path,
      hunkIndex,
      action,
    }),
  reviewAll: (session: string, repo: string, action: "accept" | "reject") =>
    call<ThreadDiff>("review_worktree_all", { session, repo, action }),
  commitRepo: (
    session: string,
    repo: string,
    message: string,
    files?: string[],
  ) =>
    call<ThreadDiff>("commit_thread_repo", {
      session,
      repo,
      message,
      files: files ?? null,
    }),
  pushRepo: (session: string, repo: string) =>
    call<ThreadDiff>("push_thread_repo", { session, repo }),
  rewindSnapshot: (session: string, snapshotId: string) =>
    call<ThreadDiff>("rewind_thread_snapshot", { session, snapshotId }),
  handoffBrief: (session: string, targetAgent?: string) =>
    call<string>("get_handoff_brief", {
      session,
      targetAgent: targetAgent ?? null,
    }),
  providerUsage: (agent?: string, refresh?: boolean) =>
    call<ProviderUsage[]>("get_provider_usage", {
      agent: agent ?? null,
      refresh: refresh ?? false,
    }),
  providerHealth: (agent?: string, refresh?: boolean) =>
    call<ProviderHealth[]>("check_provider_health", {
      agent: agent ?? null,
      refresh: refresh ?? false,
    }),
  cancelTicket: (ticketId: string) =>
    call<boolean>("cancel_ticket", { ticketId }),
  saveUiState: (
    messageId: string,
    blockIndex: number,
    formState: Record<string, unknown>,
    status: string,
    actionTicketId?: string | null,
    resultNote?: string | null,
  ) =>
    call<UiBlockState>("save_ui_state", {
      messageId,
      blockIndex,
      formState,
      status,
      actionTicketId: actionTicketId ?? null,
      resultNote: resultNote ?? null,
    }),
  listBots: () => call<BotConfig[]>("list_bots"),
  getBot: (id: string) => call<BotConfig | null>("get_bot", { id }),
  createBot: (payload: Record<string, unknown>) =>
    call<BotConfig>("create_bot", { payload }),
  updateBot: (id: string, patch: Record<string, unknown>) =>
    call<BotConfig>("update_bot", { id, patch }),
  deleteBot: (id: string) => call<boolean>("delete_bot", { id }),
  duplicateBot: (id: string, name?: string) =>
    call<BotConfig>("duplicate_bot", { id, name: name ?? null }),
  getBotFiles: (id: string) => call<BotFiles>("get_bot_files", { id }),
  saveBotFiles: (
    id: string,
    files: { soulMd?: string; rulesMd?: string; memoryMd?: string },
  ) =>
    call<BotFiles>("save_bot_files", {
      id,
      soulMd: files.soulMd ?? null,
      rulesMd: files.rulesMd ?? null,
      memoryMd: files.memoryMd ?? null,
    }),
  compressBotMemory: (id: string) =>
    call<{
      botId: string;
      compressed: boolean;
      usedModel: string | null;
      memoryMd: string;
      chars: number;
      limit: number;
    }>("compress_bot_memory", { id }),
  webAuthStatus: async (): Promise<{
    authenticated: boolean;
    webEnabled: boolean;
    hasWebBundle: boolean;
  }> => {
    const res = await fetch("/api/auth/me", { credentials: "include" });
    if (!res.ok) return { authenticated: false, webEnabled: false, hasWebBundle: false };
    return res.json();
  },
  webLogin: async (token: string): Promise<void> => {
    const res = await fetch("/api/auth/login", {
      method: "POST",
      credentials: "include",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token: token.trim() }),
    });
    if (!res.ok) {
      const b = (await res.json().catch(() => ({}))) as { error?: string };
      throw new Error(b.error || "Invalid access token");
    }
    setWebBearerToken(token.trim());
  },
  webLogout: async (): Promise<void> => {
    await fetch("/api/auth/logout", {
      method: "POST",
      credentials: "include",
    });
    setWebBearerToken(null);
  },
  ownerTokenStatus: () =>
    callRpc<{
      configured: boolean;
      hint: string;
      webEnabled: boolean;
      hasWebBundle: boolean;
    }>("owner_token_status"),
  rotateOwnerToken: () =>
    callRpc<{ token: string }>("rotate_owner_token"),
  listRoutines: (botId?: string) =>
    callRpc<Routine[]>("list_routines", { botId: botId ?? null }),
  createRoutine: (payload: Record<string, unknown>) =>
    callRpc<Routine>("create_routine", { payload }),
  updateRoutine: (id: string, patch: Record<string, unknown>) =>
    callRpc<Routine>("update_routine", { id, patch }),
  deleteRoutine: (id: string) =>
    callRpc<boolean>("delete_routine", { id }),
  triggerRoutine: (id: string, payloadSummary?: string) =>
    callRpc<{
      status: string;
      runId?: string;
      ticketId?: string;
      occurrenceId?: string;
    }>("trigger_routine", {
      id,
      payloadSummary: payloadSummary ?? null,
    }),
  listRoutineRuns: (routineId?: string, limit = 25) =>
    callRpc<RoutineRun[]>("list_routine_runs", {
      routineId: routineId ?? null,
      limit,
    }),
  sysMonitor: () => callRpc<SysMonitorSnapshot>("get_sys_monitor"),
  listBrowserProfiles: () =>
    callRpc<BrowserProfile[]>("list_browser_profiles"),
  createBrowserProfile: (payload: Record<string, unknown>) =>
    callRpc<BrowserProfile>("create_browser_profile", { payload }),
  updateBrowserProfile: (id: string, patch: Record<string, unknown>) =>
    callRpc<BrowserProfile>("update_browser_profile", { id, patch }),
  deleteBrowserProfile: (id: string) =>
    callRpc<boolean>("delete_browser_profile", { id }),
  browserStatus: () => callRpc<BrowserStatus>("browser_status"),
  browserFrame: (refresh = false) =>
    callRpc<BrowserFrame>("browser_frame", { refresh }),
  browserTakeOver: (viewerId = "owner") =>
    callRpc<BrowserStatus>("browser_takeover", { viewerId }),
  browserHandBack: (viewerId = "owner", forceEpoch?: number | null) =>
    callRpc<BrowserStatus>("browser_handback", {
      viewerId,
      forceEpoch: forceEpoch ?? null,
    }),
  browserNavigate: (profileId: string, url: string) =>
    callRpc<{ url: string; title?: string; captured: boolean }>(
      "browser_navigate",
      { profileId, url },
    ),
  browserInput: (args: {
    kind: "click" | "type" | "key" | "scroll";
    x?: number;
    y?: number;
    text?: string;
    key?: string;
  }) => callRpc<BrowserFrame>("browser_input", args),
  browserClose: () => callRpc<BrowserStatus>("browser_close"),
};

export const onMuxEvent = async (
  cb: (e: MuxEvent) => void,
): Promise<() => void> => {
  if (inTauri()) {
    return listen<MuxEvent>("mux://event", (ev) => cb(ev.payload));
  }
  const es = new EventSource("/api/events", { withCredentials: true });
  const handler = (ev: MessageEvent) => {
    try {
      const parsed = JSON.parse(ev.data) as MuxEvent;
      cb(parsed);
    } catch {
      // Ignore malformed keepalive frames
    }
  };
  es.addEventListener("mux", handler as EventListener);
  return () => {
    es.removeEventListener("mux", handler as EventListener);
    es.close();
  };
};

export function ago(iso: string | null | undefined): string {
  if (!iso) return "never";
  const s = Math.max(0, (Date.now() - new Date(iso).getTime()) / 1000);
  if (s < 10) return "just now";
  if (s < 60) return `${Math.floor(s)}s ago`;
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86400)}d ago`;
}

export function clock(iso: string): string {
  return new Date(iso).toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
  });
}

export interface Routine {
  id: string;
  name: string;
  botId: string;
  roomId: string;
  sessionTopic: string;
  triggerKind: "cron" | "webhook" | "event" | string;
  cronExpr: string;
  webhookSecret?: string | null;
  eventFilter: Record<string, unknown>;
  promptTemplate: string;
  enabled: boolean;
  maxChainHops: number;
  lastRunAt?: string | null;
  nextRunAt?: string | null;
  lastStatus?: string | null;
  lastTicketId?: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface RoutineRun {
  id: string;
  routineId: string;
  occurrenceId: string;
  triggerSource: string;
  sessionId?: string | null;
  ticketId?: string | null;
  chainHop: number;
  status: string;
  payloadSummary?: string | null;
  error?: string | null;
  startedAt: string;
  finishedAt?: string | null;
}

export interface SysMonitorSnapshot {
  os: string;
  cpuCores: number;
  cpuUsagePct: number;
  loadAvg: [number, number, number];
  ramTotalMb: number;
  ramUsedMb: number;
  ramFreeMb: number;
  swapTotalMb: number;
  swapUsedMb: number;
  daemonRssMb: number;
  browserRssMb: number;
  workerRssMb: number;
  diskTotalGb: number;
  diskUsedGb: number;
  diskFreeGb: number;
  vaultSizeMb: number;
  netRxBytes: number;
  netTxBytes: number;
  netRxKbps: number;
  netTxKbps: number;
  activeApiWorkers: number;
  maxApiWorkers: number;
  activeHeavyWorkers: number;
  maxHeavyWorkers: number;
  browserState: string;
}

export interface BrowserProfile {
  id: string;
  name: string;
  slug: string;
  mode: "cdp" | "stealth" | string;
  allowedBots: string[];
  createdAt: string;
  updatedAt: string;
}

export interface BrowserStatus {
  running: boolean;
  profileId?: string | null;
  profileName?: string | null;
  mode: string;
  controller: "none" | "bot" | "human";
  controllerId?: string | null;
  epoch: number;
  currentUrl: string;
  title: string;
  hasFrame: boolean;
  frameUpdatedAt?: string | null;
  chromeAvailable: boolean;
  ffmpegAvailable: boolean;
  xvfbAvailable: boolean;
}

export interface BrowserFrame {
  frameB64: string | null;
  updatedAt?: string | null;
  currentUrl: string;
  title: string;
  epoch: number;
  controller: "none" | "bot" | "human";
}

export interface RemainingQuota {
  /** Tightest remaining quota across all bounded windows (0..100). */
  remainingPct: number;
  /** Smooth continuous color from green (100%) -> amber (50%) -> red (0%). */
  color: string;
  /** Human-readable tooltip breakdown of all windows. */
  summary: string;
}

/**
 * Unified remaining-quota ring calculator across single or multiple provider windows.
 * Uses the tightest (minimum) remaining % across all bounded windows so multi-bar
 * providers (e.g. 5h session + 7d weekly) accurately reflect remaining headroom.
 */
export function remainingQuotaFor(
  u?: ProviderUsage | null,
): RemainingQuota | null {
  if (!u || !u.windows || u.windows.length === 0) return null;
  const parsed: { label: string; rem: number }[] = [];
  for (const w of u.windows) {
    let usedPct: number | null = null;
    if (w.usedPercent != null && Number.isFinite(w.usedPercent)) {
      usedPct = Math.max(0, Math.min(100, w.usedPercent));
    } else if (
      w.usedAmount != null &&
      w.limitAmount != null &&
      w.limitAmount > 0
    ) {
      usedPct = Math.max(
        0,
        Math.min(100, (w.usedAmount / w.limitAmount) * 100),
      );
    }
    if (usedPct != null) {
      parsed.push({ label: w.label, rem: Math.round(100 - usedPct) });
    }
  }
  if (parsed.length === 0) return null;

  const remainingPct = Math.min(...parsed.map((x) => x.rem));
  // Continuous HSL gradient: 100% -> hue 142 (emerald green), 50% -> hue 48 (amber), 0% -> hue 0 (red)
  const hue =
    remainingPct >= 50
      ? Math.round(48 + ((remainingPct - 50) / 50) * (142 - 48))
      : Math.round((remainingPct / 50) * 48);
  const color = `hsl(${hue}, 84%, 52%)`;
  const summary = parsed.map((x) => `${x.label}: ${x.rem}% left`).join(" · ");
  return { remainingPct, color, summary };
}

/** Native folder picker; null if cancelled. */
export async function pickFolder(): Promise<string | null> {
  const r = await openDialog({
    directory: true,
    multiple: false,
    title: "Choose a workspace folder",
  });
  return typeof r === "string" ? r : null;
}
