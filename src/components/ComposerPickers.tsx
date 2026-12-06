import { useEffect, useRef, useState } from "react";
import {
  Brain,
  Check,
  ChevronDown,
  Cpu,
  Plus,
  RefreshCw,
  Search,
  Users,
  X,
} from "lucide-react";
import { agentMeta, type AgentModels, type Overview } from "../lib/api";
import { Avatar, Badge, Dot } from "./ui";

function useDismiss(
  open: boolean,
  setOpen: (v: boolean) => void,
  ref: React.RefObject<HTMLDivElement | null>,
) {
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open, setOpen, ref]);
}

export function AgentPicker({
  ov,
  members,
  value,
  onChange,
  exclude,
  allowAll,
  allowNone,
  prefix,
  direction = "up",
}: {
  ov: Overview;
  members: string[];
  value: string;
  onChange: (next: string) => void;
  exclude?: string;
  allowAll?: boolean;
  allowNone?: boolean;
  prefix?: string;
  direction?: "up" | "down";
}) {
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);
  useDismiss(open, setOpen, wrapRef);

  const botsList = ov.bots && ov.bots.length > 0 ? ov.bots : null;
  const items = botsList
    ? botsList
        .filter((b) => b.enabled && b.id !== exclude)
        .map((b) => {
          const prov = ov.providers.find((p) => p.id === b.primaryProvider);
          return {
            id: b.id,
            subtitle: `${b.role} · ${b.harness === "hermes" ? "hermes" : b.primaryModel || b.primaryProvider}${!b.canEdit ? " · read-only" : ""}`,
            connected: Boolean(prov?.connectedAt),
          };
        })
    : ov.providers
        .filter((p) => p.id !== exclude)
        .map((p) => ({
          id: p.id,
          subtitle: `@${p.id} · ${p.connectionMethod ?? (p.wakeKind === "cli" ? "headless" : p.wakeKind)}`,
          connected: Boolean(p.connectedAt),
        }));
  const inRoom = items.filter((p) => members.includes(p.id));
  const rest = items.filter((p) => !members.includes(p.id));

  const renderTrigger = () => {
    if (value === "none") {
      return (
        <>
          <X size={11} className="text-zinc-500" />
          <span className="text-zinc-400">No handoff</span>
        </>
      );
    }
    if (value === "__all__") {
      return (
        <>
          <Users size={12} className="text-emerald-400" />
          <span className="font-medium text-zinc-200">Everyone</span>
        </>
      );
    }
    const meta = agentMeta(value);
    return (
      <>
        <Avatar id={value} size={16} />
        <span className="font-medium text-zinc-200">{meta.name}</span>
      </>
    );
  };

  const renderRow = (p: { id: string; subtitle: string; connected: boolean }) => {
    const meta = agentMeta(p.id);
    const active = value === p.id;
    return (
      <button
        key={p.id}
        data-testid={`agent-picker-item-${p.id}`}
        type="button"
        onClick={() => {
          onChange(p.id);
          setOpen(false);
        }}
        className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left text-xs transition ${
          active
            ? "bg-white/12 text-white"
            : "text-zinc-300 hover:bg-white/[0.06]"
        }`}
      >
        <Avatar id={p.id} size={20} />
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-1.5">
            <span className="truncate font-medium">{meta.name}</span>
            <Dot on={p.connected} />
          </div>
          <div className="truncate font-mono text-[10px] text-zinc-500">
            {p.subtitle}
          </div>
        </div>
        {active && <Check size={13} className="shrink-0 text-emerald-400" />}
      </button>
    );
  };

  return (
    <div ref={wrapRef} className="relative">
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        className="inline-flex items-center gap-1.5 rounded-full border border-white/10 bg-white/[0.04] px-2.5 py-1 text-xs transition hover:border-white/25 hover:bg-white/[0.07]"
      >
        {prefix && <span className="text-[11px] text-zinc-500">{prefix}</span>}
        {renderTrigger()}
        <ChevronDown
          size={11}
          className={`text-zinc-500 transition ${open ? "rotate-180" : ""}`}
        />
      </button>

      {open && (
        <div
          className={`absolute left-0 z-50 w-64 overflow-hidden rounded-xl border border-white/15 bg-[#18181B]/95 p-1.5 shadow-2xl backdrop-blur-xl ${
            direction === "down" ? "top-full mt-2" : "bottom-full mb-2"
          }`}
        >
          {allowAll && (
            <button
              type="button"
              onClick={() => {
                onChange("__all__");
                setOpen(false);
              }}
              className={`mb-1 flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left text-xs ${
                value === "__all__"
                  ? "bg-white/12 text-white"
                  : "text-zinc-300 hover:bg-white/[0.06]"
              }`}
            >
              <span className="flex h-5 w-5 items-center justify-center rounded-full bg-emerald-500/20 text-emerald-300">
                <Users size={12} />
              </span>
              <span className="flex-1 font-medium">
                Everyone in this thread
              </span>
              {value === "__all__" && (
                <Check size={13} className="text-emerald-400" />
              )}
            </button>
          )}
          {allowNone && (
            <button
              type="button"
              onClick={() => {
                onChange("none");
                setOpen(false);
              }}
              className={`mb-1 flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left text-xs ${
                value === "none"
                  ? "bg-white/12 text-white"
                  : "text-zinc-400 hover:bg-white/[0.06]"
              }`}
            >
              <span className="flex h-5 w-5 items-center justify-center rounded-full bg-white/5 text-zinc-500">
                <X size={11} />
              </span>
              <span className="flex-1">No handoff (reply to you)</span>
              {value === "none" && (
                <Check size={13} className="text-emerald-400" />
              )}
            </button>
          )}
          <div className="max-h-72 overflow-y-auto">
            {inRoom.length > 0 && (
              <>
                <div className="px-2 py-1 text-[10px] font-semibold uppercase tracking-wider text-zinc-500">
                  In this thread
                </div>
                {inRoom.map(renderRow)}
              </>
            )}
            {rest.length > 0 && (
              <>
                <div className="mt-1 px-2 py-1 text-[10px] font-semibold uppercase tracking-wider text-zinc-500">
                  {inRoom.length > 0 ? "Invite to thread" : "Agents"}
                </div>
                {rest.map(renderRow)}
              </>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

export function ModelPicker({
  agent,
  info,
  value,
  effort,
  loading,
  onChange,
  onEffortChange,
  onRefresh,
  onCustom,
  direction = "up",
}: {
  agent: string;
  info?: AgentModels;
  value: string;
  effort?: string;
  loading: boolean;
  onChange: (model: string) => void;
  onEffortChange?: (effortId: string, fullModelId: string) => void;
  onRefresh: () => void;
  onCustom: () => void;
  direction?: "up" | "down";
}) {
  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState("");
  const wrapRef = useRef<HTMLDivElement>(null);
  useDismiss(open, setOpen, wrapRef);

  if (!info) return null;

  if (!info.supportsModel) {
    return (
      <span
        className="inline-flex items-center gap-1.5 rounded-full border border-white/5 bg-white/[0.02] px-2.5 py-1 text-[11px] text-zinc-500"
        title={info.note ?? undefined}
      >
        <Cpu size={11} /> Model set in {agentMeta(agent).name}
      </span>
    );
  }

  const findBaseOption = (val: string) => {
    const bare = val.split("@")[0];
    return info.models.find(
      (m) =>
        m.id === val ||
        m.id === bare ||
        m.reasoningLevels?.some((l) => l.modelId === val),
    );
  };

  const activeOption = findBaseOption(value);
  const displayLabel = value
    ? (activeOption?.label ?? value.split("@")[0])
    : info.defaultModel
      ? `Auto (${info.defaultModel})`
      : "Default model";

  const q = filter.trim().toLowerCase();
  const filtered = info.models.filter(
    (m) =>
      !q ||
      m.id.toLowerCase().includes(q) ||
      m.label.toLowerCase().includes(q),
  );

  const [, valueEffort] = value.split("@");
  const effectiveEffort = effort || valueEffort || "";
  const activeLevel =
    (effectiveEffort
      ? activeOption?.reasoningLevels?.find(
          (l) => l.id.toLowerCase() === effectiveEffort.toLowerCase(),
        )
      : undefined) ??
    activeOption?.reasoningLevels?.find((l) => l.modelId === value);
  const levels = activeOption?.reasoningLevels ?? [];

  return (
    <>
      <div ref={wrapRef} className="relative inline-flex items-center gap-1">
        <button
          type="button"
          onClick={() => {
            setFilter("");
            setOpen((o) => !o);
          }}
          className="inline-flex max-w-[230px] items-center gap-1.5 rounded-full border border-white/10 bg-white/[0.03] px-2.5 py-1 text-xs text-zinc-300 transition hover:border-white/25 hover:bg-white/[0.06]"
          title={info.note ?? `Model for ${agentMeta(agent).name} (${info.source})`}
        >
          <Cpu size={11} className="shrink-0 text-zinc-400" />
          <span className="truncate">{displayLabel}</span>
          <ChevronDown
            size={11}
            className={`shrink-0 text-zinc-500 transition ${open ? "rotate-180" : ""}`}
          />
        </button>

        <button
          type="button"
          onClick={onRefresh}
          disabled={loading}
          className="inline-flex h-6 w-6 items-center justify-center rounded-full border border-white/10 bg-white/[0.03] text-zinc-400 transition hover:border-white/25 hover:bg-white/10 hover:text-white disabled:opacity-40"
          title={`Refresh available models for ${agentMeta(agent).name}`}
        >
          <RefreshCw size={11} className={loading ? "animate-spin" : ""} />
        </button>

        {open && (
          <div
            className={`absolute left-0 z-50 w-72 overflow-hidden rounded-xl border border-white/15 bg-[#18181B]/95 shadow-2xl backdrop-blur-xl ${
              direction === "down" ? "top-full mt-2" : "bottom-full mb-2"
            }`}
          >
            <div className="flex items-center gap-2 border-b border-white/10 px-3 py-2 text-[11px]">
              <Avatar id={agent} size={16} />
              <span className="font-medium text-zinc-200">
                {agentMeta(agent).name}
              </span>
              <span className="text-[10px] text-zinc-500">
                {info.models.length}
              </span>
              <Badge
                tone={
                  info.source === "live"
                    ? "green"
                    : info.source === "cache"
                      ? "amber"
                      : "zinc"
                }
              >
                {info.source}
              </Badge>
              <button
                type="button"
                onClick={onRefresh}
                disabled={loading}
                className="ml-auto rounded p-1 text-zinc-400 hover:bg-white/10 hover:text-white"
                title="Re-fetch live models"
              >
                <RefreshCw size={11} className={loading ? "animate-spin" : ""} />
              </button>
            </div>

            {info.models.length > 5 && (
              <div className="flex items-center gap-2 border-b border-white/10 px-3 py-1.5">
                <Search size={11} className="text-zinc-500" />
                <input
                  value={filter}
                  onChange={(e) => setFilter(e.target.value)}
                  placeholder="Filter models…"
                  autoFocus
                  className="min-w-0 flex-1 bg-transparent text-xs text-zinc-200 outline-none placeholder:text-zinc-600"
                />
              </div>
            )}

            {info.note && (
              <div className="border-b border-white/10 bg-amber-500/5 px-3 py-1.5 text-[10px] text-amber-200/80">
                {info.note}
              </div>
            )}

            <div className="max-h-64 overflow-y-auto p-1.5">
              <button
                type="button"
                onClick={() => {
                  onChange("");
                  setOpen(false);
                }}
                className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs ${
                  value === ""
                    ? "bg-white/12 text-white"
                    : "text-zinc-300 hover:bg-white/[0.06]"
                }`}
              >
                <div className="min-w-0 flex-1">
                  <div className="font-medium">
                    {info.defaultModel
                      ? `Default (${info.defaultModel})`
                      : "Default model"}
                  </div>
                  <div className="text-[10px] text-zinc-500">
                    Let {agentMeta(agent).name} pick its configured default
                  </div>
                </div>
                {value === "" && (
                  <Check size={13} className="shrink-0 text-emerald-400" />
                )}
              </button>

              {filtered.map((m) => {
                const active = activeOption?.id === m.id && value !== "";
                const pickModel = () => {
                  const defLvl = m.reasoningLevels?.find(
                    (l) => l.id === m.defaultReasoningLevel,
                  );
                  onChange(
                    defLvl?.modelId ??
                      m.reasoningLevels?.[0]?.modelId ??
                      m.id,
                  );
                  setOpen(false);
                };
                return (
                  <button
                    key={m.id}
                    type="button"
                    onClick={pickModel}
                    className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs ${
                      active
                        ? "bg-white/12 text-white"
                        : "text-zinc-300 hover:bg-white/[0.06]"
                    }`}
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="truncate font-medium">{m.label}</span>
                        {m.reasoningLevels && m.reasoningLevels.length > 0 && (
                          <Brain size={10} className="shrink-0 text-zinc-500" />
                        )}
                      </div>
                      {m.label !== m.id && (
                        <div className="truncate font-mono text-[10px] text-zinc-500">
                          {m.id}
                        </div>
                      )}
                    </div>
                    {active && (
                      <Check size={13} className="shrink-0 text-emerald-400" />
                    )}
                  </button>
                );
              })}
            </div>

            <div className="border-t border-white/10 p-1.5">
              <button
                type="button"
                onClick={() => {
                  setOpen(false);
                  onCustom();
                }}
                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs text-zinc-400 hover:bg-white/[0.06] hover:text-zinc-200"
              >
                <Plus size={12} /> Custom model ID…
              </button>
            </div>
          </div>
        )}
      </div>

      {levels.length > 0 && (
        <ThinkingPicker
          levels={levels}
          activeId={activeLevel?.id ?? activeOption?.defaultReasoningLevel ?? levels[0]?.id ?? ""}
          value={value}
          effort={effectiveEffort || undefined}
          onChange={(lvl) => {
            if (onEffortChange) onEffortChange(lvl.id, lvl.modelId);
            else onChange(lvl.modelId);
          }}
          direction={direction}
        />
      )}
    </>
  );
}

function ThinkingPicker({
  levels,
  activeId,
  value,
  effort,
  onChange,
  direction = "up",
}: {
  levels: NonNullable<AgentModels["models"][number]["reasoningLevels"]>;
  activeId: string;
  value: string;
  effort?: string;
  onChange: (lvl: NonNullable<AgentModels["models"][number]["reasoningLevels"]>[number]) => void;
  direction?: "up" | "down";
}) {
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);
  useDismiss(open, setOpen, wrapRef);

  const active =
    (effort ? levels.find((l) => l.id === effort) : undefined) ??
    levels.find((l) => l.modelId === value) ??
    levels.find((l) => l.id === activeId) ??
    levels[0];

  return (
    <div ref={wrapRef} className="relative">
      <button
        type="button"
        data-testid="thinking-effort-picker"
        onClick={() => setOpen((o) => !o)}
        className="inline-flex items-center gap-1 rounded-full border border-white/10 bg-white/[0.03] px-2.5 py-1 text-xs text-zinc-300 transition hover:border-white/25 hover:bg-white/[0.06]"
        title="Thinking / reasoning level for this model"
      >
        <Brain size={11} className="shrink-0 text-zinc-400" />
        <span>{active?.label ?? "Thinking"}</span>
        <ChevronDown
          size={11}
          className={`shrink-0 text-zinc-500 transition ${open ? "rotate-180" : ""}`}
        />
      </button>

      {open && (
        <div
          className={`absolute left-0 z-50 w-60 overflow-hidden rounded-xl border border-white/15 bg-[#18181B]/95 p-1.5 shadow-2xl backdrop-blur-xl ${
            direction === "down" ? "top-full mt-2" : "bottom-full mb-2"
          }`}
        >
          <div className="px-2 py-1 text-[10px] font-semibold uppercase tracking-wider text-zinc-500">
            Thinking level
          </div>
          {levels.map((l) => {
            const isSel = effort
              ? l.id === effort || (!effort && l.id === activeId)
              : l.modelId === value || (!value && l.id === activeId);
            return (
              <button
                key={l.id}
                type="button"
                onClick={() => {
                  onChange(l);
                  setOpen(false);
                }}
                className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs ${
                  isSel
                    ? "bg-white/12 text-white"
                    : "text-zinc-300 hover:bg-white/[0.06]"
                }`}
              >
                <div className="min-w-0 flex-1">
                  <div className="font-medium">{l.label}</div>
                  {l.description && (
                    <div className="truncate text-[10px] text-zinc-500">
                      {l.description}
                    </div>
                  )}
                </div>
                {isSel && (
                  <Check size={13} className="shrink-0 text-emerald-400" />
                )}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}
