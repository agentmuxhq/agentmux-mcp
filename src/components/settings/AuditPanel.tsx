import { useEffect, useState } from "react";
import { RefreshCw } from "lucide-react";
import {
  ago,
  api,
  type Overview,
  type RunItem,
  type ToolCallItem,
  type VaultFile,
} from "../../lib/api";
import { Badge, btn, btnPrimary } from "../ui";

type SubTab = "audit" | "vault" | "inspector";

export default function AuditPanel({
  ov,
  initialSubTab = "audit",
}: {
  ov: Overview;
  initialSubTab?: SubTab;
}) {
  const [sub, setSub] = useState<SubTab>(initialSubTab);
  useEffect(() => setSub(initialSubTab), [initialSubTab]);

  // Audit state
  const [agentFilter, setAgentFilter] = useState("");
  const [toolCalls, setToolCalls] = useState<ToolCallItem[]>([]);
  const [runs, setRuns] = useState<RunItem[]>([]);
  const [decisions, setDecisions] = useState<Record<string, unknown>[]>([]);
  const [loadingAudit, setLoadingAudit] = useState(false);

  // Vault files state
  const [files, setFiles] = useState<VaultFile[]>([]);
  const [sel, setSel] = useState("");
  const [text, setText] = useState("");
  const [saved, setSaved] = useState("");

  // MCP Inspector state
  const [tools, setTools] = useState<any[]>([]);
  const [tool, setTool] = useState("mux_system_status");
  const [args, setArgs] = useState("{}");
  const [out, setOut] = useState("");
  const [busy, setBusy] = useState(false);

  const loadAudit = async () => {
    setLoadingAudit(true);
    try {
      const r = await api.recentActivity(agentFilter || undefined, undefined, 40);
      setToolCalls(r.toolCalls);
      setRuns(r.runs);
      setDecisions(r.decisions);
    } catch {
      // ignore
    } finally {
      setLoadingAudit(false);
    }
  };

  const loadVault = () =>
    api.vaultFiles().then((f) => {
      setFiles(f);
      if (!sel && f[0]) {
        setSel(f[0].filename);
        setText(f[0].content);
      }
    });

  useEffect(() => {
    if (sub === "audit") loadAudit();
    if (sub === "vault") loadVault().catch(() => {});
    if (sub === "inspector" && tools.length === 0) {
      api
        .mcp({ jsonrpc: "2.0", id: 1, method: "tools/list" })
        .then((r) => setTools(r?.result?.tools ?? []))
        .catch(() => {});
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sub, agentFilter]);

  const schema = tools.find((t) => t.name === tool)?.inputSchema;

  return (
    <div className="space-y-4 text-xs">
      <div className="flex items-center gap-1 border-b border-white/10 pb-2">
        {(
          [
            ["audit", "Live Audit & Runs"],
            ["vault", "Vault Markdown"],
            ["inspector", "MCP Inspector"],
          ] as [SubTab, string][]
        ).map(([id, label]) => (
          <button
            key={id}
            onClick={() => setSub(id)}
            className={`rounded-md px-3 py-1 text-xs ${
              sub === id
                ? "bg-white/10 text-white"
                : "text-zinc-400 hover:bg-white/5"
            }`}
          >
            {label}
          </button>
        ))}
      </div>

      {sub === "audit" && (
        <div className="space-y-4">
          <div className="flex items-center gap-2">
            <select
              value={agentFilter}
              onChange={(e) => setAgentFilter(e.target.value)}
              className="rounded-md border border-white/10 bg-black/40 px-2.5 py-1 text-xs text-zinc-200 outline-none"
            >
              <option value="">All agents</option>
              {ov.providers.map((p) => (
                <option key={p.id} value={p.id}>
                  @{p.id}
                </option>
              ))}
            </select>
            <button
              className={btn}
              onClick={loadAudit}
              disabled={loadingAudit}
            >
              <RefreshCw
                size={11}
                className={loadingAudit ? "animate-spin" : ""}
              />{" "}
              Refresh
            </button>
          </div>

          <div>
            <div className="mb-1.5 text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
              Recent MCP Tool Calls ({toolCalls.length})
            </div>
            {toolCalls.length === 0 ? (
              <div className="rounded border border-white/10 bg-black/20 p-3 text-zinc-500">
                No tool calls recorded yet.
              </div>
            ) : (
              <div className="max-h-56 space-y-1 overflow-y-auto rounded-lg border border-white/10 bg-black/20 p-2 font-mono text-[11px]">
                {toolCalls.map((tc) => (
                  <div
                    key={tc.id}
                    className="flex items-center gap-2 rounded px-2 py-1 hover:bg-white/5"
                  >
                    <Badge tone={tc.ok ? "green" : "red"}>
                      {tc.ok ? "ok" : "err"}
                    </Badge>
                    <span className="text-zinc-300">@{tc.agent}</span>
                    <span className="font-semibold text-zinc-100">
                      {tc.tool}
                    </span>
                    <span className="min-w-0 flex-1 truncate text-zinc-500">
                      {tc.summary}
                    </span>
                    <span className="shrink-0 text-zinc-600">
                      {tc.elapsedMs}ms · {ago(tc.at)}
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>

          <div>
            <div className="mb-1.5 text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
              Recent CLI Runs ({runs.length})
            </div>
            {runs.length === 0 ? (
              <div className="rounded border border-white/10 bg-black/20 p-3 text-zinc-500">
                No CLI runs recorded yet.
              </div>
            ) : (
              <div className="max-h-48 space-y-1 overflow-y-auto rounded-lg border border-white/10 bg-black/20 p-2 font-mono text-[11px]">
                {runs.map((r) => (
                  <div
                    key={r.id}
                    className="flex items-center gap-2 rounded px-2 py-1 hover:bg-white/5"
                  >
                    <Badge tone={r.ok === false ? "red" : r.ok ? "green" : "amber"}>
                      {r.mode}
                    </Badge>
                    <span className="text-zinc-300">@{r.agent}</span>
                    {r.model && <Badge>{r.model}</Badge>}
                    <span className="min-w-0 flex-1 truncate text-zinc-500">
                      {r.nativeId ?? r.ticketId}
                    </span>
                    <span className="shrink-0 text-zinc-600">
                      {ago(r.startedAt)}
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>

          <div>
            <div className="mb-1.5 text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
              Recent Routing Decisions ({decisions.length})
            </div>
            <div className="max-h-40 space-y-1 overflow-y-auto rounded-lg border border-white/10 bg-black/20 p-2 font-mono text-[11px]">
              {decisions.map((d, i) => (
                <div key={i} className="flex items-center gap-2 px-2 py-0.5 text-zinc-400">
                  <Badge>{String(d.outcome ?? "")}</Badge>
                  <span>@{String(d.agent ?? "")}</span>
                  <span className="text-zinc-500">{String(d.reason ?? "")}</span>
                  <span className="ml-auto text-zinc-600">
                    {String(d.elapsedMs ?? 0)}ms
                  </span>
                </div>
              ))}
            </div>
          </div>
        </div>
      )}

      {sub === "vault" &&
        (!files.length ? (
          <div className="text-xs text-zinc-500">
            No thread files yet. They appear in ~/.agentmux/threads once agents
            talk.
          </div>
        ) : (
          <div className="flex gap-4">
            <div className="w-52 shrink-0 space-y-1">
              {files.map((f) => (
                <button
                  key={f.filename}
                  onClick={() => {
                    setSel(f.filename);
                    setText(f.content);
                    setSaved("");
                  }}
                  className={`block w-full truncate rounded px-2 py-1.5 text-left font-mono text-[11px] ${
                    sel === f.filename ? "bg-white/10" : "hover:bg-white/5"
                  }`}
                >
                  {f.filename}
                </button>
              ))}
            </div>
            <div className="min-w-0 flex-1">
              <textarea
                value={text}
                onChange={(e) => setText(e.target.value)}
                spellCheck={false}
                className="h-80 w-full resize-none select-text rounded-md border border-white/10 bg-black/40 p-3 font-mono text-[11px] text-zinc-200 outline-none focus:border-white/30"
              />
              <div className="mt-2 flex items-center gap-3">
                <button
                  className={btnPrimary}
                  onClick={async () => {
                    await api.saveVaultFile(sel, text);
                    setSaved("Saved atomically (0600)");
                    loadVault();
                  }}
                >
                  Save
                </button>
                <span className="text-xs text-zinc-500">{saved}</span>
              </div>
            </div>
          </div>
        ))}

      {sub === "inspector" && (
        <div className="space-y-3 text-xs">
          <div className="text-zinc-500">
            Calls the in-process MCP server as the human user — the same code
            path the agents hit.
          </div>
          <select
            value={tool}
            onChange={(e) => {
              setTool(e.target.value);
              setArgs("{}");
            }}
            className="w-full rounded-md border border-white/10 bg-black/40 p-2 font-mono"
          >
            {tools.map((t) => (
              <option key={t.name} value={t.name}>
                {t.name}
              </option>
            ))}
          </select>
          {schema && (
            <pre className="select-text overflow-x-auto rounded bg-black/40 p-2 font-mono text-[10px] text-zinc-500">
              {JSON.stringify(schema.properties)}
            </pre>
          )}
          <textarea
            value={args}
            onChange={(e) => setArgs(e.target.value)}
            spellCheck={false}
            className="h-20 w-full select-text rounded-md border border-white/10 bg-black/40 p-2 font-mono outline-none focus:border-white/30"
          />
          <button
            className={btnPrimary}
            disabled={busy}
            onClick={async () => {
              setBusy(true);
              try {
                const r = await api.mcp({
                  jsonrpc: "2.0",
                  id: 2,
                  method: "tools/call",
                  params: { name: tool, arguments: JSON.parse(args || "{}") },
                });
                setOut(
                  r?.result?.content?.[0]?.text ?? JSON.stringify(r, null, 2),
                );
              } catch (e) {
                setOut(`error: ${e}`);
              } finally {
                setBusy(false);
              }
            }}
          >
            {busy ? "Running…" : "Run tool"}
          </button>
          {out && (
            <pre className="max-h-64 select-text overflow-auto whitespace-pre-wrap rounded bg-black/40 p-3 font-mono text-[11px] text-zinc-200">
              {out}
            </pre>
          )}
        </div>
      )}
    </div>
  );
}
