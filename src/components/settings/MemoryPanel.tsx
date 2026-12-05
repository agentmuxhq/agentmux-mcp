import { useEffect, useState } from "react";
import {
  Brain,
  ChevronDown,
  Cpu,
  Database,
  GitCommitHorizontal,
  Layers,
  Plus,
  RefreshCw,
  Trash2,
} from "lucide-react";
import {
  ago,
  api,
  getCatalog,
  type AgentMemoryItem,
  type AgentModels,
  type EngineRole,
  type LearnedRuleItem,
  type LocalRouterStatus,
  type MemoryStatus,
  type ThreadFactItem,
} from "../../lib/api";
import { Badge, btn, btnPrimary } from "../ui";

function OptionalEnhancerCard({
  role,
  title,
  what,
  kinds,
  cur,
  allowAgent,
  onSaved,
}: {
  role: "writer" | "embed" | "decide";
  title: string;
  what: string;
  kinds: [string, string][];
  cur: EngineRole;
  allowAgent?: boolean;
  onSaved: () => void;
}) {
  const [kind, setKind] = useState(cur.kind);
  const [url, setUrl] = useState(cur.url);
  const [model, setModel] = useState(cur.model);
  const [agent, setAgent] = useState(cur.agent || "chatgpt");
  const [agentModels, setAgentModels] = useState<AgentModels | null>(null);
  const [apiKey, setApiKey] = useState("");
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    setKind(cur.kind);
    setUrl(cur.url);
    setModel(cur.model);
    if (cur.agent) setAgent(cur.agent);
  }, [cur.kind, cur.url, cur.model, cur.agent]);

  useEffect(() => {
    if (allowAgent && kind === "agent" && agent) {
      api
        .agentModels(agent)
        .then(setAgentModels)
        .catch(() => setAgentModels(null));
    }
  }, [allowAgent, kind, agent]);

  const needsUrl = kind === "ollama" || kind === "openai";
  const ph =
    kind === "ollama"
      ? {
          url: "http://127.0.0.1:11434",
          model: role === "embed" ? "nomic-embed-text" : "qwen2.5:3b",
        }
      : { url: "https://openrouter.ai/api/v1", model: "google/gemini-2.5-flash" };

  const save = async (test: boolean) => {
    setBusy(true);
    setMsg(null);
    try {
      const payload: Record<string, string> = {
        kind,
        url: needsUrl ? url : "",
        model: needsUrl || kind === "agent" ? model : "",
        agent: kind === "agent" ? agent : "",
      };
      if (kind === "openai" && apiKey.trim()) {
        payload.apiKey = apiKey.trim();
      }
      await api.enginesConfigure(role, payload);
      setApiKey("");
      onSaved();
      if (test) setMsg({ ok: true, text: await api.enginesTest(role) });
      else setMsg({ ok: true, text: "Saved." });
    } catch (e) {
      setMsg({ ok: false, text: String(e) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="rounded-lg border border-white/10 bg-black/25 p-3">
      <div className="mb-1 flex items-center gap-2">
        <span className="font-display text-xs font-semibold text-zinc-200">
          {title}
        </span>
        <Badge tone={cur.enabled ? "green" : "zinc"}>{cur.kind}</Badge>
        {cur.cloud && <Badge tone="amber">cloud</Badge>}
      </div>
      <div className="mb-2 text-[11px] text-zinc-500">{what}</div>
      <div className="flex flex-wrap items-center gap-2">
        <select
          value={kind}
          onChange={(e) => setKind(e.target.value)}
          className="rounded-md border border-white/10 bg-black/40 px-2 py-1 text-xs"
        >
          {kinds.map(([k, lbl]) => (
            <option key={k} value={k}>
              {lbl}
            </option>
          ))}
        </select>

        {allowAgent && kind === "agent" && (
          <>
            <select
              value={agent}
              onChange={(e) => {
                setAgent(e.target.value);
                setModel("");
              }}
              className="rounded-md border border-white/10 bg-black/40 px-2 py-1 text-xs"
            >
              {getCatalog()
                .filter((c) => c.wake === "cli")
                .map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.name}
                  </option>
                ))}
            </select>
            <select
              value={model}
              onChange={(e) => setModel(e.target.value)}
              className="max-w-[190px] rounded-md border border-white/10 bg-black/40 px-2 py-1 text-xs"
            >
              <option value="">
                {agentModels?.defaultModel
                  ? `Default (${agentModels.defaultModel})`
                  : "CLI Default"}
              </option>
              {agentModels?.models.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.label}
                </option>
              ))}
            </select>
          </>
        )}

        {needsUrl && (
          <>
            <input
              value={url}
              onChange={(e) => setUrl(e.target.value)}
              placeholder={ph.url}
              spellCheck={false}
              className="min-w-[12rem] flex-1 select-text rounded-md border border-white/10 bg-black/40 px-2 py-1 font-mono text-[11px] outline-none"
            />
            <input
              value={model}
              onChange={(e) => setModel(e.target.value)}
              placeholder={ph.model}
              spellCheck={false}
              className="w-40 select-text rounded-md border border-white/10 bg-black/40 px-2 py-1 font-mono text-[11px] outline-none"
            />
          </>
        )}

        {kind === "openai" && (
          <input
            type="password"
            value={apiKey}
            onChange={(e) => setApiKey(e.target.value)}
            placeholder="API key (stored in Keychain)"
            autoComplete="off"
            className="w-48 select-text rounded-md border border-white/10 bg-black/40 px-2 py-1 font-mono text-[11px] outline-none"
          />
        )}

        <button className={btn} disabled={busy} onClick={() => save(false)}>
          Save
        </button>
        <button
          className={btnPrimary}
          disabled={busy || kind === "off" || kind === "builtin"}
          onClick={() => save(true)}
        >
          {busy ? "Testing…" : kind === "route" ? "Save & Benchmark Latency" : "Save & test"}
        </button>
      </div>
      {msg && (
        <div
          className={`mt-2 whitespace-pre-wrap text-[11px] ${
            msg.ok ? "text-emerald-300" : "text-red-300"
          }`}
        >
          {msg.text}
        </div>
      )}
    </div>
  );
}

export default function MemoryPanel({
  settings,
  onSaved,
}: {
  settings: Record<string, string | null>;
  onSaved: () => void;
}) {
  const [memSt, setMemSt] = useState<MemoryStatus | null>(null);
  const [routeSt, setRouteSt] = useState<LocalRouterStatus | null>(null);
  const [rules, setRules] = useState<LearnedRuleItem[]>([]);
  const [facts, setFacts] = useState<ThreadFactItem[]>([]);
  const [memories, setMemories] = useState<AgentMemoryItem[]>([]);

  const [ctxMax, setCtxMax] = useState(
    settings["brief.context_max_bytes"] ?? "4096",
  );
  const [deltaMax, setDeltaMax] = useState(
    settings["brief.delta_max_bytes"] ?? "1536",
  );
  const [minConfirm, setMinConfirm] = useState(
    settings["router.learned_rule_min_count"] ?? "3",
  );

  const [memAgent, setMemAgent] = useState("cursor");
  const [memKind, setMemKind] = useState<AgentMemoryItem["kind"]>("rule");
  const [memKey, setMemKey] = useState("");
  const [memContent, setMemContent] = useState("");
  const [msg, setMsg] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);

  const load = () => {
    api
      .memoryStatus()
      .then(setMemSt)
      .catch(() => {});
    api
      .localRouterStatus()
      .then(setRouteSt)
      .catch(() => {});
    api
      .learnedRules()
      .then(setRules)
      .catch(() => {});
    api
      .threadFacts(20)
      .then(setFacts)
      .catch(() => {});
    api
      .agentMemories()
      .then(setMemories)
      .catch(() => {});
  };

  useEffect(load, []);

  useEffect(() => {
    setCtxMax(settings["brief.context_max_bytes"] ?? "4096");
    setDeltaMax(settings["brief.delta_max_bytes"] ?? "1536");
    setMinConfirm(settings["router.learned_rule_min_count"] ?? "3");
  }, [settings]);

  const isOn = (key: string, defaultOn: boolean) => {
    const v = settings[key];
    if (v === null || v === undefined) return defaultOn;
    return v !== "off" && v !== "0" && v !== "false";
  };

  const toggle = async (key: string, next: boolean) => {
    setErr(null);
    try {
      await api.setSetting(key, next ? "on" : "off");
      onSaved();
      load();
    } catch (e) {
      setErr(String(e));
    }
  };

  const saveBudgets = async () => {
    setErr(null);
    setMsg(null);
    try {
      await api.setSetting("brief.context_max_bytes", ctxMax || "4096");
      await api.setSetting("brief.delta_max_bytes", deltaMax || "1536");
      await api.setSetting("router.learned_rule_min_count", minConfirm || "3");
      setMsg("Saved memory & routing budgets.");
      onSaved();
      load();
    } catch (e) {
      setErr(String(e));
    }
  };

  return (
    <div className="space-y-4 text-xs">
      {err && (
        <div className="rounded-md border border-red-500/30 bg-red-500/10 p-2.5 text-red-200">
          {err}
        </div>
      )}
      {msg && (
        <div className="rounded-md border border-emerald-500/30 bg-emerald-500/10 p-2.5 text-emerald-200">
          {msg}
        </div>
      )}

      {/* 4-Layer Memory Pipeline Telemetry */}
      <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
        {[
          {
            icon: Database,
            label: "L1 · Cursors & FTS5",
            val: memSt?.counts.participantCursors ?? 0,
            sub: "delta watermarks",
          },
          {
            icon: GitCommitHorizontal,
            label: "L2 · Thread Facts",
            val: memSt?.counts.threadFacts ?? 0,
            sub: "plans, decisions, diffs",
          },
          {
            icon: Brain,
            label: "L3 · Self-Memory",
            val: memSt?.counts.agentMemories ?? 0,
            sub: "via mux_remember",
          },
          {
            icon: Layers,
            label: "L4 · Briefs & Sums",
            val:
              (memSt?.counts.summaries ?? 0) +
              (memSt?.counts.productBriefs ?? 0),
            sub: memSt?.engines.writer.enabled
              ? memSt.engines.writer.kind
              : "outline mode",
          },
        ].map((card) => {
          const Icon = card.icon;
          return (
            <div
              key={card.label}
              className="rounded-lg border border-white/10 bg-black/25 p-2.5"
            >
              <div className="flex items-center gap-1.5 text-[10px] font-semibold uppercase tracking-wide text-zinc-500">
                <Icon size={11} /> {card.label}
              </div>
              <div className="mt-1 font-display text-lg font-semibold text-zinc-100">
                {card.val}
              </div>
              <div className="text-[10px] text-zinc-500">{card.sub}</div>
            </div>
          );
        })}
      </div>

      {/* Pipeline Controls & Budgets */}
      <div className="space-y-2 rounded-lg border border-white/10 bg-black/20 p-3">
        <div className="font-display text-sm font-semibold text-zinc-100">
          Cross-Agent Memory & Handoff Pipeline
        </div>
        <label className="flex cursor-pointer items-start gap-2.5 rounded-md border border-white/5 bg-black/20 p-2.5 hover:border-white/15">
          <input
            type="checkbox"
            checked={isOn("memory.extract_facts", true)}
            onChange={(e) => toggle("memory.extract_facts", e.target.checked)}
            className="mt-0.5"
          />
          <div>
            <div className="font-medium text-zinc-200">
              Auto-extract durable thread facts
            </div>
            <div className="text-[11px] text-zinc-500">
              Records plans, approvals, rejections, verified results, and
              changed files with git HEAD automatically.
            </div>
          </div>
        </label>

        <label className="flex cursor-pointer items-start gap-2.5 rounded-md border border-white/5 bg-black/20 p-2.5 hover:border-white/15">
          <input
            type="checkbox"
            checked={isOn("memory.inject_agent_memory", true)}
            onChange={(e) =>
              toggle("memory.inject_agent_memory", e.target.checked)
            }
            className="mt-0.5"
          />
          <div>
            <div className="font-medium text-zinc-200">
              Inject saved agent self-memory into wakes
            </div>
            <div className="text-[11px] text-zinc-500">
              Includes each agent&apos;s saved rules & preferences (from{" "}
              <span className="font-mono">mux_remember</span>) in its brief
              prefix.
            </div>
          </div>
        </label>

        <div className="grid grid-cols-1 gap-3 pt-1 sm:grid-cols-3">
          <label className="block">
            <span className="mb-1 block text-[11px] text-zinc-400">
              Cold-join brief cap (bytes)
            </span>
            <input
              value={ctxMax}
              onChange={(e) => setCtxMax(e.target.value.replace(/\D/g, ""))}
              className="w-full select-text rounded-md border border-white/10 bg-black/40 px-2.5 py-1.5 font-mono text-xs outline-none"
            />
          </label>
          <label className="block">
            <span className="mb-1 block text-[11px] text-zinc-400">
              Warm-resume delta cap (bytes)
            </span>
            <input
              value={deltaMax}
              onChange={(e) => setDeltaMax(e.target.value.replace(/\D/g, ""))}
              className="w-full select-text rounded-md border border-white/10 bg-black/40 px-2.5 py-1.5 font-mono text-xs outline-none"
            />
          </label>
          <label className="block">
            <span className="mb-1 block text-[11px] text-zinc-400">
              Learned route min picks
            </span>
            <input
              value={minConfirm}
              onChange={(e) => setMinConfirm(e.target.value.replace(/\D/g, ""))}
              className="w-full select-text rounded-md border border-white/10 bg-black/40 px-2.5 py-1.5 font-mono text-xs outline-none"
            />
          </label>
        </div>
        <div className="pt-1">
          <button className={btn} onClick={saveBudgets}>
            Save budgets
          </button>
        </div>
      </div>

      {/* Persistent Agent Self-Memory */}
      <div className="rounded-lg border border-white/10 bg-black/20 p-3">
        <div className="mb-2 flex items-center gap-2">
          <span className="font-display text-sm font-semibold text-zinc-100">
            Agent Self-Memory ({memories.length})
          </span>
          <button
            className="ml-auto rounded p-1 text-zinc-400 hover:bg-white/10 hover:text-white"
            onClick={load}
            title="Refresh"
          >
            <RefreshCw size={11} />
          </button>
        </div>
        <div className="mb-2.5 flex flex-wrap gap-1.5">
          <select
            value={memAgent}
            onChange={(e) => setMemAgent(e.target.value)}
            className="rounded border border-white/10 bg-black/40 px-2 py-1 text-[11px]"
          >
            {getCatalog().map((c) => (
              <option key={c.id} value={c.id}>
                @{c.id}
              </option>
            ))}
          </select>
          <select
            value={memKind}
            onChange={(e) =>
              setMemKind(e.target.value as AgentMemoryItem["kind"])
            }
            className="rounded border border-white/10 bg-black/40 px-2 py-1 text-[11px]"
          >
            <option value="rule">rule</option>
            <option value="preference">preference</option>
            <option value="workflow">workflow</option>
            <option value="fact">fact</option>
            <option value="self_note">self_note</option>
          </select>
          <input
            value={memKey}
            onChange={(e) => setMemKey(e.target.value)}
            placeholder="key"
            className="w-32 select-text rounded border border-white/10 bg-black/40 px-2 py-1 font-mono text-[11px] outline-none"
          />
          <input
            value={memContent}
            onChange={(e) => setMemContent(e.target.value)}
            placeholder="What this agent should always remember…"
            className="min-w-[11rem] flex-1 select-text rounded border border-white/10 bg-black/40 px-2 py-1 text-[11px] outline-none"
          />
          <button
            className={btnPrimary}
            disabled={!memKey.trim() || !memContent.trim()}
            onClick={() =>
              api
                .saveAgentMemory(
                  memAgent,
                  "global",
                  memKind,
                  memKey.trim(),
                  memContent.trim(),
                )
                .then(() => {
                  setMemKey("");
                  setMemContent("");
                  load();
                })
            }
          >
            <Plus size={11} /> Save
          </button>
        </div>
        {memories.length === 0 ? (
          <div className="text-[11px] text-zinc-500">
            No saved agent self-memories yet. Agents write these via{" "}
            <span className="font-mono">mux_remember</span>.
          </div>
        ) : (
          <div className="max-h-40 space-y-1 overflow-y-auto">
            {memories.map((m) => (
              <div
                key={m.id}
                className="flex items-start gap-2 rounded bg-black/30 px-2.5 py-1.5 text-[11px]"
              >
                <Badge>@{m.agent}</Badge>
                <Badge tone="amber">{m.kind}</Badge>
                <div className="min-w-0 flex-1">
                  <span className="font-mono text-zinc-200">{m.key}:</span>{" "}
                  <span className="text-zinc-400">{m.content}</span>
                </div>
                <button
                  className="rounded p-0.5 text-zinc-500 hover:bg-white/10 hover:text-red-300"
                  onClick={() =>
                    api.deleteAgentMemory(String(m.id), m.agent).then(load)
                  }
                >
                  <Trash2 size={11} />
                </button>
              </div>
            ))}
          </div>
        )}
      </div>

      {/* Extracted Thread Facts + Learned Routing Rules */}
      <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
        <div className="rounded-lg border border-white/10 bg-black/20 p-3">
          <div className="mb-2 font-display text-xs font-semibold uppercase tracking-wide text-zinc-400">
            Recent Thread Facts ({facts.length})
          </div>
          {facts.length === 0 ? (
            <div className="text-[11px] text-zinc-500">
              No extracted facts yet.
            </div>
          ) : (
            <div className="max-h-44 space-y-1.5 overflow-y-auto">
              {facts.map((f) => (
                <div
                  key={f.id}
                  className="rounded bg-black/30 px-2 py-1.5 text-[11px]"
                >
                  <div className="flex items-center gap-1.5">
                    <Badge
                      tone={
                        f.kind === "decision"
                          ? "green"
                          : f.kind === "blocker"
                            ? "red"
                            : "zinc"
                      }
                    >
                      {f.kind}
                    </Badge>
                    <span className="truncate text-zinc-400">
                      {f.thread ?? f.sessionId}
                    </span>
                    {f.gitHead && (
                      <span className="ml-auto font-mono text-[10px] text-zinc-600">
                        {f.gitHead}
                      </span>
                    )}
                  </div>
                  <div className="mt-1 text-zinc-300">{f.content}</div>
                </div>
              ))}
            </div>
          )}
        </div>

        <div className="rounded-lg border border-white/10 bg-black/20 p-3">
          <div className="mb-2 font-display text-xs font-semibold uppercase tracking-wide text-zinc-400">
            Learned Routing Rules ({rules.length})
          </div>
          {rules.length === 0 ? (
            <div className="text-[11px] text-zinc-500">
              Zero-config routing: promoted automatically after{" "}
              {minConfirm || "3"} consistent topic picks with zero
              contradictions.
            </div>
          ) : (
            <div className="max-h-44 space-y-1.5 overflow-y-auto">
              {rules.map((r, i) => (
                <div
                  key={i}
                  className="flex items-center gap-2 rounded bg-black/30 px-2 py-1.5 text-[11px]"
                >
                  <div className="min-w-0 flex-1">
                    <div className="truncate font-mono text-zinc-200">
                      {r.topic} → {r.thread ?? r.sessionId}
                    </div>
                    <div className="text-[10px] text-zinc-500">
                      {r.roomName ?? r.roomId} · {r.confirmations}x confirmed
                    </div>
                  </div>
                  {r.roomId && r.topic && (
                    <button
                      className="rounded p-1 text-zinc-500 hover:bg-white/10 hover:text-red-300"
                      onClick={() =>
                        api.clearLearnedRule(r.roomId!, r.topic!).then(load)
                      }
                      title="Reset learned rule"
                    >
                      <Trash2 size={11} />
                    </button>
                  )}
                </div>
              ))}
            </div>
          )}
          {memSt?.routerStats && (
            <div className="mt-2 border-t border-white/5 pt-2 text-[10px] text-zinc-500">
              Total routed: {String(memSt.routerStats.total ?? 0)} · Asked:{" "}
              {String(memSt.routerStats.asked ?? 0)} · Answered:{" "}
              {String(memSt.routerStats.answered ?? 0)} · Last fact:{" "}
              {facts[0] ? ago(facts[0].createdAt) : "—"}
            </div>
          )}
        </div>
      </div>

      {/* Optional AI Enhancers (collapsed by default — no Jeff/RAM clutter) */}
      {memSt && (
        <details className="rounded-lg border border-white/10 bg-black/20 p-3">
          <summary className="flex cursor-pointer list-none items-center gap-2 text-xs font-semibold text-zinc-300">
            <Cpu size={13} className="text-zinc-400" />
            Optional AI Summarizer & Semantic Search
            <Badge tone={memSt.engines.writer.enabled || memSt.engines.embed.enabled ? "green" : "zinc"}>
              {memSt.engines.writer.enabled || memSt.engines.embed.enabled
                ? "active"
                : "deterministic mode"}
            </Badge>
            <ChevronDown size={13} className="ml-auto text-zinc-500" />
          </summary>
          <div className="mt-3 space-y-3">
            <div className="text-[11px] text-zinc-500">
              AgentMux&apos;s deterministic outline + fact extractor works
              offline at zero token cost. Optionally delegate prose summaries
              to one of your connected CLI subscriptions (or local Ollama /
              OpenAI-compatible endpoint).
            </div>
            <OptionalEnhancerCard
              role="writer"
              title="Thread Summarizer"
              what="Writes prose summaries for threads and product briefs instead of the built-in outline."
              kinds={[
                ["off", "Off (Deterministic outline + facts — Recommended)"],
                ["agent", "Connected CLI subscription (Cursor / ChatGPT / Gemini)"],
                ["ollama", "Local (Ollama)"],
                ["openai", "OpenAI-compatible endpoint"],
              ]}
              cur={memSt.engines.writer}
              allowAgent
              onSaved={load}
            />
            <OptionalEnhancerCard
              role="embed"
              title="Semantic Search (Embeddings)"
              what="Adds vector meaning search alongside SQLite FTS5 & thread facts."
              kinds={[
                ["off", "Off (FTS5 words + facts — Recommended)"],
                ["ollama", "Local (Ollama)"],
                ["openai", "OpenAI-compatible endpoint"],
              ]}
              cur={memSt.engines.embed}
              onSaved={load}
            />
            <OptionalEnhancerCard
              role="decide"
              title="Local Neural Thread Router (Decide)"
              what="Routes unclear messages locally using EmbeddingGemma-300M + Qwen3-Reranker-0.6B (~0.9 GB, off by default until certified <= 1% wrong)."
              kinds={[
                ["builtin", "Built-in rules & learned rules (off by default — Recommended)"],
                ["route", "Local Router (EmbeddingGemma + Qwen3-Reranker)"],
                ["llm", "Writer LLM multiple-choice"],
                ["jeff", "Local Jeff server"],
              ]}
              cur={memSt.engines.decide}
              onSaved={load}
            />
            {routeSt && (
              <div className="rounded-lg border border-white/10 bg-black/30 p-3 text-[11px] text-zinc-400">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-semibold text-zinc-200">
                    Local Router Status
                  </span>
                  <Badge tone={routeSt.available ? "green" : "amber"}>
                    {routeSt.available ? "GGUFs + llama-server ready (~0.9 GB)" : "GGUFs or llama-server missing"}
                  </Badge>
                  <Badge tone={routeSt.model.certified ? "green" : "amber"}>
                    {routeSt.model.certified
                      ? `certified <=1% (tau=${routeSt.model.effectiveTau.toFixed(3)})`
                      : `experimental (tau=${routeSt.model.effectiveTau.toFixed(3)})`}
                  </Badge>
                  <Badge>
                    {routeSt.embedRunning || routeSt.rerankRunning ? "warm" : "on-demand idle"}
                  </Badge>
                </div>
                <div className="mt-2 flex flex-wrap items-center gap-3 text-[10px] text-zinc-500">
                  <span>Model v{routeSt.model.version} · top-K={routeSt.model.topK}</span>
                  <span>Cached thread cards: {routeSt.cachedCards}</span>
                  <span>
                    Agreement:{" "}
                    {typeof memSt.routerStats?.agreement === "number"
                      ? `${Math.round(Number(memSt.routerStats.agreement) * 100)}%`
                      : "—"}
                  </span>
                  <label className="ml-auto flex items-center gap-1.5 text-zinc-400">
                    Idle unload:
                    <select
                      value={settings["engine.route.idle_secs"] ?? String(routeSt.idleSecs)}
                      onChange={async (e) => {
                        await api.setSetting("engine.route.idle_secs", e.target.value);
                        onSaved();
                        load();
                      }}
                      className="rounded border border-white/10 bg-black/40 px-1.5 py-0.5 text-[10px] text-zinc-200"
                    >
                      <option value="300">5 min</option>
                      <option value="600">10 min</option>
                      <option value="1800">30 min</option>
                    </select>
                  </label>
                </div>
              </div>
            )}
          </div>
        </details>
      )}
    </div>
  );
}
