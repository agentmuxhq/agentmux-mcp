import { useEffect, useState } from "react";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Columns2,
  FileCode2,
  GitBranch,
  GitCommit,
  RefreshCw,
  RotateCcw,
  Upload,
  X,
  XCircle,
} from "lucide-react";
import { api, type DiffFile, type RepoDiff, type ThreadDiff } from "../lib/api";
import { ask } from "./Dialogs";
import SplitDiffModal from "./SplitDiffModal";
import { Badge, btn, btnPrimary } from "./ui";

const STATUS_BADGE: Record<
  DiffFile["status"],
  { label: string; cls: string }
> = {
  M: { label: "M", cls: "text-amber-300 border-amber-500/40 bg-amber-500/10" },
  A: {
    label: "A",
    cls: "text-emerald-300 border-emerald-500/40 bg-emerald-500/10",
  },
  D: { label: "D", cls: "text-red-300 border-red-500/40 bg-red-500/10" },
  R: { label: "R", cls: "text-sky-300 border-sky-500/40 bg-sky-500/10" },
};

export default function ChangesView({
  sessionId,
  diff,
  loading,
  defaultCommitMessage,
  onRefresh,
  onDiffChange,
  onRewound,
}: {
  sessionId: string;
  diff: ThreadDiff | null;
  loading: boolean;
  defaultCommitMessage?: string;
  onRefresh: () => void;
  onDiffChange: (next: ThreadDiff) => void;
  onRewound?: () => void;
}) {
  const [selectedWorktree, setSelectedWorktree] = useState<string>("");
  const [selectedPath, setSelectedPath] = useState<string>("");
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [commitMsg, setCommitMsg] = useState<string>(defaultCommitMessage || "");
  const [splitOpen, setSplitOpen] = useState<boolean>(false);

  const repos: RepoDiff[] = diff?.repos ?? [];
  const activeSnapshot =
    diff?.snapshots?.find((s) => s.status === "active") ?? null;

  useEffect(() => {
    if (!commitMsg.trim() && defaultCommitMessage) {
      setCommitMsg(defaultCommitMessage);
    }
  }, [defaultCommitMessage, commitMsg]);

  useEffect(() => {
    if (repos.length === 0) {
      setSelectedWorktree("");
      setSelectedPath("");
      return;
    }
    const curRepo =
      repos.find((r) => r.worktree === selectedWorktree) ??
      repos.find((r) => r.files.length > 0) ??
      repos[0];
    if (curRepo.worktree !== selectedWorktree) {
      setSelectedWorktree(curRepo.worktree);
    }
    const hasFile = curRepo.files.some((f) => f.path === selectedPath);
    if (!hasFile) {
      setSelectedPath(curRepo.files[0]?.path ?? "");
    }
  }, [repos, selectedWorktree, selectedPath]);

  const activeRepo = repos.find((r) => r.worktree === selectedWorktree) ?? repos[0];
  const activeFile =
    activeRepo?.files.find((f) => f.path === selectedPath) ??
    activeRepo?.files[0];
  const approvedFiles = activeRepo?.approvedFiles ?? [];
  const aheadCount = activeRepo?.aheadCount ?? 0;
  const pendingFilesCount =
    activeRepo?.files.filter((f) => f.reviewStatus !== "accepted").length ?? 0;
  const rewindTargetId = activeRepo?.snapshotId ?? activeSnapshot?.id ?? null;

  const runAction = async (
    key: string,
    fn: () => Promise<ThreadDiff>,
    okMsg: string,
    after?: () => void,
  ) => {
    setBusyKey(key);
    setActionError(null);
    setNotice(null);
    try {
      const next = await fn();
      onDiffChange(next);
      setNotice(okMsg);
      after?.();
    } catch (e) {
      setActionError(String(e));
    } finally {
      setBusyKey(null);
    }
  };

  const handleRewind = async () => {
    if (!rewindTargetId) return;
    const ok = await ask({
      title: "Rewind Run?",
      message:
        "Restore all files changed by this run across root and submodules back to the exact pre-run snapshot? Unrelated pre-existing files will not be touched.",
      confirm: "Rewind Run",
      danger: true,
    });
    if (!ok) return;
    await runAction(
      `rewind:${rewindTargetId}`,
      () => api.rewindSnapshot(sessionId, rewindTargetId),
      "Rewound run to pre-run snapshot and reset plan status to ready.",
      onRewound,
    );
  };

  if (!diff && loading) {
    return (
      <div className="flex h-full items-center justify-center text-xs text-zinc-500">
        Loading worktree diff…
      </div>
    );
  }

  if (!diff || repos.length === 0) {
    return (
      <div className="mx-auto mt-20 max-w-md px-6 text-center text-xs text-zinc-400">
        <FileCode2 size={24} className="mx-auto mb-3 text-zinc-600" />
        <div className="font-medium text-zinc-200">
          No isolated worktree changes on this thread yet.
        </div>
        <p className="mt-2 leading-relaxed text-zinc-500">
          When an agent edits files in an approved thread worktree, its PR-style
          diff appears here so you can inspect and approve or reject per file or
          per hunk.
        </p>
        <button className={`${btn} mt-4`} onClick={onRefresh}>
          <RefreshCw size={12} /> Refresh
        </button>
      </div>
    );
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      {/* Top repo + bulk action bar */}
      <div className="flex flex-wrap items-center gap-2 border-b border-white/10 bg-black/20 px-4 py-2 text-xs">
        {repos.length > 1 ? (
          <select
            className="rounded-md border border-white/10 bg-black/40 px-2 py-1 text-xs text-zinc-200 outline-none"
            value={activeRepo?.worktree ?? ""}
            onChange={(e) => {
              setSelectedWorktree(e.target.value);
              setSelectedPath("");
            }}
          >
            {repos.map((r) => (
              <option key={r.worktree} value={r.worktree}>
                {r.repoName || r.repo} ({r.files.length})
              </option>
            ))}
          </select>
        ) : (
          <span className="font-medium text-zinc-200">
            {activeRepo?.repoName || activeRepo?.repo}
          </span>
        )}
        {activeRepo?.mode === "inplace" ? (
          <Badge tone="amber">In-place Snapshot</Badge>
        ) : (
          <Badge tone="zinc">Worktree</Badge>
        )}
        {activeRepo?.branch && (
          <span className="flex items-center gap-1 rounded bg-white/5 px-2 py-0.5 font-mono text-[11px] text-zinc-400">
            <GitBranch size={11} /> {activeRepo.mainBranch || activeRepo.branch}
          </span>
        )}
        {activeRepo?.latestCheck && (
          <Badge tone={activeRepo.latestCheck.passed ? "green" : "red"}>
            {activeRepo.latestCheck.passed ? (
              <span className="flex items-center gap-1">
                <CheckCircle2 size={10} /> check passed
              </span>
            ) : (
              <span className="flex items-center gap-1">
                <XCircle size={10} /> check failed
              </span>
            )}
          </Badge>
        )}
        {activeRepo?.activeLease && (
          <Badge tone="amber">Agent editing ({activeRepo.activeLease})…</Badge>
        )}
        <span className="ml-auto font-mono text-[11px] text-zinc-400">
          <span className="text-emerald-400">+{activeRepo?.additions ?? 0}</span>{" "}
          <span className="text-red-400">-{activeRepo?.deletions ?? 0}</span>
        </span>
        <button
          className={btn}
          onClick={onRefresh}
          disabled={loading || busyKey !== null}
          title="Refresh diff"
        >
          <RefreshCw size={12} className={loading ? "animate-spin" : ""} />
        </button>
        {rewindTargetId && (
          <button
            data-testid="rewind-snapshot-btn"
            className="inline-flex items-center gap-1 rounded-md border border-amber-500/30 bg-amber-500/10 px-2.5 py-1 text-xs font-medium text-amber-200 hover:bg-amber-500/20 disabled:opacity-40"
            disabled={busyKey !== null || Boolean(activeRepo?.activeLease)}
            onClick={handleRewind}
            title="Restore all files touched by this run back to the exact pre-run snapshot"
          >
            <RotateCcw size={12} /> Rewind Run
          </button>
        )}
        {activeRepo && activeRepo.files.length > 0 && (
          <>
            <button
              data-testid="reject-all-btn"
              className="inline-flex items-center gap-1 rounded-md border border-red-500/30 bg-red-500/10 px-2.5 py-1 text-xs font-medium text-red-200 hover:bg-red-500/20 disabled:opacity-40"
              disabled={busyKey !== null || Boolean(activeRepo.activeLease)}
              onClick={() =>
                runAction(
                  `all:reject`,
                  () => api.reviewAll(sessionId, activeRepo.repo, "reject"),
                  `Rejected all ${activeRepo.files.length} changed file(s) and restored pre-run state.`,
                )
              }
            >
              <X size={12} /> Reject All
            </button>
            {pendingFilesCount > 0 && (
              <button
                data-testid="approve-all-btn"
                className={btnPrimary}
                disabled={busyKey !== null || Boolean(activeRepo.activeLease)}
                onClick={() =>
                  runAction(
                    `all:accept`,
                    () => api.reviewAll(sessionId, activeRepo.repo, "accept"),
                    `Approved ${pendingFilesCount} file(s) as unstaged changes ready to commit.`,
                  )
                }
                title="Approve all edits so you can commit and optionally push"
              >
                <Check size={12} /> Approve All
              </button>
            )}
          </>
        )}
      </div>

      {actionError && (
        <div className="flex items-start gap-2 border-b border-red-500/30 bg-red-950/60 px-4 py-2.5 text-xs text-red-200">
          <AlertTriangle size={14} className="mt-0.5 shrink-0 text-red-400" />
          <div className="min-w-0 flex-1 whitespace-pre-wrap break-words">
            {actionError}
          </div>
          <button
            className="text-red-300 hover:text-white"
            onClick={() => setActionError(null)}
          >
            <X size={13} />
          </button>
        </div>
      )}

      {notice && (
        <div className="flex items-center gap-2 border-b border-emerald-500/30 bg-emerald-950/50 px-4 py-2 text-xs text-emerald-200">
          <CheckCircle2 size={13} className="shrink-0 text-emerald-400" />
          <span className="flex-1">{notice}</span>
          <button
            className="text-emerald-300 hover:text-white"
            onClick={() => setNotice(null)}
          >
            <X size={13} />
          </button>
        </div>
      )}

      {activeRepo && activeRepo.files.length === 0 ? (
        <div className="mx-auto mt-16 max-w-md px-6 text-center text-xs text-zinc-400">
          <CheckCircle2 size={24} className="mx-auto mb-3 text-emerald-400/70" />
          <div className="font-medium text-zinc-200">
            No pending changes in this worktree.
          </div>
          <p className="mt-1.5 text-zinc-500">
            Edits made in <span className="text-zinc-300">Worktree</span> mode appear here for review;{" "}
            <span className="text-zinc-300">In-place</span> edits or committed changes apply directly in{" "}
            <span className="font-mono text-zinc-300">{activeRepo.repo}</span>.
          </p>
        </div>
      ) : (
        <div className="flex min-h-0 flex-1">
          {/* Left file list */}
          <div className="w-64 shrink-0 overflow-y-auto border-r border-white/10 bg-black/10 p-2">
            <div className="px-2 pb-1.5 text-[10px] font-semibold uppercase tracking-wider text-zinc-500">
              Changed Files ({activeRepo?.files.length ?? 0})
            </div>
            {activeRepo?.files.map((f) => {
              const st = STATUS_BADGE[f.status] ?? STATUS_BADGE.M;
              const isActive = activeFile?.path === f.path;
              return (
                <button
                  key={f.path}
                  data-testid={`changed-file-${f.path}`}
                  onClick={() => setSelectedPath(f.path)}
                  onDoubleClick={() => {
                    setSelectedPath(f.path);
                    setSplitOpen(true);
                  }}
                  title="Double-click to open full two-column split diff"
                  className={`mb-1 flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-xs ${
                    isActive
                      ? "bg-white/10 text-white"
                      : "text-zinc-400 hover:bg-white/5 hover:text-zinc-200"
                  }`}
                >
                  <span
                    className={`shrink-0 rounded border px-1 font-mono text-[10px] font-semibold ${st.cls}`}
                  >
                    {st.label}
                  </span>
                  <span className="min-w-0 flex-1 truncate font-mono text-[11px]">
                    {f.path}
                  </span>
                  {f.reviewStatus === "accepted" && (
                    <span className="shrink-0 rounded border border-emerald-500/30 bg-emerald-500/15 px-1 text-[9px] font-medium text-emerald-300">
                      Approved
                    </span>
                  )}
                  <span className="shrink-0 font-mono text-[10px] text-zinc-500">
                    {f.additions > 0 && (
                      <span className="text-emerald-400">+{f.additions}</span>
                    )}
                    {f.deletions > 0 && (
                      <span className="ml-1 text-red-400">-{f.deletions}</span>
                    )}
                  </span>
                </button>
              );
            })}
          </div>

          {/* Right PR-style unified diff */}
          <div className="min-w-0 flex-1 overflow-y-auto">
            {activeFile && activeRepo && (
              <div>
                <div className="sticky top-0 z-10 flex items-center gap-2 border-b border-white/10 bg-zinc-950/95 px-4 py-2.5 backdrop-blur">
                  <span className="min-w-0 flex-1 truncate font-mono text-xs text-zinc-200">
                    {activeFile.oldPath
                      ? `${activeFile.oldPath} → ${activeFile.path}`
                      : activeFile.path}
                  </span>
                  <span className="font-mono text-[11px]">
                    <span className="text-emerald-400">
                      +{activeFile.additions}
                    </span>{" "}
                    <span className="text-red-400">
                      -{activeFile.deletions}
                    </span>
                  </span>
                  <button
                    data-testid="open-split-diff-btn"
                    className={btn}
                    onClick={() => setSplitOpen(true)}
                    title="Open full two-column side-by-side split diff (or double-click a file)"
                  >
                    <Columns2 size={11} /> Split Diff
                  </button>
                  <button
                    className="inline-flex items-center gap-1 rounded border border-red-500/30 bg-red-500/10 px-2 py-1 text-[11px] font-medium text-red-200 hover:bg-red-500/20 disabled:opacity-40"
                    disabled={
                      busyKey !== null || Boolean(activeRepo.activeLease)
                    }
                    onClick={() =>
                      runAction(
                        `file:reject:${activeFile.path}`,
                        () =>
                          api.reviewFile(
                            sessionId,
                            activeRepo.repo,
                            activeFile.path,
                            "reject",
                          ),
                        `Rejected ${activeFile.path} in worktree.`,
                      )
                    }
                  >
                    <X size={11} /> Reject File
                  </button>
                  {activeFile.reviewStatus === "accepted" ? (
                    <Badge tone="green">Approved (unstaged)</Badge>
                  ) : (
                    <button
                      data-testid="approve-file-btn"
                      className="inline-flex items-center gap-1 rounded border border-emerald-500/40 bg-emerald-500/15 px-2 py-1 text-[11px] font-medium text-emerald-200 hover:bg-emerald-500/25 disabled:opacity-40"
                      disabled={
                        busyKey !== null || Boolean(activeRepo.activeLease)
                      }
                      onClick={() =>
                        runAction(
                          `file:accept:${activeFile.path}`,
                          () =>
                            api.reviewFile(
                              sessionId,
                              activeRepo.repo,
                              activeFile.path,
                              "accept",
                            ),
                          `Approved ${activeFile.path} (unstaged, ready to commit).`,
                        )
                      }
                    >
                      <Check size={11} /> Approve File
                    </button>
                  )}
                </div>

                {activeFile.binary ? (
                  <div className="p-6 text-xs text-zinc-500">
                    Binary or large file ({activeFile.status}). Use Approve File
                    or Reject File above.
                  </div>
                ) : activeFile.hunks.length === 0 ? (
                  <div className="p-6 text-xs text-zinc-500">
                    Empty file or mode-only change ({activeFile.status}). Use
                    Approve File or Reject File above.
                  </div>
                ) : (
                  <div className="divide-y divide-white/10 font-mono text-[12px]">
                    {activeFile.hunks.map((h) => (
                      <div key={h.index}>
                        <div className="flex items-center gap-2 bg-white/[0.03] px-4 py-1.5 text-[11px] text-zinc-400">
                          <span className="min-w-0 flex-1 truncate">
                            {h.header}
                          </span>
                          <button
                            className="rounded border border-red-500/30 bg-red-500/10 px-2 py-0.5 text-[10px] text-red-200 hover:bg-red-500/20 disabled:opacity-40"
                            disabled={
                              busyKey !== null || Boolean(activeRepo.activeLease)
                            }
                            onClick={() =>
                              runAction(
                                `hunk:reject:${activeFile.path}:${h.index}`,
                                () =>
                                  api.reviewHunk(
                                    sessionId,
                                    activeRepo.repo,
                                    activeFile.path,
                                    h.index,
                                    "reject",
                                  ),
                                `Rejected hunk #${h.index + 1} of ${activeFile.path}.`,
                              )
                            }
                          >
                            Reject Hunk
                          </button>
                          {activeFile.reviewStatus !== "accepted" && (
                            <button
                              className="rounded border border-emerald-500/40 bg-emerald-500/15 px-2 py-0.5 text-[10px] text-emerald-200 hover:bg-emerald-500/25 disabled:opacity-40"
                              disabled={
                                busyKey !== null || Boolean(activeRepo.activeLease)
                              }
                              onClick={() =>
                                runAction(
                                  `hunk:accept:${activeFile.path}:${h.index}`,
                                  () =>
                                    api.reviewHunk(
                                      sessionId,
                                      activeRepo.repo,
                                      activeFile.path,
                                      h.index,
                                      "accept",
                                    ),
                                  `Approved hunk #${h.index + 1} of ${activeFile.path} (unstaged, ready to commit).`,
                                )
                              }
                            >
                              Accept Hunk
                            </button>
                          )}
                        </div>
                        <div className="overflow-x-auto">
                          <table className="w-full border-collapse">
                            <tbody>
                              {h.lines.map((ln, idx) => {
                                const rowCls =
                                  ln.kind === "add"
                                    ? "bg-emerald-500/12 text-emerald-100"
                                    : ln.kind === "del"
                                      ? "bg-red-500/12 text-red-100"
                                      : ln.kind === "meta"
                                        ? "bg-white/[0.02] text-zinc-500 italic"
                                        : "text-zinc-300";
                                const sig =
                                  ln.kind === "add"
                                    ? "+"
                                    : ln.kind === "del"
                                      ? "-"
                                      : ln.kind === "meta"
                                        ? "\\"
                                        : " ";
                                return (
                                  <tr key={idx} className={rowCls}>
                                    <td className="w-10 select-none border-r border-white/5 px-2 py-0.5 text-right text-[10px] text-zinc-600">
                                      {ln.oldLine ?? ""}
                                    </td>
                                    <td className="w-10 select-none border-r border-white/5 px-2 py-0.5 text-right text-[10px] text-zinc-600">
                                      {ln.newLine ?? ""}
                                    </td>
                                    <td className="w-5 select-none px-1.5 py-0.5 text-center text-[11px] opacity-80">
                                      {sig}
                                    </td>
                                    <td className="whitespace-pre px-2 py-0.5 leading-5">
                                      {ln.text}
                                    </td>
                                  </tr>
                                );
                              })}
                            </tbody>
                          </table>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      )}

      {/* User-only Commit & Push Gate */}
      {activeRepo && (approvedFiles.length > 0 || aheadCount > 0) && (
        <div
          data-testid="commit-push-gate"
          className="flex flex-wrap items-center gap-2 border-t border-white/10 bg-zinc-950/90 px-4 py-2.5 text-xs"
        >
          {approvedFiles.length > 0 && (
            <>
              <span className="rounded bg-emerald-500/15 px-2 py-0.5 font-mono text-[11px] text-emerald-300">
                {approvedFiles.length} approved
              </span>
              <input
                data-testid="commit-msg-input"
                value={commitMsg}
                onChange={(e) => setCommitMsg(e.target.value)}
                placeholder={`Commit message for ${activeRepo.repoName || "repo"}…`}
                className="min-w-[220px] flex-1 select-text rounded-md border border-white/10 bg-black/40 px-2.5 py-1 text-xs text-zinc-200 outline-none placeholder:text-zinc-600 focus:border-white/30"
              />
              <button
                data-testid="commit-approved-btn"
                className={btnPrimary}
                disabled={
                  busyKey !== null ||
                  Boolean(activeRepo.activeLease) ||
                  !commitMsg.trim()
                }
                onClick={() =>
                  runAction(
                    `commit:${activeRepo.repo}`,
                    () =>
                      api.commitRepo(
                        sessionId,
                        activeRepo.repo,
                        commitMsg.trim(),
                        approvedFiles,
                      ),
                    `Committed ${approvedFiles.length} approved file(s) in ${activeRepo.repoName || activeRepo.repo}. Review and click Push if ready.`,
                  )
                }
              >
                <GitCommit size={12} /> Commit Approved ({approvedFiles.length})
              </button>
            </>
          )}
          {aheadCount > 0 && activeRepo.remoteName && (
            <button
              data-testid="push-repo-btn"
              className="ml-auto inline-flex items-center gap-1.5 rounded-md border border-sky-500/40 bg-sky-500/15 px-3 py-1 text-xs font-medium text-sky-200 hover:bg-sky-500/25 disabled:opacity-40"
              disabled={busyKey !== null}
              title={activeRepo.remoteUrl || `Push to ${activeRepo.remoteName}`}
              onClick={() =>
                runAction(
                  `push:${activeRepo.repo}`,
                  () => api.pushRepo(sessionId, activeRepo.repo),
                  `Pushed ${activeRepo.repoName || activeRepo.repo} to ${activeRepo.remoteName}/${activeRepo.mainBranch || activeRepo.branch}.`,
                )
              }
            >
              <Upload size={12} /> Push to {activeRepo.remoteName}/
              {activeRepo.mainBranch || activeRepo.branch} ({aheadCount} ahead)
            </button>
          )}
        </div>
      )}

      {splitOpen && activeRepo && activeFile && (
        <SplitDiffModal
          sessionId={sessionId}
          repo={activeRepo}
          file={activeFile}
          files={activeRepo.files}
          busy={busyKey !== null}
          onSelectFile={(p) => setSelectedPath(p)}
          onReviewFile={(p, action) =>
            runAction(
              `file:${action}:${p}`,
              () => api.reviewFile(sessionId, activeRepo.repo, p, action),
              action === "accept"
                ? `Approved ${p} (unstaged, ready to commit).`
                : `Rejected ${p} and restored pre-run state.`,
              () => {
                if (action === "reject") setSplitOpen(false);
              },
            )
          }
          onReviewHunk={(p, hunkIndex, action) =>
            runAction(
              `hunk:${action}:${p}:${hunkIndex}`,
              () => api.reviewHunk(sessionId, activeRepo.repo, p, hunkIndex, action),
              action === "accept"
                ? `Approved hunk #${hunkIndex + 1} in ${p}.`
                : `Rejected hunk #${hunkIndex + 1} in ${p}.`,
            )
          }
          onClose={() => setSplitOpen(false)}
        />
      )}
    </div>
  );
}
