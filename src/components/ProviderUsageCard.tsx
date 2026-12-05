import { useCallback, useEffect, useMemo, useState } from "react";
import { RefreshCw } from "lucide-react";
import {
  agentMeta,
  ago,
  api,
  inTauri,
  type Provider,
  type ProviderUsage,
  type UsageWindow,
} from "../lib/api";
import { Avatar, Badge } from "./ui";

function formatTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}

function formatReset(iso: string | null | undefined): string | null {
  if (!iso) return null;
  const target = new Date(iso).getTime();
  if (!Number.isFinite(target)) return null;
  const diffSec = Math.floor((target - Date.now()) / 1000);
  if (diffSec <= 0) return "resets soon";
  if (diffSec < 3600) {
    const mins = Math.max(1, Math.floor(diffSec / 60));
    return `resets in ${mins}m`;
  }
  if (diffSec < 86400) {
    const hrs = Math.floor(diffSec / 3600);
    const mins = Math.floor((diffSec % 3600) / 60);
    return `resets in ${hrs}h ${mins}m`;
  }
  if (diffSec < 86400 * 7) {
    const days = Math.floor(diffSec / 86400);
    const hrs = Math.floor((diffSec % 86400) / 3600);
    return `resets in ${days}d ${hrs}h`;
  }
  return `resets ${new Date(target).toLocaleDateString([], { month: "short", day: "numeric" })}`;
}

function barColor(pct: number | null | undefined): string {
  if (pct == null) return "bg-zinc-500";
  if (pct >= 90) return "bg-red-500";
  if (pct >= 65) return "bg-amber-400";
  return "bg-emerald-400";
}

function formatWindowRight(w: UsageWindow): string {
  if (w.usedAmount != null && w.limitAmount != null) {
    if (w.unit === "USD") {
      const pct = w.usedPercent != null ? ` (${Math.round(w.usedPercent)}%)` : "";
      return `$${w.usedAmount.toFixed(2)} / $${w.limitAmount.toFixed(2)}${pct}`;
    }
    return `${Math.round(w.usedAmount)} / ${Math.round(w.limitAmount)} ${w.unit ?? ""}`.trim();
  }
  if (w.usedPercent != null) {
    return `${Math.round(w.usedPercent)}%`;
  }
  if (w.usedAmount != null) {
    if (w.unit === "USD") return `$${w.usedAmount.toFixed(2)}`;
    return `${Math.round(w.usedAmount)} ${w.unit ?? ""}`.trim();
  }
  return "—";
}

function UsageRow({ u }: { u: ProviderUsage }) {
  const totalIn = u.local.inputTokens + u.local.cachedTokens;
  const cacheHit = totalIn > 0 ? Math.round((u.local.cachedTokens / totalIn) * 100) : null;
  const tone =
    u.status === "ok"
      ? "green"
      : u.status === "stale"
        ? "amber"
        : u.status === "unavailable"
          ? "zinc"
          : "zinc";
  const sourceLabel =
    u.status === "stale"
      ? "stale"
      : u.source === "api"
        ? "live"
        : u.source === "cli"
          ? "cli"
          : "local";

  return (
    <div className="space-y-2 rounded-md border border-white/5 bg-white/[0.02] p-2.5">
      <div className="flex items-center gap-2">
        <Avatar id={u.agent} size={18} />
        <span className="truncate font-medium text-zinc-200">
          {agentMeta(u.agent).name}
        </span>
        {u.planType && (
          <span className="rounded bg-white/5 px-1.5 py-0.5 text-[10px] text-zinc-400">
            {u.planType}
          </span>
        )}
        <div className="ml-auto flex items-center gap-1.5">
          <Badge tone={tone}>{sourceLabel}</Badge>
        </div>
      </div>

      {u.windows.length > 0 && (
        <div className="space-y-2">
          {u.windows.map((w) => {
            const pct =
              w.usedPercent != null
                ? Math.max(0, Math.min(100, w.usedPercent))
                : w.usedAmount != null && w.limitAmount != null && w.limitAmount > 0
                  ? Math.max(0, Math.min(100, (w.usedAmount / w.limitAmount) * 100))
                  : null;
            const reset = formatReset(w.resetsAt);
            return (
              <div key={w.id} className="space-y-1">
                <div className="flex items-center justify-between gap-2 text-[11px]">
                  <span className="truncate text-zinc-300" title={w.label}>
                    {w.label}
                  </span>
                  <span className="shrink-0 font-mono text-[10.5px] text-zinc-400">
                    {formatWindowRight(w)}
                  </span>
                </div>
                {pct != null && (
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-white/10">
                    <div
                      className={`h-full rounded-full transition-all ${barColor(pct)}`}
                      style={{ width: `${pct}%` }}
                    />
                  </div>
                )}
                {reset && (
                  <div className="text-[10px] text-zinc-500">{reset}</div>
                )}
              </div>
            );
          })}
        </div>
      )}

      {u.note && (
        <div className="text-[10.5px] leading-snug text-zinc-500">{u.note}</div>
      )}

      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-white/5 pt-1.5 font-mono text-[10px] text-zinc-500">
        <span>
          runs {u.local.runsToday}d / {u.local.runs7d}w / {u.local.runs30d}m
        </span>
        {(u.local.inputTokens > 0 || u.local.outputTokens > 0) && (
          <span>
            tok {formatTokens(u.local.inputTokens)}in ·{" "}
            {formatTokens(u.local.outputTokens)}out
            {cacheHit != null && cacheHit > 0 ? ` · ${cacheHit}% cache` : ""}
          </span>
        )}
        {u.local.totalCostUsd > 0 && (
          <span>${u.local.totalCostUsd.toFixed(3)}</span>
        )}
        <span className="ml-auto text-zinc-600">{ago(u.fetchedAt)}</span>
      </div>
    </div>
  );
}

export default function ProviderUsageCard({
  activeAgent,
  providers,
}: {
  activeAgent: string;
  providers: Provider[];
}) {
  const [scope, setScope] = useState<"active" | "all">("active");
  const [selected, setSelected] = useState<string>(activeAgent);
  const [items, setItems] = useState<ProviderUsage[]>([]);
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    if (activeAgent) setSelected(activeAgent);
  }, [activeAgent]);

  const target = useMemo(() => {
    if (scope === "all") return undefined;
    return selected || activeAgent || providers[0]?.id || undefined;
  }, [scope, selected, activeAgent, providers]);

  const load = useCallback(
    (force = false) => {
      if (!inTauri()) return;
      setLoading(true);
      setErr(null);
      api
        .providerUsage(target, force)
        .then(setItems)
        .catch((e) => setErr(String(e)))
        .finally(() => setLoading(false));
    },
    [target],
  );

  useEffect(() => {
    load(false);
  }, [load]);

  const providerOptions = useMemo(() => {
    const seen = new Set<string>();
    const out: string[] = [];
    for (const p of providers) {
      if (!seen.has(p.id)) {
        seen.add(p.id);
        out.push(p.id);
      }
    }
    if (activeAgent && !seen.has(activeAgent)) out.unshift(activeAgent);
    return out;
  }, [providers, activeAgent]);

  return (
    <div className="rounded-lg border border-white/10 p-3">
      <div className="mb-2 flex items-center gap-2">
        <span className="font-display text-sm font-semibold">
          Usage & Quotas
        </span>
        <div className="ml-auto flex items-center gap-1">
          <button
            type="button"
            onClick={() => setScope("active")}
            className={`rounded px-1.5 py-0.5 text-[10.5px] ${
              scope === "active"
                ? "bg-white/15 text-zinc-100"
                : "text-zinc-500 hover:text-zinc-300"
            }`}
          >
            Focus
          </button>
          <button
            type="button"
            onClick={() => setScope("all")}
            className={`rounded px-1.5 py-0.5 text-[10.5px] ${
              scope === "all"
                ? "bg-white/15 text-zinc-100"
                : "text-zinc-500 hover:text-zinc-300"
            }`}
          >
            All
          </button>
          <button
            type="button"
            title="Refresh quotas"
            disabled={loading}
            onClick={() => load(true)}
            className="rounded p-1 text-zinc-400 hover:bg-white/10 hover:text-zinc-100 disabled:opacity-40"
          >
            <RefreshCw size={12} className={loading ? "animate-spin" : ""} />
          </button>
        </div>
      </div>

      {scope === "active" && providerOptions.length > 1 && (
        <div className="mb-2 flex flex-wrap gap-1">
          {providerOptions.map((id) => (
            <button
              key={id}
              type="button"
              onClick={() => setSelected(id)}
              className={`rounded-md border px-2 py-0.5 text-[10.5px] ${
                (selected || activeAgent) === id
                  ? "border-white/20 bg-white/10 text-zinc-100"
                  : "border-white/5 text-zinc-500 hover:border-white/10 hover:text-zinc-300"
              }`}
            >
              {agentMeta(id).name}
            </button>
          ))}
        </div>
      )}

      {err && <div className="mb-2 text-[11px] text-red-400">{err}</div>}
      {!inTauri() && (
        <div className="text-[11px] text-zinc-500">
          Open in AgentMux desktop to inspect live provider quotas.
        </div>
      )}
      {inTauri() && items.length === 0 && !loading && !err && (
        <div className="text-[11px] text-zinc-500">No usage records yet.</div>
      )}
      <div className="space-y-2">
        {items.map((u) => (
          <UsageRow key={u.agent} u={u} />
        ))}
      </div>
    </div>
  );
}
