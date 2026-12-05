import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  Brain,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Cpu,
  FileDiff,
  FileText,
  Pencil,
  FolderGit2,
  GitBranch,
  MessageSquare,
  Plus,
  RefreshCw,
  Search,
  Send,
  Settings,
  Terminal,
  Trash2,
} from "lucide-react";
import {
  agentMeta,
  ago,
  api,
  clock,
  inTauri,
  isGrok,
  providerState,
  type AgentModels,
  type Detect,
  onMuxEvent,
  setKnownProviders,
  type Message,
  type MuxEvent,
  type Overview,
  type ProviderHealth,
  type Room,
  type ThreadDiff,
  type ThreadHit,
  type ThreadPlan,
} from "./lib/api";
import { Avatar, Badge, Dot, btn, btnPrimary } from "./components/ui";
import ConnectModal from "./components/ConnectModal";
import CleanupRoomsModal from "./components/CleanupRoomsModal";
import InboxHelp from "./components/InboxHelp";
import NewRoomModal from "./components/NewRoomModal";
import Starter from "./components/Starter";
import Markdown from "./components/Markdown";
import EditableTitle from "./components/EditableTitle";
import {
  AttachButton,
  AttachmentList,
  PendingChips,
  type PendingFile,
} from "./components/Attachments";
import { UpdateRow } from "./components/UpdateControls";
import PublicAccessCard from "./components/PublicAccessCard";
import ProviderUsageCard from "./components/ProviderUsageCard";
import type { SubmitUiActionFn } from "./components/OpenUIBlock";
import SettingsModal from "./components/SettingsModal";
import ChangesView from "./components/ChangesView";
import PlansView from "./components/PlansView";
import PlanQuestionsCard from "./components/PlanQuestionsCard";
import { AgentPicker, ModelPicker } from "./components/ComposerPickers";
import { DialogHost, ask, promptText } from "./components/Dialogs";

type RightTab = "details" | "memory" | "context" | "status";
type CenterTab = "chat" | "changes" | "plans";
type Reply = { status: string; text: string };

function MessageRow({
  m,
  sessionId,
  linkedPlan,
  onPlanUpdated,
  onOpenPlans,
  onSubmitUiAction,
  onUiStateChanged,
}: {
  m: Message;
  sessionId?: string | null;
  linkedPlan?: ThreadPlan;
  onPlanUpdated?: () => void;
  onOpenPlans?: () => void;
  onSubmitUiAction?: SubmitUiActionFn;
  onUiStateChanged?: () => void;
}) {
  const system = m.sender === "agentmux";
  // AgentMux's own lines are either a failed answer or a notice (rename, merge, guard).
  const failed =
    system && /could not answer|has not answered|wake failed/.test(m.text);
  const name =
    m.sender === "user" ? "You" : system ? m.sender : agentMeta(m.sender).name;
  return (
    <div className="flex gap-3 px-6 py-3">
      <Avatar id={m.sender} />
      <div className="min-w-0 flex-1">
        <div className="flex items-baseline gap-2 text-xs">
          <span className="font-display font-semibold">{name}</span>
          {m.recipient && m.recipient !== "all" && (
            <span className="text-zinc-500">→ @{m.recipient}</span>
          )}
          <span className="text-zinc-600">{clock(m.createdAt)}</span>
          {m.type === "a2a_request" && <Badge>ask</Badge>}
          {m.type === "a2a_reply" && <Badge tone="green">reply</Badge>}
          {m.model && (
            <Badge>
              <span className="inline-flex items-center gap-1 font-mono normal-case">
                <Cpu size={9} /> {m.model.replace("@", " · ")}
              </span>
            </Badge>
          )}
          {system &&
            (failed ? (
              <Badge tone="red">error</Badge>
            ) : (
              <Badge tone="amber">notice</Badge>
            ))}
        </div>
        {system ? (
          <div
            className={`mt-1 select-text whitespace-pre-wrap break-words text-[13px] leading-relaxed ${failed ? "text-red-300" : "text-amber-200/90"}`}
          >
            {m.text}
          </div>
        ) : (
          <Markdown
            text={m.text}
            className="mt-1 text-[13px] leading-relaxed text-zinc-200"
            message={m}
            sessionId={sessionId}
            onSubmitUiAction={onSubmitUiAction}
            onUiStateChanged={onUiStateChanged}
          />
        )}
        {m.attachments && m.attachments.length > 0 && (
          <AttachmentList items={m.attachments} />
        )}
        {linkedPlan &&
          linkedPlan.questions?.some((q) => q.status === "pending") && (
            <div className="mt-2.5">
              <PlanQuestionsCard
                plan={linkedPlan}
                compact
                onUpdated={onPlanUpdated}
                onOpenPlan={onOpenPlans}
              />
            </div>
          )}
        {m.codeBlock && (
          <pre className="mt-2 select-text overflow-x-auto rounded-md border border-white/10 bg-black/40 p-3 font-mono text-[11px] text-zinc-300">
            {m.codeBlock}
          </pre>
        )}
      </div>
    </div>
  );
}

function ContextBlock({
  label,
  icon,
  body,
}: {
  label: string;
  icon: React.ReactNode;
  body?: string;
}) {
  return (
    <div className="mb-4">
      <div className="mb-1.5 flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
        {icon}
        {label}
      </div>
      {body ? (
        <pre className="max-h-56 select-text overflow-auto whitespace-pre-wrap rounded-md border border-white/10 bg-black/40 p-2.5 font-mono text-[10.5px] leading-relaxed text-zinc-300">
          {body}
        </pre>
      ) : (
        <div className="rounded-md border border-dashed border-white/10 p-2.5 text-[11px] text-zinc-600">
          Nothing captured yet
        </div>
      )}
    </div>
  );
}

export default function App() {
  const [ov, setOv] = useState<Overview | null>(null);
  // Whether AgentMux is registered in each agent's config. Shells out, so: on load, every minute, and after Connect changes.
  const [detect, setDetect] = useState<Record<string, Detect>>({});
  const [health, setHealth] = useState<Record<string, ProviderHealth>>({});
  const [pinging, setPinging] = useState(false);
  const [providersOpen, setProvidersOpen] = useState(false);
  const loadDetect = useCallback(() => {
    api
      .detect()
      .then((d) => setDetect(Object.fromEntries(d.map((x) => [x.agent, x]))))
      .catch(() => {});
  }, []);
  const loadHealth = useCallback((refresh = false) => {
    if (refresh) setPinging(true);
    api
      .providerHealth(undefined, refresh)
      .then((hs) =>
        setHealth(Object.fromEntries(hs.map((x) => [x.agent, x]))),
      )
      .catch(() => {})
      .finally(() => {
        if (refresh) setPinging(false);
      });
  }, []);
  useEffect(() => {
    loadDetect();
    loadHealth(false);
    const t = setInterval(() => {
      loadDetect();
      loadHealth(false);
    }, 60_000);
    return () => clearInterval(t);
  }, [loadDetect, loadHealth]);
  const [roomId, setRoomId] = useState<string | null>(null);
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [messages, setMessages] = useState<Message[]>([]);
  const [running, setRunning] = useState<
    Record<string, { from: string; to: string }>
  >({});
  const [replies, setReplies] = useState<Record<string, Reply>>({});
  const [log, setLog] = useState<MuxEvent[]>([]);
  const [rightTab, setRightTab] = useState<RightTab>("status");
  const [centerTab, setCenterTab] = useState<CenterTab>("chat");
  const [threadDiff, setThreadDiff] = useState<ThreadDiff | null>(null);
  const [diffLoading, setDiffLoading] = useState(false);
  const [plans, setPlans] = useState<ThreadPlan[]>([]);
  const [plansLoading, setPlansLoading] = useState(false);
  const [planMode, setPlanMode] = useState(false);
  const [copiedHandoff, setCopiedHandoff] = useState(false);
  const [modelsCache, setModelsCache] = useState<Record<string, AgentModels>>({});
  const [selectedModels, setSelectedModels] = useState<Record<string, string>>({});
  const [modelsLoading, setModelsLoading] = useState(false);
  const [showConnect, setShowConnect] = useState(false);
  const [showSettings, setShowSettings] = useState<
    false | "daemon" | "access" | "sync"
  >(false);
  const [error, setError] = useState<string | null>(null);

  const [to, setTo] = useState<string>("chatgpt");
  const [then, setThen] = useState<string>("none");
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);

  const [showNewRoom, setShowNewRoom] = useState(false);
  const [showCleanup, setShowCleanup] = useState(false);
  const [connectInit, setConnectInit] = useState<{
    agent?: string;
    scope?: "connect" | "edit" | "add";
  }>({});
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<ThreadHit[] | null>(null);
  const [files, setFiles] = useState<PendingFile[]>([]);
  const [memo, setMemo] = useState<{
    summary?: string;
    engine?: string;
    brief?: string;
    busy?: string;
  }>({});
  const [notes, setNotes] = useState("");

  const roomRef = useRef<string | null>(null);
  const sessionRef = useRef<string | null>(null);
  const endRef = useRef<HTMLDivElement>(null);
  roomRef.current = roomId;
  sessionRef.current = sessionId;

  const room: Room | undefined = ov?.rooms.find((r) => r.id === roomId);

  const refresh = useCallback(async () => {
    try {
      const o = await api.overview();
      setKnownProviders(o.providers, o.catalog);
      setOv(o);
      setRoomId((cur) =>
        cur && o.rooms.some((r) => r.id === cur)
          ? cur
          : (o.rooms[0]?.id ?? null),
      );
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const loadMessages = useCallback(async () => {
    if (!sessionRef.current) return setMessages([]);
    try {
      setMessages(await api.messages(sessionRef.current));
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const loadDiff = useCallback(async () => {
    const sid = sessionRef.current;
    if (!sid || !inTauri()) {
      setThreadDiff(null);
      return;
    }
    setDiffLoading(true);
    try {
      const d = await api.threadDiff(sid);
      if (sessionRef.current === sid) setThreadDiff(d);
    } catch {
      // Thread may have no worktree yet.
    } finally {
      setDiffLoading(false);
    }
  }, []);

  const loadPlans = useCallback(async () => {
    const sid = sessionRef.current;
    if (!sid || !inTauri()) {
      setPlans([]);
      return;
    }
    setPlansLoading(true);
    try {
      const list = await api.listThreadPlans(sid);
      if (sessionRef.current === sid) setPlans(list);
    } catch {
      if (sessionRef.current === sid) setPlans([]);
    } finally {
      setPlansLoading(false);
    }
  }, []);

  // Poll as a safety net (an external daemon doesn't emit events into this window).
  useEffect(() => {
    if (!inTauri()) return;
    refresh();
    // Events only come from this process. Agents connected to another AgentMux process (an
    // "external" daemon) or another synced Mac write straight to the vault, so poll the open session too.
    const t = setInterval(() => {
      refresh();
      loadMessages();
      // "Working on…" follows the vault, so questions answered by another AgentMux process clear.
      api
        .openTickets()
        .then((open) =>
          setRunning(
            Object.fromEntries(
              open.map((o) => [o.id, { from: o.from, to: o.to }]),
            ),
          ),
        )
        .catch(() => {});
    }, 2500);
    return () => clearInterval(t);
  }, [refresh, loadMessages]);

  useEffect(() => {
    if (!inTauri()) return;
    let un: (() => void) | undefined;
    onMuxEvent((e) => {
      setLog((l) => [e, ...l].slice(0, 40));
      if (e.kind === "ticket") {
        const d = e.data;
        setRunning((r) => {
          const n = { ...r };
          if (d.status === "pending" || d.status === "running")
            n[d.id] = { from: d.from, to: d.to };
          else delete n[d.id];
          return n;
        });
        if (d.status === "answered" || d.status === "failed") loadDiff();
      }
      if (e.kind === "health") {
        const h = e.data as ProviderHealth;
        if (h?.agent) {
          setHealth((prev) => ({ ...prev, [h.agent]: h }));
        }
      }
      if (e.kind === "ticket") {
        loadHealth(false);
      }
      if (e.kind === "ui_state") {
        loadMessages();
      }
      if (e.kind === "context") {
        loadDiff();
      }
      if (e.kind === "plan") {
        if (!e.data?.sessionId || e.data.sessionId === sessionRef.current) {
          loadPlans();
        }
      }
      if (e.kind === "message") {
        const d = e.data;
        if (d.ticketId && (d.type === "a2a_reply" || d.type === "system")) {
          setReplies((r) => ({
            ...r,
            [d.ticketId]: {
              status: d.type === "system" ? "failed" : "answered",
              text: d.text,
            },
          }));
        }
        if (d.sessionId === sessionRef.current) loadMessages();
      }
      refresh();
    }).then((u) => (un = u));
    return () => un?.();
  }, [refresh, loadMessages, loadDiff, loadPlans]);

  // The menu bar asks the window to open a screen.
  useEffect(() => {
    if (!inTauri()) return;
    const offs = [
      listen<string>("ui://settings", (e) =>
        setShowSettings(
          (e.payload as "daemon" | "access" | "sync") ?? "daemon",
        ),
      ),
      listen("ui://connect", () => (setConnectInit({}), setShowConnect(true))),
      listen<string>("ui://error", (e) => setError(String(e.payload))),
    ];
    return () => void offs.forEach((o) => o.then((f) => f()));
  }, []);

  // Follow the newest session when the room changes or a new session appears.
  const latestSession = room?.sessions[0]?.id ?? null;
  useEffect(() => {
    setSessionId(latestSession);
    setCenterTab("chat");
  }, [roomId, latestSession]);
  useEffect(() => {
    loadMessages();
    loadDiff();
    loadPlans();
  }, [sessionId, loadMessages, loadDiff, loadPlans]);
  useEffect(() => {
    endRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [messages.length]);
  useEffect(() => {
    if (!room || !ov) return;
    setTo((cur) => {
      const ids = ov.providers.map((p) => p.id);
      if (
        room.participants.includes(cur) ||
        (room.participants.length === 0 && ids.includes(cur))
      )
        return cur;
      return (
        room.participants[0] ??
        ov.providers.find((p) => p.connectedAt)?.id ??
        cur
      );
    });
    setThen("none");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [roomId]);
  useEffect(() => {
    setNotes(room?.context.notes ?? "");
  }, [roomId, room?.context.notes]);
  // The Memory tab shows the current thread's summary and the product's brief.
  useEffect(() => {
    if (rightTab !== "memory" || !roomId) return;
    setMemo({});
    if (sessionId)
      api
        .threadSummary(sessionId, false)
        .then((r) =>
          setMemo((m) => ({ ...m, summary: r.summary, engine: r.engine })),
        )
        .catch(() => {});
    api
      .roomBrief(roomId, false)
      .then((b) => setMemo((m) => ({ ...m, brief: b })))
      .catch(() => {});
  }, [rightTab, roomId, sessionId]);

  const loadModels = useCallback(async (agent: string, force = false) => {
    if (!agent || agent === "__all__" || !inTauri()) return;
    if (!force && modelsCache[agent]) return;
    setModelsLoading(true);
    try {
      const [res] = await Promise.all([
        api.agentModels(agent),
        new Promise((r) => setTimeout(r, force ? 400 : 0)),
      ]);
      setModelsCache((prev) => ({ ...prev, [agent]: res }));
    } catch {
      // Ignore transient errors
    } finally {
      setModelsLoading(false);
    }
  }, [modelsCache]);

  useEffect(() => {
    loadModels(to);
  }, [to, loadModels]);

  const activeModels = to !== "__all__" ? modelsCache[to] : undefined;
  const currentModel = to !== "__all__" ? (selectedModels[to] ?? "") : "";

  const send = async () => {
    if (!room || !text.trim() || sending) return;
    setSending(true);
    setError(null);
    try {
      if (to === "__all__") {
        if (!sessionId) throw new Error("Pick a thread first");
        const res = await api.askAll(room.id, sessionId, text.trim(), files);
        const failed = res.filter((r) => r.error);
        if (failed.length)
          setError(failed.map((r) => `@${r.to}: ${r.error}`).join("\n"));
      } else {
        await api.send(
          room.id,
          sessionId,
          to,
          text.trim(),
          then,
          files,
          currentModel || null,
          planMode,
        );
      }
      setText("");
      setFiles([]);
    } catch (e) {
      setError(String(e));
    } finally {
      setSending(false);
      refresh();
    }
  };

  /** Rename an agent, after saying what that changes. Its @id (and so every address) stays. */
  const renameProvider = async (id: string) => {
    const current = agentMeta(id).name;
    const next = await promptText({
      title: `Rename ${current}`,
      message: `New name for @${id}:`,
      initial: current,
      confirm: "Next",
    });
    if (!next || next === current) return;
    const ok = await ask({
      title: "Rename for everyone?",
      confirm: "Rename",
      message:
        `Rename "${current}" to "${next}"?\n\n` +
        `• Everyone sees the new name: this app, and every agent that has worked with it (they get a notice).\n` +
        `• The agent itself is told its new name${isGrok(id) ? " (Grok bots are woken by webhook to hear it)" : ""}.\n` +
        `• Its address @${id} doesn't change, so nothing that asks it breaks.\n\n` +
        `Names are unique: this fails if another agent already uses it.`,
    });
    if (!ok) return;
    try {
      await api.renameAgent(id, next);
      refresh();
    } catch (e) {
      setError(String(e));
    }
  };

  const doSearch = async () => {
    if (!query.trim()) return setHits(null);
    try {
      setHits(await api.memorySearch(query.trim()));
    } catch (e) {
      setError(String(e));
    }
  };

  if (!inTauri()) {
    return (
      <div className="flex h-screen items-center justify-center p-8 text-center text-sm text-zinc-400">
        AgentMux talks to its local daemon through Tauri. Run{" "}
        <code className="mx-1 rounded bg-white/10 px-1.5 py-0.5">
          bun run dev
        </code>{" "}
        to open the desktop app.
      </div>
    );
  }
  if (!ov)
    return (
      <div className="flex h-screen items-center justify-center text-sm text-zinc-500">
        Starting AgentMux…
      </div>
    );

  // Agents that get woken show "working on…"; inbox-only ones get the paste-a-prompt card instead.
  const myRunning = Object.entries(running).filter(
    ([, t]) => ov?.providers.find((p) => p.id === t.to)?.wakeKind !== "inbox",
  );
  const connectedCount = ov.providers.filter((p) => p.connectedAt).length;

  return (
    <div className="flex h-screen bg-[#0E0E0E] text-zinc-100">
      {/* ───────── Left: providers + rooms ───────── */}
      <aside className="flex w-72 shrink-0 flex-col border-r border-white/10 bg-[#121212]">
        <div data-tauri-drag-region className="h-12 shrink-0" />
        <div className="px-3 pb-3">
          <div className="flex items-center gap-2 rounded-md border border-white/10 bg-black/30 px-2.5 py-1.5">
            <Search size={13} className="text-zinc-500" />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && doSearch()}
              placeholder="Search all threads"
              className="min-w-0 flex-1 select-text bg-transparent text-xs outline-none placeholder:text-zinc-600"
            />
          </div>
        </div>

        <div className="flex min-h-0 flex-1 flex-col">
          <div
            className={`shrink-0 px-2 ${providersOpen ? "max-h-[45%] overflow-y-auto pb-2" : "pb-1"}`}
          >
            <div className="sticky top-0 z-10 -mx-2 mb-1 flex items-center justify-between bg-[#121212] px-4 pb-1 pt-1">
              <button
                type="button"
                data-testid="providers-toggle"
                onClick={() => setProvidersOpen((o) => !o)}
                className="flex min-w-0 flex-1 items-center gap-1.5 py-0.5 text-left text-[11px] font-semibold uppercase tracking-wide text-zinc-500 hover:text-zinc-300"
                title={providersOpen ? "Collapse providers" : "Expand providers"}
              >
                {providersOpen ? (
                  <ChevronDown size={12} className="shrink-0" />
                ) : (
                  <ChevronRight size={12} className="shrink-0" />
                )}
                <span>Providers</span>
                {!providersOpen && (
                  <span className="ml-1 flex items-center gap-1 font-mono text-[10px] font-normal text-zinc-500">
                    <span>
                      {
                        ov.providers.filter(
                          (p) =>
                            providerState(
                              p.id,
                              !!p.connectedAt,
                              detect[p.id],
                              health[p.id],
                            ).on,
                        ).length
                      }
                      /{ov.providers.length}
                    </span>
                  </span>
                )}
              </button>
              <div className="flex items-center gap-0.5">
                <button
                  onClick={() => loadHealth(true)}
                  disabled={pinging}
                  className="rounded p-1 text-zinc-400 hover:bg-white/10 hover:text-white disabled:opacity-40"
                  title="Ping all providers"
                >
                  <RefreshCw size={12} className={pinging ? "animate-spin" : ""} />
                </button>
                <button
                  onClick={() => (setConnectInit({}), setShowConnect(true))}
                  className="rounded p-1 text-zinc-400 hover:bg-white/10 hover:text-white"
                  title="Connect a provider"
                >
                  <Plus size={14} />
                </button>
              </div>
            </div>
            {providersOpen && (
              <>
                {ov.providers.map((p) => {
                  const h = health[p.id];
                  const st = providerState(p.id, !!p.connectedAt, detect[p.id], h);
                  return (
                    <button
                      key={p.id}
                      data-testid={`provider-row-${p.id}`}
                      onClick={() => (
                        setConnectInit({ agent: p.id, scope: "edit" }),
                        setShowConnect(true)
                      )}
                      title={h?.detail || st.label}
                      className="group flex w-full items-center gap-2.5 rounded-md px-2 py-1.5 text-left hover:bg-white/5"
                    >
                      <Avatar id={p.id} size={26} />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1">
                          <span className="truncate text-[13px] font-medium">
                            {agentMeta(p.id).name}
                          </span>
                          <span
                            role="button"
                            title="Rename"
                            className="hidden rounded p-0.5 text-zinc-500 hover:bg-white/10 hover:text-white group-hover:inline-flex"
                            onClick={(e) => {
                              e.stopPropagation();
                              renameProvider(p.id);
                            }}
                          >
                            <Pencil size={11} />
                          </span>
                        </div>
                        <div className="truncate text-[11px] text-zinc-500">
                          {st.tone === "red"
                            ? h?.detail || st.label
                            : st.tone === "amber"
                              ? st.label
                              : st.on
                                ? p.description || `seen ${ago(p.lastSeen)}`
                                : isGrok(p.id) && !p.registered
                                  ? "not connected · Grok Bot"
                                  : st.label}
                        </div>
                      </div>
                      <Dot on={st.on} pulse={st.pulse} tone={st.tone} />
                    </button>
                  );
                })}
                <button
                  onClick={() => (
                    setConnectInit({ agent: "grok", scope: "add" }),
                    setShowConnect(true)
                  )}
                  className="flex w-full items-center gap-2.5 rounded-md px-2 py-1.5 text-left text-[12px] text-zinc-500 hover:bg-white/5 hover:text-zinc-300"
                >
                  <span className="flex h-[26px] w-[26px] items-center justify-center rounded-full border border-dashed border-white/20">
                    <Plus size={12} />
                  </span>
                  Add Grok bot
                </button>
              </>
            )}
          </div>
          <div className="min-h-0 flex-1 overflow-y-auto border-t border-white/5 px-2">
            <div className="sticky top-0 z-10 -mx-2 mb-1 flex items-center justify-between bg-[#121212] px-4 pb-1 pt-3">
              <span className="text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
                Bridge rooms
              </span>
              <span className="flex items-center">
                {ov.rooms.length > 0 && (
                  <button
                    onClick={() => setShowCleanup(true)}
                    className="rounded p-1 text-zinc-400 hover:bg-white/10 hover:text-white"
                    title="Clean up rooms: delete old ones"
                  >
                    <Trash2 size={13} />
                  </button>
                )}
                <button
                  onClick={() => setShowNewRoom(true)}
                  className="rounded p-1 text-zinc-400 hover:bg-white/10 hover:text-white"
                  title="Add a workspace"
                >
                  <Plus size={14} />
                </button>
              </span>
            </div>
            {ov.rooms.length === 0 && (
              <div className="px-2 py-2 text-[11px] leading-relaxed text-zinc-600">
                Rooms appear when an agent works in a repo, or add one with +.
                You choose the folder and which providers take part.
              </div>
            )}
            {ov.rooms.map((r) => (
              <button
                key={r.id}
                onClick={() => {
                  setRoomId(r.id);
                  setHits(null);
                }}
                className={`mb-0.5 flex w-full items-center gap-2.5 rounded-md px-2 py-2 text-left ${r.id === roomId ? "bg-white/10" : "hover:bg-white/5"}`}
              >
                <FolderGit2 size={15} className="shrink-0 text-zinc-500" />
                <div className="min-w-0 flex-1">
                  <div className="truncate text-[13px] font-medium">
                    {r.title}
                  </div>
                  <div className="flex items-center gap-1 text-[11px] text-zinc-500">
                    <span className="truncate">{r.branch || "no git"}</span>
                    <span>·</span>
                    <span>{ago(r.updatedAt)}</span>
                  </div>
                </div>
                <div className="flex -space-x-1.5">
                  {r.participants.slice(0, 3).map((p) => (
                    <div key={p} className="rounded-full ring-2 ring-[#121212]">
                      <Avatar id={p} size={16} />
                    </div>
                  ))}
                </div>
              </button>
            ))}
          </div>
        </div>

        <UpdateRow />
        <button
          onClick={() => setShowSettings("daemon")}
          className="flex items-center gap-2.5 border-t border-white/10 px-4 py-3 text-xs text-zinc-400 hover:bg-white/5 hover:text-white"
        >
          <Settings size={14} /> Settings
          <span className="ml-auto text-[11px] text-zinc-600">
            {connectedCount}/{ov.providers.length} connected
          </span>
        </button>
      </aside>

      {/* ───────── Center: sessions + stream ───────── */}
      <main className="flex min-w-0 flex-1 flex-col">
        <div
          data-tauri-drag-region
          className="flex h-12 shrink-0 items-center gap-3 border-b border-white/10 px-6"
        >
          {room ? (
            <>
              <EditableTitle
                value={room.title}
                className="font-display text-sm font-semibold"
                title="Double-click to rename this room"
                onSave={(t) =>
                  api
                    .renameRoom(room.id, t)
                    .then(refresh)
                    .catch((e) => setError(String(e)))
                }
              />
              <span className="pointer-events-none flex items-center gap-1 text-xs text-zinc-500">
                <GitBranch size={12} />
                {room.branch || "no git"}
              </span>
              {ov.rooms.length > 1 && (
                <select
                  className="ml-auto rounded-md border border-white/10 bg-black/40 px-2 py-1 text-xs text-zinc-400 outline-none hover:border-white/20"
                  value=""
                  title="Same product as another room? Merge this room into it: threads, messages and folders move over"
                  onChange={async (e) => {
                    const into = ov.rooms.find((r) => r.id === e.target.value);
                    if (
                      !into ||
                      !(await ask({
                        title: "Merge rooms?",
                        confirm: "Merge",
                        message: `Merge "${room.title}" into "${into.title}"?\n\nIts threads, messages and folders move to "${into.title}", and "${room.title}" disappears. Everyone in it is told.`,
                      }))
                    )
                      return;
                    await api
                      .mergeRooms(room.id, into.id)
                      .catch((err) => setError(String(err)));
                    setRoomId(into.id);
                    refresh();
                  }}
                >
                  <option value="">Merge into…</option>
                  {ov.rooms
                    .filter((r) => r.id !== room.id)
                    .map((r) => (
                      <option key={r.id} value={r.id}>
                        {r.title}
                      </option>
                    ))}
                </select>
              )}
              <button
                className={`${btn} ${ov.rooms.length > 1 ? "" : "ml-auto"}`}
                title="Delete this room for good"
                onClick={async () => {
                  const typed = await promptText({
                    title: `Delete "${room.title}"?`,
                    message: `Its ${room.sessions.length} thread(s), messages, questions and attachments are erased for good and can't be brought back. Agents in it are told. To keep the history, use "Merge into…" instead.\n\nType the room name to confirm:`,
                    mustMatch: room.title,
                    confirm: "Delete room",
                    danger: true,
                  });
                  if (typed === null) return;
                  await api
                    .deleteRoom(room.id)
                    .then(() =>
                      setRoomId(
                        ov.rooms.find((r) => r.id !== room.id)?.id ?? null,
                      ),
                    )
                    .catch((err) => setError(String(err)));
                  refresh();
                }}
              >
                <Trash2 size={13} />
              </button>
              <button
                className={btn}
                onClick={async () => {
                  const name = await promptText({
                    title: "New session",
                    message:
                      "What is this session about? (e.g. Release plan, QA). Agents asking about the same topic land here.",
                    placeholder: "Topic",
                    confirm: "Create",
                  });
                  if (name === null) return;
                  const id = await api
                    .newSession(room.id, name)
                    .catch((e) => (setError(String(e)), null));
                  if (id) setSessionId(id);
                  refresh();
                }}
              >
                <Plus size={12} /> New session
              </button>
            </>
          ) : (
            <span className="pointer-events-none text-sm text-zinc-500">
              AgentMux
            </span>
          )}
        </div>

        {room && room.sessions.length > 0 && (
          <div className="flex items-center gap-1 border-b border-white/10 px-4 py-2">
            <div className="flex min-w-0 flex-1 gap-1 overflow-x-auto">
              {room.sessions.map((s) => (
                <button
                  key={s.id}
                  onClick={() => setSessionId(s.id)}
                  className={`shrink-0 rounded-md px-3 py-1 text-xs ${s.id === sessionId ? "bg-white/10 text-white" : "text-zinc-500 hover:bg-white/5"}`}
                >
                  <EditableTitle
                    value={s.title}
                    title="Double-click to rename. The name is also the topic agents use to find this session"
                    onSave={(t) =>
                      api
                        .renameSession(s.id, t)
                        .then(refresh)
                        .catch((e) => setError(String(e)))
                    }
                  />
                </button>
              ))}
            </div>
            {sessionId && (
              <div className="ml-2 flex shrink-0 items-center gap-1.5">
                <div className="flex rounded-md border border-white/10 bg-black/30 p-0.5 text-[11px]">
                  <button
                    onClick={() => setCenterTab("chat")}
                    className={`flex items-center gap-1 rounded px-2 py-0.5 ${centerTab === "chat" ? "bg-white/10 text-white" : "text-zinc-500 hover:text-zinc-300"}`}
                  >
                    <MessageSquare size={11} /> Chat
                  </button>
                  <button
                    onClick={() => {
                      setCenterTab("changes");
                      loadDiff();
                    }}
                    className={`flex items-center gap-1 rounded px-2 py-0.5 ${centerTab === "changes" ? "bg-white/10 text-white" : "text-zinc-500 hover:text-zinc-300"}`}
                  >
                    <FileDiff size={11} /> Changes
                    {(threadDiff?.totalFiles ?? 0) > 0 && (
                      <span className="rounded bg-amber-500/20 px-1 font-mono text-[10px] text-amber-300">
                        {threadDiff?.totalFiles}
                      </span>
                    )}
                  </button>
                  <button
                    data-testid="tab-plans"
                    onClick={() => {
                      setCenterTab("plans");
                      loadPlans();
                    }}
                    className={`flex items-center gap-1 rounded px-2 py-0.5 ${centerTab === "plans" ? "bg-white/10 text-white" : "text-zinc-500 hover:text-zinc-300"}`}
                  >
                    <FileText size={11} /> Plans
                    {plans.length > 0 && (
                      <span className="rounded bg-sky-500/20 px-1 font-mono text-[10px] text-sky-300">
                        {plans.length}
                      </span>
                    )}
                  </button>
                </div>
                <button
                  className={btn}
                  title="Copy <=4KB handoff brief to paste into ChatGPT web, Claude Desktop, or any new agent"
                  onClick={async () => {
                    if (!sessionId) return;
                    try {
                      const brief = await api.handoffBrief(sessionId, to);
                      await navigator.clipboard.writeText(brief);
                      setCopiedHandoff(true);
                      setTimeout(() => setCopiedHandoff(false), 1800);
                    } catch (e) {
                      setError(String(e));
                    }
                  }}
                >
                  {copiedHandoff ? (
                    <>
                      <Check size={11} className="text-emerald-400" /> Copied
                    </>
                  ) : (
                    <>
                      <Copy size={11} /> Copy Handoff
                    </>
                  )}
                </button>
              </div>
            )}
          </div>
        )}

        <div className={`min-h-0 flex-1 ${centerTab === "plans" ? "overflow-hidden" : "overflow-y-auto"}`}>
          {hits ? (
            <div className="p-6">
              <div className="mb-3 text-xs text-zinc-500">
                {hits.length} results for “{query}”
              </div>
              {hits.map((h) => (
                <button
                  key={h.session}
                  onClick={() => (
                    setRoomId(h.room),
                    setSessionId(h.session),
                    setHits(null)
                  )}
                  className="mb-2 block w-full rounded-md border border-white/10 p-3 text-left hover:bg-white/5"
                >
                  <div className="flex items-center gap-2 text-[12px]">
                    <span className="font-medium text-zinc-200">
                      {h.roomName}
                    </span>
                    <span className="text-zinc-600">›</span>
                    <span className="text-zinc-300">{h.thread}</span>
                    <span className="ml-auto text-[10px] text-zinc-600">
                      {h.matched.join(" · ")}
                      {h.lastActivity ? ` · ${ago(h.lastActivity)}` : ""}
                    </span>
                  </div>
                  {h.currentState && (
                    <div className="mt-1 text-[11px] text-emerald-300/80">
                      Now: {h.currentState}
                    </div>
                  )}
                  {h.snippets.slice(0, 2).map((sn) => (
                    <div
                      key={sn.message}
                      className="mt-1 line-clamp-2 text-xs text-zinc-400"
                    >
                      <span className="text-zinc-500">
                        {agentMeta(sn.from).name}:
                      </span>{" "}
                      {sn.text}
                    </div>
                  ))}
                </button>
              ))}
            </div>
          ) : !room ? (
            <div className="mx-auto mt-24 max-w-md px-6 text-center">
              <h1 className="font-display text-xl font-semibold">
                Message your agents, not models.
              </h1>
              <p className="mt-3 text-sm leading-relaxed text-zinc-400">
                Connect Cursor, Claude Code, ChatGPT and Grok, then let them ask
                each other. Everything stays in{" "}
                <span className="font-mono text-zinc-300">~/.agentmux</span>.
              </p>
              <div className="mt-6 flex justify-center gap-2">
                <button
                  className={btnPrimary}
                  onClick={() => setShowConnect(true)}
                >
                  Connect providers
                </button>
                <button className={btn} onClick={() => setShowNewRoom(true)}>
                  Add a workspace
                </button>
              </div>
            </div>
          ) : centerTab === "changes" && sessionId ? (
            <ChangesView
              sessionId={sessionId}
              diff={threadDiff}
              loading={diffLoading}
              onRefresh={loadDiff}
              onDiffChange={(next) => setThreadDiff(next)}
            />
          ) : centerTab === "plans" && sessionId ? (
            <PlansView
              ov={ov}
              roomId={room.id}
              roomMembers={room.participants}
              hasGit={Boolean(room.workspacePath)}
              allowEdits={Boolean(room.allowEdits)}
              sessionId={sessionId}
              plans={plans}
              loading={plansLoading}
              modelsCache={modelsCache}
              onLoadModels={loadModels}
              onRefresh={() => {
                loadPlans();
                refresh();
              }}
              onExecuted={() => setCenterTab("chat")}
            />
          ) : messages.length === 0 ? (
            <Starter ov={ov} room={room} onPick={(id) => setTo(id)} />
          ) : (
            <>
              {messages.map((m) => (
                <MessageRow
                  key={m.id}
                  m={m}
                  sessionId={sessionId}
                  linkedPlan={plans.find(
                    (p) =>
                      Boolean(m.ticketId) &&
                      p.activeTicketId === m.ticketId &&
                      m.type === "a2a_reply",
                  )}
                  onPlanUpdated={() => {
                    loadPlans();
                    loadMessages();
                  }}
                  onOpenPlans={() => setCenterTab("plans")}
                  onUiStateChanged={loadMessages}
                  onSubmitUiAction={async ({
                    message,
                    actionName,
                    summary,
                    formState,
                  }) => {
                    if (!room) throw new Error("No active room");
                    const targetAgent =
                      message.sender !== "user" && message.sender !== "agentmux"
                        ? message.sender
                        : to;
                    const payload = JSON.stringify(formState ?? {}, null, 2);
                    const promptText = `[Approved via AgentMux OpenUI]\nAction: ${actionName}\nSummary: ${summary}\nEdited values:\n\`\`\`json\n${payload}\n\`\`\`\nExecute this approved action now using these exact edited values and confirm the result.`;
                    const tid = await api.send(
                      room.id,
                      sessionId,
                      targetAgent,
                      promptText,
                    );
                    refresh();
                    return tid;
                  }}
                />
              ))}
              <div ref={endRef} />
            </>
          )}
        </div>

        {ov && <InboxHelp ov={ov} waiting={Object.entries(running)} />}
        {myRunning.length > 0 && (
          <div className="border-t border-white/10 px-6 py-2 text-xs text-amber-300">
            {myRunning.map(([id, t]) => (
              <div key={id} className="flex items-center gap-2">
                <Dot on={false} pulse tone="amber" />
                {ov.providers.find((x) => x.id === t.to)?.wakeKind ===
                "inbox" ? (
                  <>
                    @{t.from}&apos;s question is waiting in @{t.to}&apos;s inbox
                    until it&apos;s next used…
                  </>
                ) : (
                  <>
                    @{t.to} is working on @{t.from}&apos;s question…
                  </>
                )}{" "}
                <span className="font-mono text-zinc-600">{id}</span>
                <button
                  type="button"
                  onClick={() =>
                    api
                      .cancelTicket(id)
                      .then(() => {
                        refresh();
                        loadMessages();
                        loadHealth(false);
                      })
                      .catch((e) => setError(String(e)))
                  }
                  className="ml-auto rounded border border-amber-400/30 px-1.5 py-0.5 text-[10.5px] text-amber-200 hover:bg-amber-400/10"
                >
                  Cancel
                </button>
              </div>
            ))}
          </div>
        )}
        {error && (
          <div className="flex items-start gap-2 border-t border-red-500/20 bg-red-500/10 px-6 py-2 text-xs text-red-200">
            <span className="min-w-0 flex-1 break-words">{error}</span>
            <button
              onClick={() => setError(null)}
              className="shrink-0 text-red-300 hover:text-white"
            >
              dismiss
            </button>
          </div>
        )}

        {room && (
          <div className="border-t border-white/10 p-4">
            <div className="rounded-xl border border-white/10 bg-[#161616] p-3">
              <PendingChips
                files={files}
                onRemove={(i) => setFiles((f) => f.filter((_, j) => j !== i))}
              />
              <textarea
                value={text}
                onChange={(e) => setText(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) send();
                }}
                placeholder={
                  to === "__all__"
                    ? `Message everyone in this thread…  (⌘↵ to send)`
                    : `Ask @${to} something about ${room.title}…  (⌘↵ to send)`
                }
                rows={2}
                className="w-full resize-none select-text bg-transparent text-[13px] outline-none placeholder:text-zinc-600"
              />
              <div className="mt-2.5 flex items-center justify-between gap-2 border-t border-white/5 pt-2.5 text-xs">
                <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                  <AgentPicker
                    ov={ov}
                    members={room.participants}
                    value={to}
                    onChange={setTo}
                    allowAll={Boolean(sessionId)}
                    prefix="To"
                  />

                  {to !== "__all__" && (
                    <ModelPicker
                      agent={to}
                      info={activeModels}
                      value={currentModel}
                      loading={modelsLoading}
                      onChange={(v) =>
                        setSelectedModels((prev) => ({ ...prev, [to]: v }))
                      }
                      onRefresh={() => loadModels(to, true)}
                      onCustom={async () => {
                        const custom = await promptText({
                          title: `Custom model for ${agentMeta(to).name}`,
                          message: `Enter exact CLI model ID (e.g. sonnet-4-thinking, gpt-6.2-sol, o3):`,
                          placeholder: activeModels?.defaultModel ?? "model-id",
                          confirm: "Use model",
                        });
                        if (custom?.trim()) {
                          setSelectedModels((prev) => ({
                            ...prev,
                            [to]: custom.trim(),
                          }));
                        }
                      }}
                    />
                  )}

                  {to !== "__all__" && (
                    <AgentPicker
                      ov={ov}
                      members={room.participants}
                      value={then}
                      onChange={setThen}
                      exclude={to}
                      allowNone
                      prefix="Then"
                    />
                  )}

                  <AttachButton
                    onPick={(f) => setFiles((cur) => [...cur, ...f])}
                  />

                  <button
                    type="button"
                    data-testid="plan-mode-toggle"
                    onClick={() => setPlanMode((v) => !v)}
                    className={`flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] transition ${
                      planMode
                        ? "border-amber-400/50 bg-amber-500/15 text-amber-200"
                        : /\b(create|make|draft|write|propose)\b.*\bplan\b|\bplan (on|for) this\b/i.test(text)
                          ? "border-sky-400/50 bg-sky-500/15 text-sky-200 animate-pulse"
                          : "border-white/10 bg-black/30 text-zinc-400 hover:border-white/20 hover:text-zinc-200"
                    }`}
                    title="Plan Mode: tell the agent to author a structured .plan.md in the Plans tab (read-only)"
                  >
                    <FileText size={11} />{" "}
                    {!planMode &&
                    /\b(create|make|draft|write|propose)\b.*\bplan\b|\bplan (on|for) this\b/i.test(
                      text,
                    )
                      ? "Plan Mode (Suggested)"
                      : "Plan Mode"}
                  </button>
                </div>
                <button
                  className={`${btnPrimary} shrink-0 rounded-full px-3.5`}
                  disabled={!text.trim() || sending}
                  onClick={send}
                >
                  <Send size={12} /> Send
                </button>
              </div>
            </div>
          </div>
        )}
      </main>

      {/* ───────── Right: inspector ───────── */}
      <aside className="flex w-80 shrink-0 flex-col border-l border-white/10 bg-[#121212]">
        <div
          data-tauri-drag-region
          className="flex h-12 shrink-0 items-end gap-1 border-b border-white/10 px-3 pb-2"
        >
          {(["details", "memory", "context", "status"] as RightTab[]).map(
            (t) => (
              <button
                key={t}
                onClick={() => setRightTab(t)}
                className={`rounded-md px-3 py-1 text-xs capitalize ${rightTab === t ? "bg-white/10" : "text-zinc-500 hover:bg-white/5"}`}
              >
                {t === "context"
                  ? "Shared context"
                  : t === "memory"
                    ? "Memory"
                    : t}
              </button>
            ),
          )}
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto p-4">
          {rightTab === "details" &&
            (room ? (
              <div className="space-y-5 text-xs">
                <div>
                  <div className="mb-2 text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
                    Workspace
                  </div>
                  <div className="break-all font-mono text-[11px] text-zinc-300">
                    {room.workspacePath}
                  </div>
                </div>
                <div>
                  <div className="mb-2 text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
                    Participants
                  </div>
                  {room.participants.length === 0 && (
                    <div className="text-zinc-600">None yet</div>
                  )}
                  {room.participants.map((p) => (
                    <div key={p} className="mb-1.5 flex items-center gap-2">
                      <Avatar id={p} size={20} /> {agentMeta(p).name}
                      <Badge>
                        {(
                          { cli: "headless", webhook: "webhook" } as Record<
                            string,
                            string
                          >
                        )[
                          ov.providers.find((x) => x.id === p)?.wakeKind ?? ""
                        ] ?? "inbox"}
                      </Badge>
                    </div>
                  ))}
                </div>
                <div>
                  <div className="mb-2 text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
                    Permissions
                  </div>
                  <label className="flex cursor-pointer items-start gap-2">
                    <input
                      type="checkbox"
                      checked={room.allowEdits}
                      onChange={(e) =>
                        api
                          .setAllowEdits(room.id, e.target.checked)
                          .then(refresh)
                      }
                      className="mt-0.5"
                    />
                    <span className="text-zinc-300">
                      Let woken agents edit files
                      <span className="mt-0.5 block text-[11px] text-zinc-600">
                        Off = read-only (Cursor ask mode, Claude plan mode,
                        Codex read-only sandbox).
                      </span>
                    </span>
                  </label>
                </div>
                <div>
                  <div className="mb-2 text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
                    Sessions
                  </div>
                  {room.sessions.map((s) => (
                    <button
                      key={s.id}
                      onClick={() => setSessionId(s.id)}
                      className="mb-1 block w-full truncate rounded px-2 py-1 text-left hover:bg-white/5"
                    >
                      {s.title}
                    </button>
                  ))}
                </div>
              </div>
            ) : (
              <div className="text-xs text-zinc-600">Select a room.</div>
            ))}

          {rightTab === "memory" &&
            (room ? (
              <div className="space-y-5 text-xs">
                <div>
                  <div className="mb-2 flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
                    <Brain size={12} /> This thread
                    <button
                      className="ml-auto rounded px-1.5 py-0.5 normal-case text-zinc-400 hover:bg-white/10"
                      disabled={!sessionId || memo.busy === "summary"}
                      onClick={async () => {
                        if (!sessionId) return;
                        setMemo((m) => ({ ...m, busy: "summary" }));
                        try {
                          const r = await api.threadSummary(sessionId, true);
                          setMemo((m) => ({
                            ...m,
                            summary: r.summary,
                            engine: r.engine,
                            busy: undefined,
                          }));
                        } catch (e) {
                          setError(String(e));
                          setMemo((m) => ({ ...m, busy: undefined }));
                        }
                      }}
                    >
                      {memo.busy === "summary"
                        ? "Updating…"
                        : memo.summary
                          ? "Update"
                          : "Summarize"}
                    </button>
                  </div>
                  {memo.summary ? (
                    <>
                      <Markdown
                        text={memo.summary}
                        className="text-[12px] leading-relaxed text-zinc-300"
                      />
                      {memo.engine && (
                        <div className="mt-1 text-[10px] text-zinc-600">
                          by{" "}
                          {memo.engine === "outline"
                            ? "AgentMux (outline; turn on a writer in Settings → Engines)"
                            : memo.engine}
                        </div>
                      )}
                    </>
                  ) : (
                    <div className="text-zinc-600">
                      The contextual summary of this thread: goal, decisions and
                      why, where it stands, open items. Kept up to date in the
                      background.
                    </div>
                  )}
                </div>
                <div>
                  <div className="mb-2 flex items-center text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
                    Product brief
                    <button
                      className="ml-auto rounded px-1.5 py-0.5 normal-case text-zinc-400 hover:bg-white/10"
                      disabled={memo.busy === "brief"}
                      onClick={async () => {
                        setMemo((m) => ({ ...m, busy: "brief" }));
                        try {
                          const b = await api.roomBrief(room.id, true);
                          setMemo((m) => ({ ...m, brief: b, busy: undefined }));
                        } catch (e) {
                          setError(String(e));
                          setMemo((m) => ({ ...m, busy: undefined }));
                        }
                      }}
                    >
                      {memo.busy === "brief" ? "Updating…" : "Update"}
                    </button>
                  </div>
                  {memo.brief ? (
                    <Markdown
                      text={memo.brief}
                      className="text-[12px] leading-relaxed text-zinc-300"
                    />
                  ) : (
                    <div className="text-zinc-600">Loading…</div>
                  )}
                </div>
              </div>
            ) : (
              <div className="text-xs text-zinc-600">Select a room.</div>
            ))}

          {rightTab === "context" &&
            (room ? (
              <div>
                <div className="mb-3 flex gap-2">
                  <button
                    className={btn}
                    onClick={() =>
                      api
                        .refreshGit(room.id)
                        .then(refresh)
                        .catch((e) => setError(String(e)))
                    }
                  >
                    <RefreshCw size={12} /> Refresh git diff
                  </button>
                </div>
                <ContextBlock
                  label="git diff HEAD"
                  icon={<GitBranch size={12} />}
                  body={room.context.diff}
                />
                <ContextBlock
                  label="Terminal"
                  icon={<Terminal size={12} />}
                  body={room.context.terminal}
                />
                <div className="mb-1.5 flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
                  <FileText size={12} /> Shared notes
                </div>
                <textarea
                  value={notes}
                  onChange={(e) => setNotes(e.target.value)}
                  onBlur={() =>
                    notes !== (room.context.notes ?? "") &&
                    api.setContext(room.id, "notes", notes).then(refresh)
                  }
                  rows={6}
                  placeholder="Notes every agent in this room can read (mux_read_context)"
                  className="w-full select-text resize-none rounded-md border border-white/10 bg-black/40 p-2.5 font-mono text-[11px] outline-none focus:border-white/30"
                />
                <div className="mt-3 text-[11px] leading-relaxed text-zinc-600">
                  Terminal output comes from{" "}
                  <span className="font-mono">agentmux run -- &lt;cmd&gt;</span>{" "}
                  or an agent calling mux_publish_context.
                </div>
              </div>
            ) : (
              <div className="text-xs text-zinc-600">Select a room.</div>
            ))}

          {rightTab === "status" && (
            <div className="space-y-5 text-xs">
              <div className="rounded-lg border border-white/10 p-3">
                <div className="mb-2 flex items-center gap-2">
                  <Dot
                    on={ov.daemon === "embedded" || ov.daemon === "external"}
                  />
                  <span className="font-display text-sm font-semibold">
                    Local daemon
                  </span>
                  <Badge
                    tone={
                      ov.daemon.startsWith("error")
                        ? "red"
                        : ov.daemon === "off"
                          ? "zinc"
                          : "green"
                    }
                  >
                    {ov.daemon}
                  </Badge>
                  <button
                    className={`${btn} ml-auto`}
                    onClick={() =>
                      api
                        .setDaemon(
                          ov.daemon === "off" || ov.daemon.startsWith("error"),
                        )
                        .then(refresh)
                        .catch((e) => setError(String(e)))
                    }
                  >
                    {ov.daemon === "off" || ov.daemon.startsWith("error")
                      ? "Turn on"
                      : "Turn off"}
                  </button>
                </div>
                <div className="break-all font-mono text-[10.5px] text-zinc-500">
                  {ov.daemon === "off"
                    ? "Off: agents can't reach AgentMux, and the tunnel is down."
                    : ov.socket}
                </div>
              </div>
              <PublicAccessCard onManage={() => setShowSettings("access")} />
              <ProviderUsageCard
                activeAgent={to}
                providers={ov.providers}
              />
              <div>
                <div className="mb-2 flex items-center justify-between text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
                  <span>Health & Handshakes</span>
                  <button
                    type="button"
                    onClick={() => loadHealth(true)}
                    disabled={pinging}
                    className="rounded px-1.5 py-0.5 text-[10px] font-normal normal-case text-zinc-400 hover:bg-white/10 hover:text-zinc-200"
                  >
                    {pinging ? "Pinging…" : "Ping all"}
                  </button>
                </div>
                {ov.providers.map((p) => {
                  const h = health[p.id];
                  const st = providerState(
                    p.id,
                    !!p.connectedAt,
                    detect[p.id],
                    h,
                  );
                  return (
                    <div
                      key={p.id}
                      className="mb-1.5 flex items-center gap-2"
                      title={h?.detail || st.label}
                    >
                      <Dot on={st.on} pulse={st.pulse} tone={st.tone} />
                      <span className="flex-1 truncate">
                        {agentMeta(p.id).name}
                      </span>
                      <span
                        className={`text-[10.5px] ${
                          st.tone === "red"
                            ? "text-red-400"
                            : st.tone === "amber"
                              ? "text-amber-300"
                              : "text-zinc-500"
                        }`}
                      >
                        {st.label}
                      </span>
                      <span className="text-zinc-600">
                        {p.connectedAt ? `${p.calls} · ${ago(p.lastSeen)}` : "—"}
                      </span>
                    </div>
                  );
                })}
              </div>
              <div>
                <div className="mb-2 text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
                  Live events
                </div>
                {log.length === 0 && (
                  <div className="text-zinc-600">
                    Waiting for agent traffic…
                  </div>
                )}
                <div className="space-y-1 font-mono text-[10.5px] text-zinc-500">
                  {log.map((e, i) => (
                    <div key={i} className="truncate">
                      <span className="text-zinc-300">{e.kind}</span>{" "}
                      {e.kind === "ticket"
                        ? `${e.data.from}→${e.data.to} ${e.data.status}`
                        : e.kind === "message"
                          ? `${e.data.sender}: ${String(e.data.text).slice(0, 40)}`
                          : e.kind === "tunnel"
                            ? `${e.data.state}${e.data.url ? ` · ${String(e.data.url).replace("https://", "")}` : ""}`
                            : e.kind === "provider_connected"
                              ? agentMeta(e.data.id).name
                              : e.kind === "room"
                                ? String(e.data.id)
                                : JSON.stringify(e.data)}
                    </div>
                  ))}
                </div>
              </div>
            </div>
          )}
        </div>
      </aside>

      <DialogHost />
      {showCleanup && (
        <CleanupRoomsModal
          ov={ov}
          onClose={() => setShowCleanup(false)}
          onChanged={() => {
            setRoomId(null);
            refresh();
          }}
        />
      )}
      {showConnect && (
        <ConnectModal
          ov={ov}
          initial={connectInit.agent}
          scope={connectInit.scope}
          replies={replies}
          health={health}
          onRefreshHealth={(force) => loadHealth(force)}
          onClose={() => (setShowConnect(false), loadDetect(), loadHealth(false))}
          onChanged={() => (refresh(), loadDetect(), loadHealth(true))}
        />
      )}
      {showNewRoom && (
        <NewRoomModal
          ov={ov}
          onClose={() => setShowNewRoom(false)}
          onCreated={(id) => {
            setShowNewRoom(false);
            setRoomId(id);
            setHits(null);
            refresh();
          }}
        />
      )}
      {showSettings && (
        <SettingsModal
          ov={ov}
          initial={showSettings}
          onClose={() => setShowSettings(false)}
        />
      )}
    </div>
  );
}
