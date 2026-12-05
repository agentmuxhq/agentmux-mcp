import { useEffect, useState } from "react";
import { GitBranch, RefreshCw, ShieldAlert, Trash2 } from "lucide-react";
import { api, type WorktreeItem } from "../../lib/api";
import { ask } from "../Dialogs";
import { Badge, btn } from "../ui";

export default function WorktreesSafetyPanel({
  settings,
  onSaved,
}: {
  settings: Record<string, string | null>;
  onSaved: () => void;
}) {
  const [worktrees, setWorktrees] = useState<WorktreeItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [threshold, setThreshold] = useState(
    settings["engine.guard.threshold"] ?? "0.8",
  );
  const [err, setErr] = useState<string | null>(null);
  const [msg, setMsg] = useState<string | null>(null);

  const loadWorktrees = async () => {
    setLoading(true);
    try {
      setWorktrees(await api.worktrees());
    } catch (e) {
      setErr(String(e));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    loadWorktrees();
  }, []);

  useEffect(() => {
    setThreshold(settings["engine.guard.threshold"] ?? "0.8");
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
    } catch (e) {
      setErr(String(e));
    }
  };

  const remove = async (wt: WorktreeItem) => {
    setErr(null);
    setMsg(null);
    let force = false;
    if (wt.pendingFiles > 0) {
      const ok = await ask({
        title: "Worktree has unreviewed changes",
        message: `${wt.branch} still has ${wt.pendingFiles} unreviewed file(s) in ${wt.path}. Force-remove it and discard those changes?`,
        confirm: "Force remove",
        danger: true,
      });
      if (!ok) return;
      force = true;
    }
    try {
      await api.pruneWorktree(wt.path, force);
      setMsg(`Removed worktree ${wt.branch}.`);
      await loadWorktrees();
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

      <div className="space-y-2">
        <div className="text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
          Isolation & Verification Gate
        </div>
        {[
          {
            key: "worktree.default_enabled",
            title: "Isolate approved edits in per-thread git worktrees",
            desc: "Approved agent runs edit inside ~/.agentmux/worktrees/ on branch agentmux/<thread> with commit/push blocked.",
            def: true,
          },
          {
            key: "worktree.run_project_check",
            title: "Run .agentmux/check after editing turns",
            desc: "Automatically execute the repository's .agentmux/check hook on changed files before reporting completion.",
            def: true,
          },
          {
            key: "rooms.wake_on_change",
            title: "Auto-wake room peers on git workspace changes",
            desc: "Notify room participants when a watched checkout changes outside AgentMux.",
            def: false,
          },
        ].map((item) => (
          <label
            key={item.key}
            className="flex cursor-pointer items-start gap-2.5 rounded-lg border border-white/10 bg-black/20 p-3 hover:border-white/20"
          >
            <input
              type="checkbox"
              checked={isOn(item.key, item.def)}
              onChange={(e) => toggle(item.key, e.target.checked)}
              className="mt-0.5"
            />
            <div className="min-w-0 flex-1">
              <div className="font-medium text-zinc-200">{item.title}</div>
              <div className="mt-0.5 text-[11px] text-zinc-500">
                {item.desc}
              </div>
            </div>
          </label>
        ))}
      </div>

      <div className="flex flex-wrap items-center gap-3 rounded-lg border border-white/10 bg-black/20 p-3">
        <ShieldAlert size={14} className="text-amber-300" />
        <div className="min-w-0 flex-1">
          <div className="font-medium text-zinc-200">
            Cloud-Bot Guard Threshold
          </div>
          <div className="text-[11px] text-zinc-500">
            Confidence (0.1–1.0) at which the Guard engine blocks prompt
            injections from remote bots.
          </div>
        </div>
        <input
          value={threshold}
          onChange={(e) => setThreshold(e.target.value)}
          className="w-20 select-text rounded-md border border-white/10 bg-black/40 px-2 py-1 text-right font-mono text-zinc-200 outline-none"
        />
        <button
          className={btn}
          onClick={() =>
            api
              .setSetting("engine.guard.threshold", threshold || "0.8")
              .then(() => {
                setMsg("Saved guard threshold.");
                onSaved();
              })
              .catch((e) => setErr(String(e)))
          }
        >
          Save
        </button>
      </div>

      <div className="rounded-lg border border-white/10 bg-black/20 p-3">
        <div className="mb-2 flex items-center gap-2">
          <span className="font-display text-sm font-semibold text-zinc-100">
            Active Thread Worktrees ({worktrees.length})
          </span>
          <button
            className="ml-auto inline-flex items-center gap-1 rounded px-2 py-1 text-[11px] text-zinc-400 hover:bg-white/10 hover:text-white"
            onClick={loadWorktrees}
            disabled={loading}
          >
            <RefreshCw size={11} className={loading ? "animate-spin" : ""} />{" "}
            Refresh
          </button>
        </div>
        {worktrees.length === 0 ? (
          <div className="py-4 text-center text-zinc-500">
            No isolated worktrees created yet.
          </div>
        ) : (
          <div className="space-y-2">
            {worktrees.map((wt) => (
              <div
                key={wt.path}
                className="flex items-center gap-3 rounded-md border border-white/10 bg-black/30 p-2.5"
              >
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="font-medium text-zinc-200">
                      {wt.repoName || wt.repo}
                    </span>
                    <span className="inline-flex items-center gap-1 rounded bg-white/5 px-1.5 py-0.5 font-mono text-[10px] text-zinc-300">
                      <GitBranch size={10} /> {wt.branch}
                    </span>
                    {wt.pendingFiles > 0 && (
                      <Badge tone="amber">{wt.pendingFiles} pending</Badge>
                    )}
                    {wt.activeLease && (
                      <Badge tone="green">leased {wt.activeLease}</Badge>
                    )}
                    {!wt.exists && <Badge tone="red">missing on disk</Badge>}
                  </div>
                  <div className="mt-1 truncate font-mono text-[10px] text-zinc-500">
                    {wt.thread ? `${wt.thread} · ` : ""}
                    {wt.path}
                  </div>
                </div>
                <button
                  className={btn}
                  disabled={Boolean(wt.activeLease)}
                  onClick={() => remove(wt)}
                  title="Remove worktree cleanly"
                >
                  <Trash2 size={12} /> Remove
                </button>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
