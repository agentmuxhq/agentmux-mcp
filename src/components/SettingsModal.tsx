import { useEffect, useState } from "react";
import {
  Activity,
  Bot,
  Brain,
  FolderGit2,
  GitBranch,
  Globe,
  RefreshCw,
  Server,
  Workflow,
} from "lucide-react";
import { api, type Overview, type SystemStatus } from "../lib/api";
import { Badge, Modal, btn } from "./ui";
import SyncPanel from "./SyncPanel";
import TunnelPanel from "./TunnelPanel";
import { UpdateSettings } from "./UpdateControls";
import AgentsModelsPanel from "./settings/AgentsModelsPanel";
import HarnessPanel from "./settings/HarnessPanel";
import MemoryPanel from "./settings/MemoryPanel";
import WorktreesSafetyPanel from "./settings/WorktreesSafetyPanel";
import AuditPanel from "./settings/AuditPanel";

export type Section =
  | "daemon"
  | "agents"
  | "harness"
  | "memory"
  | "worktrees"
  | "engines"
  | "access"
  | "sync"
  | "vault"
  | "inspector";

function Row({ k, v }: { k: string; v: string }) {
  return (
    <div className="flex gap-4 border-b border-white/5 py-2 text-xs">
      <div className="w-32 shrink-0 text-zinc-500">{k}</div>
      <div className="min-w-0 break-all font-mono text-zinc-200">{v}</div>
    </div>
  );
}

export default function SettingsModal({
  ov,
  onClose,
  initial = "daemon",
}: {
  ov: Overview;
  onClose: () => void;
  initial?: Section;
}) {
  const mapSec = (s: Section): Section =>
    s === "inspector" ? "vault" : s === "engines" ? "memory" : s;

  const [sec, setSec] = useState<Section>(mapSec(initial));
  const [auditSub, setAuditSub] = useState<"audit" | "vault" | "inspector">(
    initial === "inspector" ? "inspector" : "audit",
  );
  const [settings, setSettings] = useState<Record<string, string | null>>({});
  const [sys, setSys] = useState<SystemStatus | null>(null);
  const [mediaCap, setMediaCap] = useState("50");
  const [mediaMsg, setMediaMsg] = useState<string | null>(null);
  const [daemonBusy, setDaemonBusy] = useState(false);

  useEffect(() => {
    setSec(mapSec(initial));
  }, [initial]);

  const loadSettingsAndSys = () => {
    api
      .allSettings()
      .then((s) => {
        setSettings(s);
        setMediaCap(s["media.max_mb"] ?? "50");
      })
      .catch(() => {});
    api
      .systemStatus()
      .then(setSys)
      .catch(() => {});
  };

  useEffect(() => {
    setSec(mapSec(initial));
    if (initial === "inspector") setAuditSub("inspector");
  }, [initial]);

  useEffect(() => {
    loadSettingsAndSys();
  }, []);

  const nav: {
    id: Section;
    label: string;
    icon: typeof Server;
    badge?: string | number;
  }[] = [
    { id: "daemon", label: "Overview & Daemon", icon: Server },
    {
      id: "agents",
      label: "Providers & Bots",
      icon: Bot,
      badge: ov.providers.length,
    },
    { id: "harness", label: "Resume & Sessions", icon: Workflow },
    { id: "memory", label: "Memory & Enhancers", icon: Brain },
    { id: "worktrees", label: "Worktrees & Safety", icon: GitBranch },
    { id: "access", label: "Public Access", icon: Globe },
    { id: "sync", label: "Sync", icon: RefreshCw },
    {
      id: "vault",
      label: "Vault & Audit",
      icon: sys?.counts.toolCalls ? Activity : FolderGit2,
      badge: sys?.counts.toolCalls,
    },
  ];

  return (
    <Modal title="Settings" onClose={onClose} wide>
      <div className="flex min-h-[540px] gap-5">
        <nav className="w-48 shrink-0 space-y-1 border-r border-white/10 pr-3">
          {nav.map((item) => {
            const Icon = item.icon;
            const active = sec === item.id;
            return (
              <button
                key={item.id}
                onClick={() => setSec(item.id)}
                className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-xs transition ${
                  active
                    ? "bg-white/10 font-medium text-white"
                    : "text-zinc-400 hover:bg-white/5 hover:text-zinc-200"
                }`}
              >
                <Icon size={13} className="shrink-0" />
                <span className="min-w-0 flex-1 truncate">{item.label}</span>
                {item.badge !== undefined && Number(item.badge) > 0 && (
                  <span className="rounded bg-white/10 px-1.5 py-0.5 font-mono text-[10px] text-zinc-400">
                    {item.badge}
                  </span>
                )}
              </button>
            );
          })}
        </nav>

        <div className="min-w-0 flex-1">
          {sec === "daemon" && (
            <div className="space-y-4">
              <div className="flex items-center gap-2 rounded-lg border border-white/10 bg-black/25 p-3 text-xs">
                <span className="font-medium text-zinc-200">Local Daemon</span>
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
                  type="button"
                  data-testid="settings-daemon-toggle"
                  disabled={daemonBusy}
                  onClick={async () => {
                    setDaemonBusy(true);
                    try {
                      await api.setDaemon(
                        ov.daemon === "off" || ov.daemon.startsWith("error"),
                      );
                      loadSettingsAndSys();
                    } finally {
                      setDaemonBusy(false);
                    }
                  }}
                  className={`${btn} ml-auto`}
                >
                  {ov.daemon === "off" || ov.daemon.startsWith("error")
                    ? "Turn on"
                    : "Turn off"}
                </button>
              </div>

              {sys && (
                <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                  {[
                    ["Rooms", sys.counts.rooms],
                    ["Threads", sys.counts.threads],
                    ["Open tickets", sys.counts.openTickets],
                    ["Tool calls", sys.counts.toolCalls],
                  ].map(([lbl, val]) => (
                    <div
                      key={String(lbl)}
                      className="rounded-lg border border-white/10 bg-black/25 p-2.5"
                    >
                      <div className="text-[10px] uppercase tracking-wide text-zinc-500">
                        {lbl}
                      </div>
                      <div className="mt-0.5 font-display text-base font-semibold text-zinc-100">
                        {val}
                      </div>
                    </div>
                  ))}
                </div>
              )}

              <div>
                <Row
                  k="Transport"
                  v="Unix socket (0600) — one stdio shim per agent"
                />
                <Row k="Socket" v={ov.socket} />
                <Row k="Vault" v={ov.home} />
                <Row
                  k="Shim command"
                  v={`${ov.home}/bin/agentmux mcp --agent <id>`}
                />
                <Row
                  k="HTTP gateway"
                  v="127.0.0.1:4317/mcp (bearer token; only reachable from outside through a tunnel you start)"
                />
                <Row
                  k="Harness limits"
                  v={`read-only plans by default · worktree edits · hop limit ${sys?.maxHops ?? 3} · ${sys?.wakeTimeoutSecs ?? 300}s timeout`}
                />
              </div>

              <div className="flex items-center gap-2 rounded-lg border border-white/10 bg-black/20 p-3 text-xs">
                <span className="font-medium text-zinc-200">
                  Attachment cap
                </span>
                <span className="text-zinc-500">Max file size</span>
                <input
                  value={mediaCap}
                  onChange={(e) =>
                    setMediaCap(e.target.value.replace(/\D/g, ""))
                  }
                  className="w-16 select-text rounded-md border border-white/10 bg-black/40 px-2 py-1 text-right font-mono outline-none"
                />
                <span className="text-zinc-500">MB</span>
                <button
                  className={btn}
                  onClick={() =>
                    api
                      .setSetting("media.max_mb", mediaCap || "50")
                      .then(() => {
                        setMediaMsg("Saved.");
                        loadSettingsAndSys();
                      })
                  }
                >
                  Save
                </button>
                {mediaMsg && (
                  <span className="text-[11px] text-emerald-300">
                    {mediaMsg}
                  </span>
                )}
              </div>

              <UpdateSettings />
              <div className="mt-5 border-t border-white/5 pt-3 text-[11px] leading-relaxed text-zinc-600">
                Cursor, ChatGPT and OpenAI, Grok and xAI, Gemini and Google,
                Claude and Anthropic are trademarks of their respective owners.
                Their logos are shown only to identify each provider (marks via
                LobeHub Icons, MIT); Claude Code is shown in Anthropic&apos;s
                colour without its logo. AgentMux is an independent open-source
                project and is not affiliated with or endorsed by any of them.
              </div>
            </div>
          )}

          {sec === "agents" && (
            <AgentsModelsPanel
              ov={ov}
              settings={settings}
              onSaved={loadSettingsAndSys}
            />
          )}
          {sec === "harness" && (
            <HarnessPanel settings={settings} onSaved={loadSettingsAndSys} />
          )}
          {sec === "memory" && (
            <MemoryPanel settings={settings} onSaved={loadSettingsAndSys} />
          )}
          {sec === "worktrees" && (
            <WorktreesSafetyPanel
              settings={settings}
              onSaved={loadSettingsAndSys}
            />
          )}
          {sec === "access" && <TunnelPanel />}
          {sec === "sync" && <SyncPanel />}
          {sec === "vault" && (
            <AuditPanel ov={ov} initialSubTab={auditSub} />
          )}
        </div>
      </div>
    </Modal>
  );
}
