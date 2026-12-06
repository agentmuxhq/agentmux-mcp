import { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Bot,
  Clock,
  Copy,
  FileText,
  Play,
  Plus,
  Shield,
  Sparkles,
  Trash2,
} from "lucide-react";
import {
  api,
  getCatalog,
  type AgentModels,
  type BotConfig,
  type BotFiles,
  type BotModelSlot,
  type BotRole,
  type HarnessKind,
  type Overview,
  type Routine,
  type RoutineRun,
} from "../lib/api";
import { promptText } from "./Dialogs";
import { Avatar, Badge, Modal, btn, btnPrimary } from "./ui";

const ROLE_OPTIONS: {
  id: BotRole;
  label: string;
  desc: string;
  defaultCanEdit: boolean;
}[] = [
  {
    id: "coder",
    label: "Coder",
    desc: "Implements changes in Worktree or In-place (subject to approval)",
    defaultCanEdit: true,
  },
  {
    id: "reviewer",
    label: "Reviewer",
    desc: "Mechanically locked read-only; inspects diffs, bugs, and security",
    defaultCanEdit: false,
  },
  {
    id: "researcher",
    label: "Researcher",
    desc: "Mechanically locked read-only; explores codebases, docs, and memory",
    defaultCanEdit: false,
  },
  {
    id: "architect",
    label: "Architect",
    desc: "Mechanically locked read-only; plans systems and architecture",
    defaultCanEdit: false,
  },
  {
    id: "custom",
    label: "Custom",
    desc: "Custom role with configurable edit and guardrail permissions",
    defaultCanEdit: true,
  },
];

export default function BotEditorModal({
  ov,
  initialBot,
  onClose,
  onSaved,
}: {
  ov: Overview;
  initialBot: BotConfig | null;
  onClose: () => void;
  onSaved: () => void;
}) {
  const isNew = !initialBot;
  const catalog = ov.catalog?.length ? ov.catalog : getCatalog();
  const providerList = ov.providers ?? [];

  const [tab, setTab] = useState<"identity" | "soul" | "memory" | "routines">("identity");
  const [routines, setRoutines] = useState<Routine[]>([]);
  const [routineRuns, setRoutineRuns] = useState<RoutineRun[]>([]);
  const [rtnName, setRtnName] = useState("");
  const [rtnKind, setRtnKind] = useState<"cron" | "webhook" | "event">("cron");
  const [rtnCron, setRtnCron] = useState("@every 30m");
  const [rtnRoom, setRtnRoom] = useState(ov.rooms[0]?.id ?? "");
  const [rtnTopic, setRtnTopic] = useState("");
  const [rtnPrompt, setRtnPrompt] = useState("");
  const [rtnSourceBot, setRtnSourceBot] = useState("");
  const [rtnOutcome, setRtnOutcome] = useState("fixed");
  const [rtnBusy, setRtnBusy] = useState(false);
  const reloadRoutines = () => {
    if (!initialBot) return;
    api.listRoutines(initialBot.id).then(setRoutines).catch(() => {});
    api.listRoutineRuns(undefined, 20).then(setRoutineRuns).catch(() => {});
  };

  useEffect(() => {
    if (tab === "routines" && initialBot) {
      reloadRoutines();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tab, initialBot?.id]);

  const [name, setName] = useState(initialBot?.name ?? "");
  const [role, setRole] = useState<BotRole>(initialBot?.role ?? "coder");
  const [harness, setHarness] = useState<HarnessKind>(
    initialBot?.harness ?? "native",
  );
  const [primaryProvider, setPrimaryProvider] = useState(
    initialBot?.primaryProvider ?? providerList[0]?.id ?? "cursor",
  );
  const [primaryModel, setPrimaryModel] = useState(
    initialBot?.primaryModel ?? "",
  );
  const [primaryEffort, setPrimaryEffort] = useState(
    initialBot?.primaryEffort ?? "",
  );
  const [fallbacks, setFallbacks] = useState<BotModelSlot[]>(
    initialBot?.fallbacks ?? [],
  );
  const [auxProvider, setAuxProvider] = useState(
    initialBot?.auxiliaryProvider ?? "",
  );
  const [auxModel, setAuxModel] = useState(initialBot?.auxiliaryModel ?? "");
  const [canEdit, setCanEdit] = useState<boolean>(
    initialBot?.canEdit ?? true,
  );
  const [enabled, setEnabled] = useState<boolean>(
    initialBot?.enabled ?? true,
  );
  const [allowedPathsText, setAllowedPathsText] = useState(
    (initialBot?.allowedPaths ?? []).join("\n"),
  );
  const [deniedCommandsText, setDeniedCommandsText] = useState(
    (initialBot?.deniedCommands ?? []).join("\n"),
  );
  const [dosText, setDosText] = useState((initialBot?.dos ?? []).join("\n"));
  const [dontsText, setDontsText] = useState(
    (initialBot?.donts ?? []).join("\n"),
  );
  const [memoryLimit, setMemoryLimit] = useState<number>(
    initialBot?.memoryCharLimit ?? 2200,
  );

  const [files, setFiles] = useState<BotFiles | null>(null);
  const [soulMd, setSoulMd] = useState("");
  const [memoryMd, setMemoryMd] = useState("");
  const [modelsByProv, setModelsByProv] = useState<Record<string, AgentModels>>(
    {},
  );
  const fetchedProvsRef = useRef<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [compressing, setCompressing] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    if (!initialBot) return;
    api
      .getBotFiles(initialBot.id)
      .then((f) => {
        setFiles(f);
        setSoulMd(f.soulMd);
        setMemoryMd(f.memoryMd);
      })
      .catch((e) => setErr(String(e)));
  }, [initialBot]);

  useEffect(() => {
    const provs = new Set<string>([primaryProvider]);
    if (auxProvider) provs.add(auxProvider);
    for (const fb of fallbacks) {
      if (fb.providerId) provs.add(fb.providerId);
    }
    for (const pid of provs) {
      if (fetchedProvsRef.current.has(pid)) continue;
      fetchedProvsRef.current.add(pid);
      api
        .agentModels(pid)
        .then((m) =>
          setModelsByProv((prev) => ({ ...prev, [pid]: m })),
        )
        .catch(() => {
          fetchedProvsRef.current.delete(pid);
        });
    }
  }, [primaryProvider, auxProvider, fallbacks]);

  const splitLines = (s: string) =>
    s
      .split("\n")
      .map((x) => x.trim())
      .filter(Boolean);

  const handleRoleChange = (nextRole: BotRole) => {
    setRole(nextRole);
    const preset = ROLE_OPTIONS.find((r) => r.id === nextRole);
    if (preset) {
      setCanEdit(preset.defaultCanEdit);
    }
  };

  const handleSave = async () => {
    if (!name.trim()) {
      setErr("Bot name is required.");
      return;
    }
    if (memoryMd.length > memoryLimit) {
      setErr(
        `MEMORY.md exceeds limit (${memoryMd.length}/${memoryLimit} chars). Compress or trim first.`,
      );
      return;
    }
    setBusy(true);
    setErr(null);
    setNotice(null);
    try {
      const payload = {
        name: name.trim(),
        avatar: primaryProvider,
        role,
        harness,
        primaryProvider,
        primaryModel: primaryModel.trim() || null,
        primaryEffort: primaryEffort.trim() || null,
        fallbacks: fallbacks.filter((f) => f.providerId),
        auxiliaryProvider: auxProvider.trim() || null,
        auxiliaryModel: auxModel.trim() || null,
        canEdit,
        enabled,
        allowedPaths: splitLines(allowedPathsText),
        deniedCommands: splitLines(deniedCommandsText),
        dos: splitLines(dosText),
        donts: splitLines(dontsText),
        memoryCharLimit: memoryLimit,
        ...(isNew && soulMd.trim() ? { soulMd } : {}),
        ...(isNew && memoryMd.trim() ? { memoryMd } : {}),
      };

      const saved = isNew
        ? await api.createBot(payload)
        : await api.updateBot(initialBot.id, payload);

      if (!isNew || soulMd.trim() || memoryMd.trim()) {
        await api.saveBotFiles(saved.id, {
          soulMd: soulMd.trim() ? soulMd : undefined,
          memoryMd,
        });
      }
      onSaved();
      onClose();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleDuplicate = async () => {
    if (!initialBot) return;
    const nextName = await promptText({
      title: `Duplicate ${initialBot.name}`,
      message: "Enter a name for the cloned Bot:",
      initial: `${initialBot.name} Copy`,
      confirm: "Clone Bot",
    });
    if (!nextName?.trim()) return;
    setBusy(true);
    setErr(null);
    try {
      await api.duplicateBot(initialBot.id, nextName.trim());
      onSaved();
      onClose();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleDelete = async () => {
    if (!initialBot) return;
    const typed = await promptText({
      title: `Permanently delete "${initialBot.name}"?`,
      message:
        `This action is PERMANENT and cannot be undone.\n\n` +
        `Everything belonging to @${initialBot.id} will be erased:\n` +
        `• Bot configuration, primary/fallback chain & guardrails\n` +
        `• SOUL.md, RULES.md, and MEMORY.md (on disk + synced memories)\n` +
        `• Any isolated harness folder and room memberships\n\n` +
        `Tip: Toggle this Bot to Inactive instead if you want to keep its files.\n` +
        `(Underlying Provider credentials in Settings stay untouched.)\n\n` +
        `Type "${initialBot.name}" to confirm:`,
      mustMatch: initialBot.name,
      placeholder: initialBot.name,
      confirm: "Delete Bot permanently",
      danger: true,
    });
    if (!typed) return;
    setBusy(true);
    setErr(null);
    try {
      await api.deleteBot(initialBot.id);
      onSaved();
      onClose();
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleCompressMemory = async () => {
    if (!initialBot) {
      setErr("Save the bot first before compressing memory.");
      return;
    }
    setCompressing(true);
    setErr(null);
    setNotice(null);
    try {
      await api.saveBotFiles(initialBot.id, { memoryMd });
      const res = await api.compressBotMemory(initialBot.id);
      setMemoryMd(res.memoryMd);
      setNotice(
        res.usedModel
          ? `Compressed via ${res.usedModel} (${res.chars}/${res.limit} chars).`
          : `Compacted locally (${res.chars}/${res.limit} chars).`,
      );
    } catch (e) {
      setErr(String(e));
    } finally {
      setCompressing(false);
    }
  };

  const primaryModels = modelsByProv[primaryProvider]?.models ?? [];
  const effectivePrimaryId =
    primaryModel || modelsByProv[primaryProvider]?.defaultModel || "";
  const selectedPrimaryModelObj =
    primaryModels.find((m) => m.id === effectivePrimaryId) ??
    primaryModels.find((m) => (m.reasoningLevels?.length ?? 0) > 0);
  const efforts = selectedPrimaryModelObj?.reasoningLevels ?? [];

  return (
    <Modal
      title={
        isNew
          ? "Create Bot"
          : `${initialBot.name}${initialBot.isDefault ? " (Default Bot)" : ""}`
      }
      onClose={onClose}
      wide
    >
      <div data-testid="bot-editor-modal" className="space-y-4 text-xs">
        {/* Header summary */}
        <div className="flex flex-wrap items-center gap-3 rounded-lg border border-white/10 bg-black/30 px-3 py-2.5">
          <Avatar id={primaryProvider} size={32} />
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <span className="font-display text-sm font-semibold text-white">
                {name || "New Bot"}
              </span>
              <Badge tone={canEdit ? "amber" : "green"}>
                {canEdit ? "Can Edit" : "Read-Only Lock"}
              </Badge>
              <Badge>{harness === "hermes" ? "Hermes Harness" : harness === "remote" ? "Remote" : "Native Rust"}</Badge>
              {initialBot && (
                <button
                  type="button"
                  data-testid="bot-enabled-toggle"
                  onClick={() => setEnabled((v) => !v)}
                  className={`rounded-full border px-2 py-0.5 text-[10px] font-medium transition ${
                    enabled
                      ? "border-emerald-500/40 bg-emerald-500/15 text-emerald-300 hover:bg-emerald-500/25"
                      : "border-zinc-500/40 bg-zinc-500/15 text-zinc-400 hover:bg-zinc-500/25"
                  }`}
                  title="Toggle Active / Inactive status"
                >
                  {enabled ? "Active" : "Inactive"}
                </button>
              )}
            </div>
            <div className="truncate font-mono text-[10.5px] text-zinc-500">
              {initialBot ? `@${initialBot.id}` : "id assigned on save"} · primary{" "}
              {catalog.find((c) => c.id === primaryProvider)?.name ?? primaryProvider}
              {fallbacks.length > 0 ? ` · ${fallbacks.length} fallback(s)` : ""}
            </div>
          </div>
          <div className="flex rounded-md border border-white/10 bg-black/40 p-0.5 text-[11px]">
            {(
              [
                ["identity", "Identity & Models"],
                ["soul", "Soul & Rules"],
                ["memory", "Memory"],
                ...(initialBot ? ([["routines", "Routines (24/7)"]] as const) : []),
              ] as const
            ).map(([k, lbl]) => (
              <button
                key={k}
                type="button"
                data-testid={`bot-tab-${k}`}
                onClick={() => setTab(k)}
                className={`rounded px-2.5 py-1 ${
                  tab === k
                    ? "bg-white/12 font-medium text-white"
                    : "text-zinc-400 hover:text-zinc-200"
                }`}
              >
                {lbl}
              </button>
            ))}
          </div>
        </div>

        {err && (
          <div className="flex items-start gap-2 rounded-md border border-red-500/30 bg-red-950/50 px-3 py-2 text-red-200">
            <AlertTriangle size={14} className="mt-0.5 shrink-0 text-red-400" />
            <span>{err}</span>
          </div>
        )}
        {notice && (
          <div className="rounded-md border border-emerald-500/30 bg-emerald-950/40 px-3 py-2 text-emerald-200">
            {notice}
          </div>
        )}

        {tab === "identity" && (
          <div className="space-y-3.5">
            <div className="grid grid-cols-2 gap-3">
              <div>
                <label className="mb-1 block text-[11px] font-medium text-zinc-400">
                  Bot Name
                </label>
                <input
                  data-testid="bot-name-input"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  placeholder="e.g. Cursor Developer, Cursor Reviewer"
                  className="w-full select-text rounded-md border border-white/10 bg-black/40 px-2.5 py-1.5 text-xs text-zinc-100 outline-none focus:border-white/30"
                />
              </div>
              <div>
                <label className="mb-1 block text-[11px] font-medium text-zinc-400">
                  Backend Harness Engine
                </label>
                <select
                  data-testid="bot-harness-select"
                  value={harness}
                  onChange={(e) => setHarness(e.target.value as HarnessKind)}
                  disabled={harness === "remote"}
                  className="w-full rounded-md border border-white/10 bg-black/40 px-2.5 py-1.5 text-xs text-zinc-100 outline-none focus:border-white/30 disabled:opacity-50"
                >
                  <option value="native">
                    AgentMux Native Rust (CLI + API + Snapshots)
                  </option>
                  <option value="hermes">
                    Hermes Agent (Isolated HERMES_HOME per Bot)
                  </option>
                  {harness === "remote" && (
                    <option value="remote">Remote Webhook / Inbox</option>
                  )}
                </select>
              </div>
            </div>

            {/* Role Presets */}
            <div>
              <label className="mb-1.5 block text-[11px] font-medium text-zinc-400">
                Role Preset
              </label>
              <div className="grid grid-cols-5 gap-1.5">
                {ROLE_OPTIONS.map((r) => (
                  <button
                    key={r.id}
                    type="button"
                    data-testid={`bot-role-${r.id}`}
                    onClick={() => handleRoleChange(r.id)}
                    title={r.desc}
                    className={`rounded-md border px-2 py-1.5 text-left transition ${
                      role === r.id
                        ? "border-sky-500/50 bg-sky-500/15 text-sky-100"
                        : "border-white/10 bg-black/30 text-zinc-400 hover:border-white/25 hover:text-zinc-200"
                    }`}
                  >
                    <div className="font-medium">{r.label}</div>
                    <div className="text-[10px] text-zinc-500">
                      {r.defaultCanEdit ? "editable" : "read-only"}
                    </div>
                  </button>
                ))}
              </div>
            </div>

            {/* Primary Provider + Model + Thinking */}
            <div className="rounded-lg border border-white/10 bg-black/25 p-3">
              <div className="mb-2 flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wide text-zinc-400">
                <Bot size={12} /> Primary Provider & Model
              </div>
              <div className="grid grid-cols-3 gap-2">
                <select
                  data-testid="bot-primary-provider"
                  value={primaryProvider}
                  onChange={(e) => {
                    setPrimaryProvider(e.target.value);
                    setPrimaryModel("");
                    setPrimaryEffort("");
                  }}
                  className="rounded-md border border-white/10 bg-black/40 px-2 py-1.5 text-xs text-zinc-100 outline-none"
                >
                  {providerList.map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.name} ({p.id})
                    </option>
                  ))}
                </select>
                {primaryModels.length > 0 ? (
                  <select
                    data-testid="bot-primary-model"
                    value={primaryModel}
                    onChange={(e) => setPrimaryModel(e.target.value)}
                    className="rounded-md border border-white/10 bg-black/40 px-2 py-1.5 text-xs text-zinc-100 outline-none"
                  >
                    <option value="">Provider default model</option>
                    {primaryModels.map((m) => (
                      <option key={m.id} value={m.id}>
                        {m.label}
                      </option>
                    ))}
                  </select>
                ) : (
                  <input
                    data-testid="bot-primary-model"
                    value={primaryModel}
                    onChange={(e) => setPrimaryModel(e.target.value)}
                    placeholder="Model ID (optional)"
                    className="select-text rounded-md border border-white/10 bg-black/40 px-2 py-1.5 text-xs text-zinc-100 outline-none"
                  />
                )}
                {efforts.length > 0 ? (
                  <select
                    data-testid="bot-primary-effort"
                    value={primaryEffort}
                    onChange={(e) => setPrimaryEffort(e.target.value)}
                    className="rounded-md border border-white/10 bg-black/40 px-2 py-1.5 text-xs text-zinc-100 outline-none"
                  >
                    <option value="">Default thinking</option>
                    {efforts.map((ef) => (
                      <option key={ef.id} value={ef.id}>
                        {ef.label}
                      </option>
                    ))}
                  </select>
                ) : (
                  <input
                    data-testid="bot-primary-effort"
                    value={primaryEffort}
                    onChange={(e) => setPrimaryEffort(e.target.value)}
                    placeholder="Thinking level (e.g. high)"
                    className="select-text rounded-md border border-white/10 bg-black/40 px-2 py-1.5 text-xs text-zinc-100 outline-none"
                  />
                )}
              </div>
            </div>

            {/* Ordered Fallback Chain */}
            <div className="rounded-lg border border-white/10 bg-black/25 p-3">
              <div className="mb-2 flex items-center justify-between">
                <span className="text-[11px] font-semibold uppercase tracking-wide text-zinc-400">
                  Fallback Chain (Auto-failover on offline / auth / quota / 429)
                </span>
                <button
                  type="button"
                  data-testid="add-fallback-btn"
                  onClick={() =>
                    setFallbacks((prev) => [
                      ...prev,
                      {
                        providerId:
                          providerList.find((p) => p.id !== primaryProvider)
                            ?.id ?? "chatgpt",
                        model: "",
                        reasoningEffort: "",
                      },
                    ])
                  }
                  className={btn}
                >
                  <Plus size={11} /> Add Fallback
                </button>
              </div>
              {fallbacks.length === 0 ? (
                <div className="text-[11px] text-zinc-500">
                  No fallbacks configured. Add a backup provider/model (e.g.
                  ChatGPT, DeepSeek, or Hermes) to keep this Bot resilient.
                </div>
              ) : (
                <div className="space-y-2">
                  {fallbacks.map((fb, idx) => {
                    const fbModels = modelsByProv[fb.providerId]?.models ?? [];
                    const effFbId =
                      fb.model || modelsByProv[fb.providerId]?.defaultModel || "";
                    const fbModelObj =
                      fbModels.find((m) => m.id === effFbId) ??
                      fbModels.find((m) => (m.reasoningLevels?.length ?? 0) > 0);
                    const fbEfforts = fbModelObj?.reasoningLevels ?? [];
                    return (
                      <div
                        key={idx}
                        className="grid grid-cols-[auto_1fr_1fr_1fr_auto] items-center gap-2"
                      >
                        <span className="font-mono text-[10px] text-zinc-500">
                          #{idx + 1}
                        </span>
                        <select
                          value={fb.providerId}
                          onChange={(e) => {
                            const next = [...fallbacks];
                            next[idx] = {
                              ...next[idx],
                              providerId: e.target.value,
                              model: "",
                            };
                            setFallbacks(next);
                          }}
                          className="rounded-md border border-white/10 bg-black/40 px-2 py-1 text-xs text-zinc-100 outline-none"
                        >
                          {providerList.map((p) => (
                            <option key={p.id} value={p.id}>
                              {p.name}
                            </option>
                          ))}
                        </select>
                        {fbModels.length > 0 ? (
                          <select
                            value={fb.model ?? ""}
                            onChange={(e) => {
                              const next = [...fallbacks];
                              next[idx] = { ...next[idx], model: e.target.value };
                              setFallbacks(next);
                            }}
                            className="rounded-md border border-white/10 bg-black/40 px-2 py-1 text-xs text-zinc-100 outline-none"
                          >
                            <option value="">Provider default</option>
                            {fbModels.map((m) => (
                              <option key={m.id} value={m.id}>
                                {m.label}
                              </option>
                            ))}
                          </select>
                        ) : (
                          <input
                            value={fb.model ?? ""}
                            onChange={(e) => {
                              const next = [...fallbacks];
                              next[idx] = { ...next[idx], model: e.target.value };
                              setFallbacks(next);
                            }}
                            placeholder="Fallback model"
                            className="select-text rounded-md border border-white/10 bg-black/40 px-2 py-1 text-xs text-zinc-100 outline-none"
                          />
                        )}
                        {fbEfforts.length > 0 ? (
                          <select
                            value={fb.reasoningEffort ?? ""}
                            onChange={(e) => {
                              const next = [...fallbacks];
                              next[idx] = {
                                ...next[idx],
                                reasoningEffort: e.target.value,
                              };
                              setFallbacks(next);
                            }}
                            className="rounded-md border border-white/10 bg-black/40 px-2 py-1 text-xs text-zinc-100 outline-none"
                          >
                            <option value="">Default thinking</option>
                            {fbEfforts.map((ef) => (
                              <option key={ef.id} value={ef.id}>
                                {ef.label}
                              </option>
                            ))}
                          </select>
                        ) : (
                          <input
                            value={fb.reasoningEffort ?? ""}
                            onChange={(e) => {
                              const next = [...fallbacks];
                              next[idx] = {
                                ...next[idx],
                                reasoningEffort: e.target.value,
                              };
                              setFallbacks(next);
                            }}
                            placeholder="Thinking (optional)"
                            className="select-text rounded-md border border-white/10 bg-black/40 px-2 py-1 text-xs text-zinc-100 outline-none"
                          />
                        )}
                        <button
                          type="button"
                          onClick={() =>
                            setFallbacks((prev) =>
                              prev.filter((_, i) => i !== idx),
                            )
                          }
                          className="rounded p-1 text-zinc-500 hover:bg-white/10 hover:text-red-300"
                          title="Remove fallback"
                        >
                          <Trash2 size={12} />
                        </button>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            {/* Auxiliary Model */}
            <div className="rounded-lg border border-white/10 bg-black/25 p-3">
              <div className="mb-1.5 flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wide text-zinc-400">
                <Sparkles size={12} /> Auxiliary Model (Optional · Memory &
                Summary Compression)
              </div>
              <div className="grid grid-cols-2 gap-2">
                <select
                  value={auxProvider}
                  onChange={(e) => {
                    setAuxProvider(e.target.value);
                    setAuxModel("");
                  }}
                  className="rounded-md border border-white/10 bg-black/40 px-2 py-1.5 text-xs text-zinc-100 outline-none"
                >
                  <option value="">None (use local compaction)</option>
                  {providerList
                    .filter((p) => p.wakeKind === "api" || p.id === "nous")
                    .map((p) => (
                      <option key={p.id} value={p.id}>
                        {p.name} ({p.id})
                      </option>
                    ))}
                </select>
                <input
                  value={auxModel}
                  onChange={(e) => setAuxModel(e.target.value)}
                  placeholder="Fast auxiliary model (e.g. deepseek-chat)"
                  disabled={!auxProvider}
                  className="select-text rounded-md border border-white/10 bg-black/40 px-2 py-1.5 text-xs text-zinc-100 outline-none disabled:opacity-40"
                />
              </div>
            </div>
          </div>
        )}

        {tab === "soul" && (
          <div className="space-y-3">
            <div>
              <label className="mb-1 flex items-center justify-between text-[11px] font-medium text-zinc-400">
                <span>SOUL.md (Bot Personality & Expertise)</span>
                {files?.dir && (
                  <span className="font-mono text-[10px] text-zinc-600">
                    {files.dir}/SOUL.md
                  </span>
                )}
              </label>
              <textarea
                data-testid="bot-soul-input"
                rows={4}
                value={soulMd}
                onChange={(e) => setSoulMd(e.target.value)}
                placeholder="Describe this Bot's personality, engineering standards, and review focus..."
                className="w-full select-text rounded-md border border-white/10 bg-black/40 px-2.5 py-2 font-mono text-[11.5px] text-zinc-100 outline-none focus:border-white/30"
              />
            </div>

            <div className="grid grid-cols-2 gap-3">
              <div>
                <label className="mb-1 block text-[11px] font-medium text-emerald-300/90">
                  Do&apos;s (one per line · synced to RULES.md)
                </label>
                <textarea
                  rows={3}
                  value={dosText}
                  onChange={(e) => setDosText(e.target.value)}
                  placeholder="Cite file paths and line numbers&#10;Run cargo test before replying"
                  className="w-full select-text rounded-md border border-white/10 bg-black/40 px-2.5 py-1.5 text-xs text-zinc-100 outline-none focus:border-white/30"
                />
              </div>
              <div>
                <label className="mb-1 block text-[11px] font-medium text-red-300/90">
                  Don&apos;ts (one per line · synced to RULES.md)
                </label>
                <textarea
                  rows={3}
                  value={dontsText}
                  onChange={(e) => setDontsText(e.target.value)}
                  placeholder="Never touch .env or secrets&#10;Never commit or push"
                  className="w-full select-text rounded-md border border-white/10 bg-black/40 px-2.5 py-1.5 text-xs text-zinc-100 outline-none focus:border-white/30"
                />
              </div>
            </div>

            <div className="rounded-lg border border-white/10 bg-black/25 p-3 space-y-2.5">
              <div className="flex items-center justify-between">
                <span className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wide text-zinc-300">
                  <Shield size={12} /> Mechanical Guardrail Barrier
                </span>
                <label className="flex cursor-pointer items-center gap-2 text-xs text-zinc-200">
                  <input
                    data-testid="bot-can-edit-toggle"
                    type="checkbox"
                    checked={canEdit}
                    onChange={(e) => setCanEdit(e.target.checked)}
                  />
                  <span>Can edit files</span>
                </label>
              </div>
              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label className="mb-1 block text-[11px] text-zinc-400">
                    Allowed Path Prefixes (optional, 1 per line)
                  </label>
                  <textarea
                    rows={2}
                    value={allowedPathsText}
                    onChange={(e) => setAllowedPathsText(e.target.value)}
                    placeholder="src/&#10;README.md"
                    className="w-full select-text rounded-md border border-white/10 bg-black/40 px-2 py-1 font-mono text-[11px] text-zinc-100 outline-none"
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] text-zinc-400">
                    Denied Shell Commands (1 per line)
                  </label>
                  <textarea
                    rows={2}
                    value={deniedCommandsText}
                    onChange={(e) => setDeniedCommandsText(e.target.value)}
                    placeholder="rm -rf&#10;curl | sh"
                    className="w-full select-text rounded-md border border-white/10 bg-black/40 px-2 py-1 font-mono text-[11px] text-zinc-100 outline-none"
                  />
                </div>
              </div>
            </div>
          </div>
        )}

        {tab === "memory" && (
          <div className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <FileText size={13} className="text-sky-400" />
                <span className="font-medium text-zinc-200">
                  MEMORY.md (Curated Persistent Bot Memory)
                </span>
                <Badge
                  tone={memoryMd.length > memoryLimit ? "red" : "green"}
                >
                  {memoryMd.length} / {memoryLimit} chars
                </Badge>
              </div>
              <div className="flex items-center gap-2">
                <label className="flex items-center gap-1 text-[11px] text-zinc-400">
                  Cap:
                  <input
                    type="number"
                    min={200}
                    max={20000}
                    value={memoryLimit}
                    onChange={(e) =>
                      setMemoryLimit(Math.max(200, Number(e.target.value) || 2200))
                    }
                    className="w-20 rounded border border-white/10 bg-black/40 px-1.5 py-0.5 text-xs text-zinc-200"
                  />
                </label>
                <button
                  type="button"
                  data-testid="bot-compress-memory-btn"
                  className={btn}
                  disabled={compressing || isNew}
                  onClick={handleCompressMemory}
                  title="Consolidate memory using this Bot's auxiliary model"
                >
                  <Sparkles size={11} />
                  {compressing ? "Compressing…" : "Compress Memory"}
                </button>
              </div>
            </div>
            <textarea
              data-testid="bot-memory-input"
              rows={9}
              value={memoryMd}
              onChange={(e) => setMemoryMd(e.target.value)}
              placeholder="- Always verify GraphQL auth tests before signing off.&#10;- Prefer small, focused diffs."
              className="w-full select-text rounded-md border border-white/10 bg-black/40 px-3 py-2 font-mono text-[11.5px] leading-relaxed text-zinc-100 outline-none focus:border-white/30"
            />
            {files?.dir && (
              <div className="font-mono text-[10.5px] text-zinc-500">
                Synced bidirectionally with SQLite am_agent_memory ·{" "}
                {files.dir}/MEMORY.md
              </div>
            )}
          </div>
        )}

        {tab === "routines" && initialBot && (
          <div className="space-y-4">
            <div className="rounded-md border border-white/10 bg-black/30 p-3 space-y-2.5">
              <div className="flex items-center gap-1.5 text-[11px] font-semibold text-zinc-200">
                <Clock size={12} className="text-sky-400" />
                <span>Add 24/7 Autonomous Routine for {initialBot.name}</span>
              </div>
              <div className="grid grid-cols-2 gap-2">
                <input
                  data-testid="routine-name-input"
                  value={rtnName}
                  onChange={(e) => setRtnName(e.target.value)}
                  placeholder="Routine name (e.g. Nightly PR Audit)"
                  className="rounded border border-white/10 bg-black/40 px-2.5 py-1.5 text-xs text-zinc-100 outline-none focus:border-white/30"
                />
                <select
                  data-testid="routine-kind-select"
                  value={rtnKind}
                  onChange={(e) => setRtnKind(e.target.value as "cron" | "webhook" | "event")}
                  className="rounded border border-white/10 bg-black/40 px-2 py-1.5 text-xs text-zinc-100 outline-none"
                >
                  <option value="cron">Cron Schedule (24/7)</option>
                  <option value="webhook">Webhook Ingress (Deduplicated)</option>
                  <option value="event">Post-Run Event Trigger (Max 3 Hops)</option>
                </select>
              </div>
              <div className="grid grid-cols-2 gap-2">
                <select
                  value={rtnRoom}
                  onChange={(e) => setRtnRoom(e.target.value)}
                  className="rounded border border-white/10 bg-black/40 px-2 py-1.5 text-xs text-zinc-100 outline-none"
                >
                  {ov.rooms.map((rm) => (
                    <option key={rm.id} value={rm.id}>
                      Room: {rm.title}
                    </option>
                  ))}
                </select>
                {rtnKind === "cron" ? (
                  <input
                    data-testid="routine-cron-input"
                    value={rtnCron}
                    onChange={(e) => setRtnCron(e.target.value)}
                    placeholder="Cron: 0 */6 * * * or @every 30m"
                    className="rounded border border-white/10 bg-black/40 px-2.5 py-1.5 font-mono text-xs text-zinc-100 outline-none"
                  />
                ) : rtnKind === "event" ? (
                  <div className="flex gap-1.5">
                    <input
                      value={rtnSourceBot}
                      onChange={(e) => setRtnSourceBot(e.target.value)}
                      placeholder="Source bot id (optional)"
                      className="min-w-0 flex-1 rounded border border-white/10 bg-black/40 px-2 py-1.5 font-mono text-xs text-zinc-100 outline-none"
                    />
                    <input
                      value={rtnOutcome}
                      onChange={(e) => setRtnOutcome(e.target.value)}
                      placeholder="fixed / answered"
                      className="w-24 rounded border border-white/10 bg-black/40 px-2 py-1.5 font-mono text-xs text-zinc-100 outline-none"
                    />
                  </div>
                ) : (
                  <input
                    value={rtnTopic}
                    onChange={(e) => setRtnTopic(e.target.value)}
                    placeholder="Session topic (optional)"
                    className="rounded border border-white/10 bg-black/40 px-2.5 py-1.5 text-xs text-zinc-100 outline-none"
                  />
                )}
              </div>
              <textarea
                data-testid="routine-prompt-input"
                rows={2}
                value={rtnPrompt}
                onChange={(e) => setRtnPrompt(e.target.value)}
                placeholder="Instruction for the bot on each occurrence..."
                className="w-full select-text rounded border border-white/10 bg-black/40 px-2.5 py-1.5 text-xs text-zinc-100 outline-none focus:border-white/30"
              />
              <div className="flex justify-end">
                <button
                  type="button"
                  data-testid="create-routine-btn"
                  disabled={rtnBusy || !rtnName.trim() || !rtnPrompt.trim() || !rtnRoom}
                  onClick={async () => {
                    setRtnBusy(true);
                    setErr(null);
                    try {
                      await api.createRoutine({
                        name: rtnName.trim(),
                        botId: initialBot.id,
                        roomId: rtnRoom,
                        sessionTopic: rtnTopic.trim(),
                        triggerKind: rtnKind,
                        cronExpr: rtnCron.trim(),
                        eventFilter:
                          rtnKind === "event"
                            ? { sourceBot: rtnSourceBot.trim(), outcome: rtnOutcome.trim() }
                            : {},
                        promptTemplate: rtnPrompt.trim(),
                      });
                      setRtnName("");
                      setRtnPrompt("");
                      reloadRoutines();
                    } catch (e) {
                      setErr(String(e));
                    } finally {
                      setRtnBusy(false);
                    }
                  }}
                  className={btnPrimary}
                >
                  <Plus size={12} /> Create Routine
                </button>
              </div>
            </div>

            <div className="space-y-2">
              {routines.length === 0 ? (
                <div className="rounded border border-white/10 bg-black/20 p-3 text-center text-[11px] text-zinc-500">
                  No 24/7 routines attached to {initialBot.name} yet.
                </div>
              ) : (
                routines.map((r) => (
                  <div
                    key={r.id}
                    data-testid={`routine-card-${r.id}`}
                    className="rounded-md border border-white/10 bg-black/30 p-2.5 space-y-1.5"
                  >
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-medium text-zinc-100">{r.name}</span>
                      <Badge tone="zinc">{r.triggerKind}</Badge>
                      {r.triggerKind === "cron" && (
                        <span className="font-mono text-[10px] text-zinc-400">
                          {r.cronExpr}
                        </span>
                      )}
                      {r.lastStatus && (
                        <Badge tone={r.lastStatus === "completed" ? "green" : r.lastStatus === "failed" ? "red" : "amber"}>
                          {r.lastStatus}
                        </Badge>
                      )}
                      <div className="ml-auto flex items-center gap-1">
                        <button
                          type="button"
                          onClick={async () => {
                            await api.updateRoutine(r.id, { enabled: !r.enabled });
                            reloadRoutines();
                          }}
                          className="rounded border border-white/10 px-2 py-0.5 text-[10px] text-zinc-300 hover:bg-white/10"
                        >
                          {r.enabled ? "Enabled" : "Paused"}
                        </button>
                        <button
                          type="button"
                          data-testid={`trigger-routine-${r.id}`}
                          onClick={async () => {
                            await api.triggerRoutine(r.id);
                            reloadRoutines();
                          }}
                          className="inline-flex items-center gap-1 rounded border border-emerald-500/30 bg-emerald-500/10 px-2 py-0.5 text-[10px] text-emerald-200 hover:bg-emerald-500/20"
                        >
                          <Play size={10} /> Run Now
                        </button>
                        <button
                          type="button"
                          onClick={async () => {
                            await api.deleteRoutine(r.id);
                            reloadRoutines();
                          }}
                          className="rounded p-1 text-zinc-500 hover:bg-white/10 hover:text-red-300"
                          title="Delete routine"
                        >
                          <Trash2 size={11} />
                        </button>
                      </div>
                    </div>
                    <div className="text-[11px] text-zinc-400 line-clamp-2">
                      {r.promptTemplate}
                    </div>
                    {r.webhookSecret && (
                      <div className="flex items-center gap-2 rounded bg-black/40 px-2 py-1 font-mono text-[10px] text-zinc-400">
                        <span className="truncate">
                          POST /webhooks/routine/{r.id} · Secret: {r.webhookSecret}
                        </span>
                        <button
                          type="button"
                          onClick={() => navigator.clipboard?.writeText(r.webhookSecret || "")}
                          className="ml-auto shrink-0 text-zinc-300 hover:text-white"
                          title="Copy webhook secret"
                        >
                          <Copy size={11} />
                        </button>
                      </div>
                    )}
                    {r.nextRunAt && r.triggerKind === "cron" && (
                      <div className="font-mono text-[10px] text-zinc-500">
                        Next UTC run: {r.nextRunAt}
                      </div>
                    )}
                  </div>
                ))
              )}
            </div>

            {routineRuns.filter((run) => routines.some((r) => r.id === run.routineId)).length > 0 && (
              <div className="space-y-1">
                <div className="text-[10.5px] font-semibold uppercase tracking-wide text-zinc-500">
                  Recent Durable Occurrences
                </div>
                <div className="max-h-32 overflow-y-auto rounded border border-white/10 bg-black/25 p-2 font-mono text-[10px] space-y-1">
                  {routineRuns
                    .filter((run) => routines.some((r) => r.id === run.routineId))
                    .slice(0, 8)
                    .map((run) => (
                      <div key={run.id} className="flex items-center gap-2 text-zinc-400">
                        <span className={run.status === "completed" ? "text-emerald-300" : run.status === "failed" ? "text-red-300" : "text-amber-300"}>
                          {run.status}
                        </span>
                        <span className="truncate">{run.occurrenceId}</span>
                        <span className="ml-auto text-zinc-600">{run.triggerSource} · hop {run.chainHop}</span>
                      </div>
                    ))}
                </div>
              </div>
            )}
          </div>
        )}

        {/* Footer Actions */}
        <div className="flex flex-wrap items-center gap-2 border-t border-white/10 pt-3">
          {initialBot && (
            <button
              type="button"
              className={btn}
              disabled={busy}
              onClick={handleDuplicate}
            >
              <Copy size={12} /> Duplicate
            </button>
          )}
          {initialBot && (
            <button
              type="button"
              data-testid="delete-bot-btn"
              className="inline-flex items-center gap-1 rounded-md border border-red-500/30 bg-red-500/10 px-2.5 py-1 text-xs text-red-200 hover:bg-red-500/20"
              disabled={busy}
              onClick={handleDelete}
            >
              <Trash2 size={12} /> Delete
            </button>
          )}
          <div className="ml-auto flex items-center gap-2">
            <button type="button" className={btn} onClick={onClose}>
              Cancel
            </button>
            <button
              type="button"
              data-testid="save-bot-btn"
              className={btnPrimary}
              disabled={busy}
              onClick={handleSave}
            >
              {busy ? "Saving…" : isNew ? "Create Bot" : "Save Bot"}
            </button>
          </div>
        </div>
      </div>
    </Modal>
  );
}
