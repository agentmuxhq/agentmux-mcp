import { useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  CheckCircle2,
  ChevronDown,
  Circle,
  ClipboardCopy,
  FileDiff,
  FileText,
  ListChecks,
  Pencil,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  Shield,
  Target,
  Trash2,
} from "lucide-react";
import {
  api,
  type AgentModels,
  type Overview,
  type PlanTodo,
  type RunSnapshotSummary,
  type ThreadPlan,
} from "../lib/api";
import { AgentPicker, ModelPicker } from "./ComposerPickers";
import { ask, promptText } from "./Dialogs";
import Markdown from "./Markdown";
import PlanQuestionsCard from "./PlanQuestionsCard";
import { Badge, btn, btnPrimary } from "./ui";

const STATUS_TONE: Record<string, "zinc" | "amber" | "green" | "red"> = {
  needs_clarification: "amber",
  ready: "green",
  draft: "zinc",
  approved: "amber",
  executing: "amber",
  completed: "green",
  failed: "red",
};

export default function PlansView({
  ov,
  roomId,
  roomMembers,
  hasGit,
  allowEdits,
  sessionId,
  plans,
  snapshots,
  diffFilesCount,
  loading,
  modelsCache,
  onLoadModels,
  onRefresh,
  onExecuted,
  onOpenChanges,
  onRewound,
}: {
  ov: Overview;
  roomId: string;
  roomMembers: string[];
  hasGit: boolean;
  allowEdits: boolean;
  sessionId: string;
  plans: ThreadPlan[];
  snapshots?: RunSnapshotSummary[];
  diffFilesCount?: number;
  loading: boolean;
  modelsCache: Record<string, AgentModels>;
  onLoadModels: (agent: string, force?: boolean) => void;
  onRefresh: () => void;
  onExecuted?: () => void;
  onOpenChanges?: () => void;
  onRewound?: () => void;
}) {
  const [selectedId, setSelectedId] = useState<string>("");
  const [switcherOpen, setSwitcherOpen] = useState(false);
  const [editing, setEditing] = useState(false);
  const [draftTitle, setDraftTitle] = useState("");
  const [draftOverview, setDraftOverview] = useState("");
  const [draftBody, setDraftBody] = useState("");
  const [draftGoalsText, setDraftGoalsText] = useState("");
  const [newTodoText, setNewTodoText] = useState("");

  // Execution bar state
  const [execAgent, setExecAgent] = useState("gemini");
  const [execModel, setExecModel] = useState("");
  const [execEffort, setExecEffort] = useState("");
  const [execMode, setExecMode] = useState<"worktree" | "inplace" | "review">(
    hasGit ? "worktree" : "review",
  );
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [copiedPath, setCopiedPath] = useState(false);

  const switcherRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!switcherOpen) return;
    const onDown = (e: MouseEvent) => {
      if (
        switcherRef.current &&
        !switcherRef.current.contains(e.target as Node)
      ) {
        setSwitcherOpen(false);
      }
    };
    window.addEventListener("mousedown", onDown);
    return () => window.removeEventListener("mousedown", onDown);
  }, [switcherOpen]);

  const selected = useMemo(
    () => plans.find((p) => p.id === selectedId) ?? plans[0] ?? null,
    [plans, selectedId],
  );

  useEffect(() => {
    if (plans.length === 0) {
      setSelectedId("");
      return;
    }
    if (!plans.some((p) => p.id === selectedId)) {
      setSelectedId(plans[0].id);
    }
  }, [plans, selectedId]);

  useEffect(() => {
    if (!selected) return;
    setEditing(false);
    setDraftTitle(selected.title);
    setDraftOverview(selected.overview ?? "");
    setDraftBody(selected.bodyMd ?? "");
    setDraftGoalsText((selected.goals ?? []).join("\n"));
    const fallbackAgent =
      selected.agent ??
      roomMembers.find((m) => m !== "user" && !m.startsWith("grok")) ??
      "gemini";
    const bot = ov.bots?.find((b) => b.id === fallbackAgent);
    setExecAgent(fallbackAgent);
    setExecModel(selected.model || bot?.primaryModel || "");
    setExecEffort(selected.reasoningEffort || bot?.primaryEffort || "");
    const savedMode = selected.params?.mode;
    if (savedMode === "worktree" || savedMode === "inplace" || savedMode === "review") {
      setExecMode(savedMode);
    } else if (typeof selected.params?.useWorktree === "boolean") {
      setExecMode(selected.params.useWorktree ? "worktree" : hasGit && allowEdits ? "inplace" : "review");
    } else {
      setExecMode(hasGit ? "worktree" : "review");
    }
    onLoadModels(fallbackAgent);
  }, [selected?.id, ov.bots?.length]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (execAgent) onLoadModels(execAgent);
  }, [execAgent, onLoadModels]);

  const activeModels = modelsCache[execAgent];

  const persistExecConfig = async (patch: Record<string, unknown>) => {
    if (!selected) return;
    try {
      await api.updateThreadPlan(selected.id, patch);
      onRefresh();
    } catch {
      // silent background config sync
    }
  };

  const createBlankPlan = async () => {
    const title = await promptText({
      title: "New Plan (.plan.md)",
      message: "Enter a short title for this plan:",
      placeholder: "e.g. OSS Launch README Updates",
      confirm: "Create Plan",
    });
    if (!title?.trim()) return;
    setBusy(true);
    setMsg(null);
    try {
      const p = await api.saveThreadPlan({
        session: sessionId,
        title: title.trim(),
        overview: "",
        bodyMd:
          "## Goal\nDescribe what this plan accomplishes.\n\n## Global Constraints\n- Keep changes minimal and verified.\n\n## Review Focus\n- Check edge cases before executing.\n\n## Tasks\n### Task 1: Implement\n- [ ] Step 1",
        agent: execAgent || null,
        model: execModel || null,
        reasoningEffort: execEffort || null,
        params: { useWorktree: execMode === "worktree", mode: execMode },
        goals: ["Verify all tests pass"],
        todos: [
          { id: "todo-1", content: "Inspect target files", status: "pending" },
        ],
      });
      setSelectedId(p.id);
      onRefresh();
    } catch (e) {
      setMsg({ ok: false, text: String(e) });
    } finally {
      setBusy(false);
    }
  };

  const saveEdits = async () => {
    if (!selected) return;
    setBusy(true);
    setMsg(null);
    try {
      const goals = draftGoalsText
        .split("\n")
        .map((s) => s.trim().replace(/^[-*]\s+/, ""))
        .filter(Boolean);
      await api.updateThreadPlan(selected.id, {
        title: draftTitle,
        overview: draftOverview,
        bodyMd: draftBody,
        goals,
        agent: execAgent || null,
        model: execModel || null,
        reasoningEffort: execEffort || null,
        params: {
          ...(selected.params ?? {}),
          useWorktree: execMode === "worktree",
          mode: execMode,
        },
      });
      setEditing(false);
      setMsg({ ok: true, text: "Saved .plan.md" });
      onRefresh();
    } catch (e) {
      setMsg({ ok: false, text: String(e) });
    } finally {
      setBusy(false);
    }
  };

  const toggleTodo = async (todo: PlanTodo) => {
    if (!selected) return;
    const nextStatus: PlanTodo["status"] =
      todo.status === "completed" ? "pending" : "completed";
    try {
      await api.updateThreadPlan(selected.id, {
        todoStatus: [{ id: todo.id, status: nextStatus }],
      });
      onRefresh();
    } catch (e) {
      setMsg({ ok: false, text: String(e) });
    }
  };

  const addTodo = async () => {
    if (!selected || !newTodoText.trim()) return;
    const next: PlanTodo[] = [
      ...(selected.todos ?? []),
      {
        id: `todo-${(selected.todos?.length ?? 0) + 1}`,
        content: newTodoText.trim(),
        status: "pending",
      },
    ];
    try {
      await api.updateThreadPlan(selected.id, { todos: next });
      setNewTodoText("");
      onRefresh();
    } catch (e) {
      setMsg({ ok: false, text: String(e) });
    }
  };

  const implementPlan = async () => {
    if (!selected) return;
    if (execMode === "inplace" && !allowEdits) {
      const ok = await ask({
        title: "Enable direct in-place edits on this room?",
        message:
          "In-place execution modifies files directly inside this room's workspace (instead of an isolated worktree). Enable Allow edits and run?",
        confirm: "Enable & Run In-place",
      });
      if (!ok) return;
      try {
        await api.setAllowEdits(roomId, true);
      } catch (e) {
        setMsg({ ok: false, text: String(e) });
        return;
      }
    }
    setBusy(true);
    setMsg(null);
    try {
      const res = await api.executeThreadPlan({
        planId: selected.id,
        agent: execAgent || null,
        model: execModel || null,
        reasoningEffort: execEffort || null,
        params: {
          ...(selected.params ?? {}),
          useWorktree: execMode === "worktree",
          mode: execMode,
        },
        useWorktree: execMode === "worktree",
        mode: execMode,
        waitS: 0,
      });
      setMsg({
        ok: true,
        text: `Dispatched to @${res.to} (${res.approvalState}) · ticket ${res.ticket}`,
      });
      onRefresh();
      onExecuted?.();
    } catch (e) {
      setMsg({ ok: false, text: String(e) });
    } finally {
      setBusy(false);
    }
  };

  const removePlan = async (plan: ThreadPlan) => {
    if (
      !(await ask({
        title: `Delete "${plan.title}"?`,
        message: `This removes the plan and its file (${plan.filePath}).`,
        confirm: "Delete",
        danger: true,
      }))
    ) {
      return;
    }
    try {
      await api.deleteThreadPlan(plan.id);
      setSwitcherOpen(false);
      onRefresh();
    } catch (e) {
      setMsg({ ok: false, text: String(e) });
    }
  };

  const doneCount = (selected?.todos ?? []).filter(
    (t) => t.status === "completed",
  ).length;
  const totalTodos = (selected?.todos ?? []).length;
  const pendingQuestionsCount = (selected?.questions ?? []).filter(
    (q) => q.status === "pending",
  ).length;

  return (
    <div className="flex h-full min-h-0 flex-col bg-[#0d0d0d]">
      {/* Compact Header Strip: Plan Switcher + Actions + Single-Row Execution Bar */}
      <div
        data-testid="plan-execution-bar"
        className="shrink-0 border-b border-white/10 bg-[#131313] px-4 py-2"
      >
        {/* Row 1: Plan Selector + .md path + New / Refresh / Delete */}
        <div className="flex flex-wrap items-center gap-1.5">
          <div ref={switcherRef} className="relative min-w-0">
            <button
              type="button"
              data-testid="plan-switcher-btn"
              onClick={() => setSwitcherOpen((o) => !o)}
              className="flex max-w-[340px] items-center gap-1.5 rounded-md border border-white/10 bg-black/40 px-2.5 py-1 text-xs text-zinc-100 hover:border-white/25"
            >
              <FileText size={12} className="shrink-0 text-sky-400" />
              <span className="truncate font-medium">
                {selected ? selected.title : "No plans yet"}
              </span>
              {selected && (
                <>
                  <Badge tone={STATUS_TONE[selected.status] ?? "zinc"}>
                    {selected.status}
                  </Badge>
                  {totalTodos > 0 && (
                    <span className="font-mono text-[10px] text-zinc-400">
                      {doneCount}/{totalTodos}
                    </span>
                  )}
                </>
              )}
              {plans.length > 1 && (
                <span className="rounded bg-white/10 px-1 font-mono text-[10px] text-zinc-300">
                  {plans.length}
                </span>
              )}
              <ChevronDown size={11} className="shrink-0 text-zinc-500" />
            </button>

            {switcherOpen && (
              <div className="absolute left-0 top-full z-40 mt-1 w-80 rounded-lg border border-white/15 bg-[#191919] p-1.5 shadow-2xl">
                <div className="mb-1 flex items-center justify-between px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wide text-zinc-500">
                  <span>Thread Plans ({plans.length})</span>
                  <button
                    type="button"
                    onClick={() => {
                      setSwitcherOpen(false);
                      createBlankPlan();
                    }}
                    className="flex items-center gap-0.5 text-sky-400 hover:text-sky-300"
                  >
                    <Plus size={11} /> New
                  </button>
                </div>
                {plans.length === 0 ? (
                  <div className="px-2 py-2 text-xs text-zinc-500">
                    No plans saved in this thread.
                  </div>
                ) : (
                  <div className="max-h-60 space-y-1 overflow-y-auto">
                    {plans.map((p) => {
                      const d = (p.todos ?? []).filter(
                        (t) => t.status === "completed",
                      ).length;
                      const tot = (p.todos ?? []).length;
                      const active = selected?.id === p.id;
                      return (
                        <div
                          key={p.id}
                          data-testid={`plan-list-item-${p.id}`}
                          onClick={() => {
                            setSelectedId(p.id);
                            setSwitcherOpen(false);
                          }}
                          className={`group flex cursor-pointer items-center gap-2 rounded-md px-2 py-1.5 text-xs ${
                            active
                              ? "bg-sky-500/15 text-white"
                              : "text-zinc-300 hover:bg-white/5"
                          }`}
                        >
                          <div className="min-w-0 flex-1">
                            <div className="truncate font-medium">
                              {p.title}
                            </div>
                            <div className="flex items-center gap-1.5 text-[10px] text-zinc-500">
                              <span>{p.status}</span>
                              {tot > 0 && (
                                <span className="font-mono">
                                  · {d}/{tot}
                                </span>
                              )}
                              <span className="truncate font-mono">
                                · {p.slug}.plan.md
                              </span>
                            </div>
                          </div>
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation();
                              removePlan(p);
                            }}
                            className="rounded p-1 text-zinc-500 opacity-0 hover:text-red-300 group-hover:opacity-100"
                            title="Delete plan"
                          >
                            <Trash2 size={11} />
                          </button>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            )}
          </div>

          <button
            type="button"
            onClick={createBlankPlan}
            className={btn}
            title="Create new .plan.md"
            data-testid="new-plan-btn"
          >
            <Plus size={12} /> New
          </button>
          <button
            type="button"
            onClick={onRefresh}
            className="rounded p-1.5 text-zinc-400 hover:bg-white/10 hover:text-white"
            title="Refresh plans"
          >
            <RefreshCw size={12} className={loading ? "animate-spin" : ""} />
          </button>

          {selected && (
            <div className="ml-auto flex items-center gap-1.5">
              <button
                type="button"
                className={btn}
                onClick={async () => {
                  await navigator.clipboard.writeText(selected.filePath);
                  setCopiedPath(true);
                  setTimeout(() => setCopiedPath(false), 1500);
                }}
                title={selected.filePath}
              >
                {copiedPath ? (
                  <>
                    <Check size={11} className="text-emerald-400" /> Copied
                  </>
                ) : (
                  <>
                    <ClipboardCopy size={11} />{" "}
                    <span className="hidden font-mono sm:inline">
                      {selected.slug}.plan.md
                    </span>
                  </>
                )}
              </button>
              <button
                type="button"
                className={btn}
                onClick={() => {
                  if (editing) saveEdits();
                  else setEditing(true);
                }}
                title="Edit plan markdown & goals"
              >
                <Pencil size={11} /> {editing ? "Save" : "Edit"}
              </button>
              {editing && (
                <button
                  type="button"
                  className={btn}
                  onClick={() => setEditing(false)}
                >
                  Cancel
                </button>
              )}
              <button
                type="button"
                onClick={() => removePlan(selected)}
                className="rounded p-1.5 text-zinc-500 hover:bg-white/10 hover:text-red-300"
                title="Delete plan"
              >
                <Trash2 size={12} />
              </button>
            </div>
          )}
        </div>

        {/* Row 2: Model / Thinking / Worktree / Implement CTA */}
        {selected && (
          <div className="mt-2 flex flex-wrap items-center gap-1.5 border-t border-white/5 pt-2">
            <AgentPicker
              ov={ov}
              members={roomMembers}
              value={execAgent}
              direction="down"
              onChange={(a) => {
                const bot = ov.bots?.find((b) => b.id === a);
                const nextModel = bot?.primaryModel ?? "";
                const nextEffort = bot?.primaryEffort ?? "";
                const nextMode =
                  bot && !bot.canEdit ? "review" : execMode;
                setExecAgent(a);
                setExecModel(nextModel);
                setExecEffort(nextEffort);
                if (nextMode !== execMode) setExecMode(nextMode);
                persistExecConfig({
                  agent: a,
                  model: nextModel || null,
                  reasoningEffort: nextEffort || null,
                  params: {
                    ...(selected.params ?? {}),
                    useWorktree: nextMode === "worktree",
                    mode: nextMode,
                  },
                });
              }}
              prefix="Run"
            />
            <ModelPicker
              agent={execAgent}
              info={activeModels}
              value={execModel}
              effort={execEffort}
              loading={false}
              direction="down"
              onChange={(m) => {
                const matched = activeModels?.models?.find(
                  (x) =>
                    x.id === m ||
                    x.reasoningLevels?.some((l) => l.modelId === m),
                );
                const lvl = matched?.reasoningLevels?.find(
                  (l) => l.modelId === m,
                );
                const nextModel = matched?.id ?? m;
                const nextEffort =
                  lvl?.id ?? matched?.defaultReasoningLevel ?? "";
                setExecModel(nextModel);
                setExecEffort(nextEffort);
                persistExecConfig({
                  model: nextModel || null,
                  reasoningEffort: nextEffort || null,
                });
              }}
              onEffortChange={(effId) => {
                setExecEffort(effId);
                persistExecConfig({ reasoningEffort: effId || null });
              }}
              onRefresh={() => onLoadModels(execAgent, true)}
              onCustom={async () => {
                const custom = await promptText({
                  title: `Custom model for ${execAgent}`,
                  message:
                    "Enter exact model ID (e.g. gemini-2.5-pro, gpt-5.4, deepseek-reasoner):",
                  placeholder: activeModels?.defaultModel ?? "model-id",
                  confirm: "Use model",
                });
                if (custom?.trim()) {
                  setExecModel(custom.trim());
                  persistExecConfig({ model: custom.trim() });
                }
              }}
            />
            <div className="inline-flex items-center rounded-md border border-white/10 bg-black/30 p-0.5 text-[11px]">
              {(
                [
                  ["worktree", "Worktree", "Isolated git worktree (populates submodules)"],
                  ["inplace", "In-place", "Direct edits in room workspace"],
                  ["review", "Review", "Read-only plan review"],
                ] as const
              ).map(([m, label, title]) => {
                const execBot = ov.bots?.find((b) => b.id === execAgent);
                const roBot = Boolean(execBot && !execBot.canEdit);
                const disabled = (!hasGit || roBot) && m !== "review";
                const active = execMode === m;
                return (
                  <button
                    key={m}
                    type="button"
                    data-testid={`plan-exec-mode-${m}`}
                    disabled={disabled}
                    title={
                      roBot && m !== "review"
                        ? `${execBot?.name ?? execAgent} is locked read-only (Review only)`
                        : !hasGit && m !== "review"
                          ? "Attach a git workspace first"
                          : title
                    }
                    onClick={() => {
                      setExecMode(m);
                      persistExecConfig({
                        params: {
                          ...(selected.params ?? {}),
                          useWorktree: m === "worktree",
                          mode: m,
                        },
                      });
                    }}
                    className={`flex items-center gap-1 rounded px-2 py-0.5 transition ${
                      active
                        ? m === "worktree"
                          ? "bg-emerald-500/20 text-emerald-200"
                          : m === "inplace"
                            ? "bg-amber-500/20 text-amber-200"
                            : "bg-white/15 text-zinc-100"
                        : "text-zinc-400 hover:text-zinc-200"
                    } disabled:opacity-40`}
                  >
                    {m === "worktree" && <Shield size={10} />}
                    <span>{label}</span>
                  </button>
                );
              })}
            </div>

            {(() => {
              const activeSnap =
                snapshots?.find(
                  (s) => s.planId === selected.id && s.status === "active",
                ) ??
                snapshots?.find((s) => s.status === "active") ??
                null;
              const nChanges = activeSnap?.fileCount ?? diffFilesCount ?? 0;
              return (
                <>
                  {nChanges > 0 && onOpenChanges && (
                    <button
                      type="button"
                      data-testid="plan-review-changes-btn"
                      onClick={onOpenChanges}
                      className="flex items-center gap-1 rounded-md border border-sky-500/40 bg-sky-500/10 px-2 py-1 text-[11px] text-sky-200 hover:bg-sky-500/20"
                      title="Inspect and approve/reject run edits before committing"
                    >
                      <FileDiff size={11} /> Review {nChanges} changes
                    </button>
                  )}
                  {activeSnap && (
                    <button
                      type="button"
                      data-testid="plan-rewind-btn"
                      disabled={busy}
                      onClick={async () => {
                        const ok = await ask({
                          title: "Rewind Plan Run?",
                          message:
                            "Restore all files touched by this plan run back to the exact pre-run snapshot?",
                          confirm: "Rewind",
                          danger: true,
                        });
                        if (!ok) return;
                        setBusy(true);
                        setMsg(null);
                        try {
                          await api.rewindSnapshot(sessionId, activeSnap.id);
                          setMsg({
                            ok: true,
                            text: "Rewound run to pre-run snapshot.",
                          });
                          onRewound?.();
                        } catch (e) {
                          setMsg({ ok: false, text: String(e) });
                        } finally {
                          setBusy(false);
                        }
                      }}
                      className="flex items-center gap-1 rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-1 text-[11px] text-amber-200 hover:bg-amber-500/20 disabled:opacity-40"
                      title="Restore all files touched by this run back to pre-run state"
                    >
                      <RotateCcw size={11} /> Rewind
                    </button>
                  )}
                </>
              );
            })()}

            <button
              type="button"
              data-testid="implement-plan-btn"
              className={`${btnPrimary} ml-auto`}
              onClick={implementPlan}
              disabled={busy || pendingQuestionsCount > 0}
              title={
                pendingQuestionsCount > 0
                  ? `Resolve ${pendingQuestionsCount} open question(s) first`
                  : "Execute plan"
              }
            >
              <Play size={11} />{" "}
              {pendingQuestionsCount > 0
                ? `Resolve ${pendingQuestionsCount} Qs`
                : selected.status === "executing"
                  ? "Re-run Plan"
                  : "Implement"}
            </button>
          </div>
        )}

        {msg && (
          <div
            className={`mt-1.5 text-[11px] ${
              msg.ok ? "text-emerald-300" : "text-red-300"
            }`}
          >
            {msg.text}
          </div>
        )}
      </div>

      {/* Main Scrollable Document: Title + Overview + Plan Markdown + Compact Bottom Goals & Todos */}
      {!selected ? (
        <div className="flex flex-1 items-center justify-center p-8 text-center text-sm text-zinc-500">
          No plans in this thread yet. Toggle{" "}
          <span className="mx-1 font-semibold text-zinc-300">Plan Mode</span> in
          the composer and ask Gemini, ChatGPT, Cursor, or Claude to draft one —
          or click <span className="mx-1 font-mono">+ New</span> above.
        </div>
      ) : (
        <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4 space-y-4">
          {selected.questions?.length > 0 && (
            <PlanQuestionsCard
              plan={selected}
              onUpdated={() => onRefresh()}
            />
          )}
          {editing ? (
            <div className="space-y-2.5">
              <input
                value={draftTitle}
                onChange={(e) => setDraftTitle(e.target.value)}
                className="w-full select-text rounded-md border border-white/15 bg-black/40 px-3 py-1.5 font-display text-base font-semibold text-zinc-100 outline-none"
              />
              <input
                value={draftOverview}
                onChange={(e) => setDraftOverview(e.target.value)}
                placeholder="1-2 sentence overview…"
                className="w-full select-text rounded-md border border-white/10 bg-black/40 px-3 py-1.5 text-xs text-zinc-300 outline-none"
              />
              <textarea
                value={draftBody}
                onChange={(e) => setDraftBody(e.target.value)}
                rows={16}
                className="w-full select-text rounded-lg border border-white/15 bg-black/40 p-3 font-mono text-xs leading-relaxed text-zinc-200 outline-none focus:border-white/30"
              />
            </div>
          ) : (
            <div className="space-y-2">
              {selected.overview && (
                <p className="rounded-lg border border-white/10 bg-white/[0.03] px-3.5 py-2 text-xs text-zinc-300">
                  {selected.overview}
                </p>
              )}
              <div className="rounded-lg border border-white/10 bg-black/25 px-4 py-3">
                <Markdown text={selected.bodyMd} />
              </div>
            </div>
          )}

          {/* Bottom Goals & Todos (compact, clean checklist) */}
          <div
            data-testid="plan-goals-and-todos"
            className="space-y-3 rounded-lg border border-white/10 bg-[#131313] p-3.5"
          >
            {(editing || (selected.goals ?? []).length > 0) && (
              <div>
                <div className="mb-1.5 flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wide text-zinc-400">
                  <Target size={12} className="text-emerald-400" />
                  Goals
                </div>
                {editing ? (
                  <textarea
                    value={draftGoalsText}
                    onChange={(e) => setDraftGoalsText(e.target.value)}
                    rows={3}
                    placeholder="One goal per line…"
                    className="w-full select-text rounded border border-white/10 bg-black/40 p-2 text-xs text-zinc-200 outline-none"
                  />
                ) : (
                  <ul className="space-y-1 text-xs text-zinc-300">
                    {selected.goals.map((g, i) => (
                      <li key={i} className="flex items-start gap-2">
                        <span className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-400" />
                        <span>{g}</span>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            )}

            <div
              className={
                editing || (selected.goals ?? []).length > 0
                  ? "border-t border-white/10 pt-2.5"
                  : ""
              }
            >
              <div className="mb-2 flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wide text-zinc-400">
                <ListChecks size={12} className="text-sky-400" />
                Todos ({doneCount}/{totalTodos})
              </div>
              <div className="divide-y divide-white/5 rounded-md border border-white/10 bg-black/25">
                {(selected.todos ?? []).map((td) => {
                  const done = td.status === "completed";
                  const active = td.status === "in_progress";
                  return (
                    <button
                      key={td.id}
                      type="button"
                      data-testid={`plan-todo-${td.id}`}
                      onClick={() => toggleTodo(td)}
                      className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left text-xs transition hover:bg-white/[0.04]"
                    >
                      {done ? (
                        <CheckCircle2
                          size={13}
                          className="shrink-0 text-emerald-400"
                        />
                      ) : active ? (
                        <Circle
                          size={13}
                          className="shrink-0 text-amber-400"
                        />
                      ) : (
                        <Circle size={13} className="shrink-0 text-zinc-500" />
                      )}
                      <span
                        className={`flex-1 ${
                          done
                            ? "text-zinc-500 line-through"
                            : "text-zinc-200"
                        }`}
                      >
                        {td.content}
                      </span>
                      {td.status !== "pending" && (
                        <Badge
                          tone={
                            done ? "green" : active ? "amber" : "red"
                          }
                        >
                          {td.status}
                        </Badge>
                      )}
                    </button>
                  );
                })}
              </div>
              <div className="mt-2 flex items-center gap-1.5">
                <input
                  value={newTodoText}
                  onChange={(e) => setNewTodoText(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") addTodo();
                  }}
                  placeholder="Add todo step…"
                  className="flex-1 select-text rounded-md border border-white/10 bg-black/40 px-2.5 py-1 text-xs text-zinc-200 outline-none placeholder:text-zinc-600 focus:border-white/25"
                />
                <button type="button" className={btn} onClick={addTodo}>
                  <Plus size={12} /> Add
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
