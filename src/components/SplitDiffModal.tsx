import { useEffect, useMemo, useState } from "react";
import {
  Check,
  ChevronLeft,
  ChevronRight,
  Columns2,
  Maximize2,
  Minimize2,
  X,
} from "lucide-react";
import {
  api,
  type DiffFile,
  type FileDiffPair,
  type RepoDiff,
} from "../lib/api";
import { Badge, btn } from "./ui";

interface SplitRow {
  kind: "ctx" | "mod" | "del" | "add";
  oldLine: number | null;
  newLine: number | null;
  leftText: string | null;
  rightText: string | null;
}

type DisplayChunk =
  | { type: "rows"; id: string; rows: SplitRow[] }
  | { type: "collapsed"; id: string; rows: SplitRow[] };

/** Highlight the exact changed inner span between two paired lines. */
function inlineSpan(a: string, b: string): {
  aPre: string;
  aMid: string;
  aSuf: string;
  bPre: string;
  bMid: string;
  bSuf: string;
} {
  let pre = 0;
  const maxPre = Math.min(a.length, b.length);
  while (pre < maxPre && a[pre] === b[pre]) pre++;

  let suf = 0;
  const maxSuf = Math.min(a.length - pre, b.length - pre);
  while (
    suf < maxSuf &&
    a[a.length - 1 - suf] === b[b.length - 1 - suf]
  ) {
    suf++;
  }
  return {
    aPre: a.slice(0, pre),
    aMid: a.slice(pre, a.length - suf),
    aSuf: a.slice(a.length - suf),
    bPre: b.slice(0, pre),
    bMid: b.slice(pre, b.length - suf),
    bSuf: b.slice(b.length - suf),
  };
}

/** Myers/DP line-level diff aligned into side-by-side rows. */
function buildSplitRows(beforeText: string, afterText: string): SplitRow[] {
  const a = beforeText === "" ? [] : beforeText.replace(/\r\n/g, "\n").split("\n");
  const b = afterText === "" ? [] : afterText.replace(/\r\n/g, "\n").split("\n");
  const n = a.length;
  const m = b.length;

  // Trim common prefix & suffix first so large files diff fast
  let p = 0;
  while (p < n && p < m && a[p] === b[p]) p++;
  let s = 0;
  while (s < n - p && s < m - p && a[n - 1 - s] === b[m - 1 - s]) s++;

  const rows: SplitRow[] = [];
  for (let i = 0; i < p; i++) {
    rows.push({
      kind: "ctx",
      oldLine: i + 1,
      newLine: i + 1,
      leftText: a[i],
      rightText: b[i],
    });
  }

  const aMid = a.slice(p, n - s);
  const bMid = b.slice(p, m - s);
  const na = aMid.length;
  const nb = bMid.length;

  const ops: { kind: "eq" | "del" | "add"; ai?: number; bi?: number }[] = [];

  if (na * nb <= 2_500_000) {
    // Standard O(na*nb) LCS table on trimmed middle region
    const cols = nb + 1;
    const dp = new Int32Array((na + 1) * cols);
    for (let i = na - 1; i >= 0; i--) {
      for (let j = nb - 1; j >= 0; j--) {
        if (aMid[i] === bMid[j]) {
          dp[i * cols + j] = 1 + dp[(i + 1) * cols + (j + 1)];
        } else {
          const down = dp[(i + 1) * cols + j];
          const right = dp[i * cols + (j + 1)];
          dp[i * cols + j] = down >= right ? down : right;
        }
      }
    }
    let i = 0;
    let j = 0;
    while (i < na && j < nb) {
      if (aMid[i] === bMid[j]) {
        ops.push({ kind: "eq", ai: p + i, bi: p + j });
        i++;
        j++;
      } else if (dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)]) {
        ops.push({ kind: "del", ai: p + i });
        i++;
      } else {
        ops.push({ kind: "add", bi: p + j });
        j++;
      }
    }
    while (i < na) {
      ops.push({ kind: "del", ai: p + i });
      i++;
    }
    while (j < nb) {
      ops.push({ kind: "add", bi: p + j });
      j++;
    }
  } else {
    // Fallback for huge middle diffs
    for (let i = 0; i < na; i++) ops.push({ kind: "del", ai: p + i });
    for (let j = 0; j < nb; j++) ops.push({ kind: "add", bi: p + j });
  }

  // Pair consecutive del + add blocks side-by-side
  let idx = 0;
  while (idx < ops.length) {
    const op = ops[idx];
    if (op.kind === "eq") {
      rows.push({
        kind: "ctx",
        oldLine: op.ai! + 1,
        newLine: op.bi! + 1,
        leftText: a[op.ai!],
        rightText: b[op.bi!],
      });
      idx++;
      continue;
    }
    const dels: number[] = [];
    const adds: number[] = [];
    while (idx < ops.length && ops[idx].kind !== "eq") {
      if (ops[idx].kind === "del") dels.push(ops[idx].ai!);
      else adds.push(ops[idx].bi!);
      idx++;
    }
    const count = Math.max(dels.length, adds.length);
    for (let k = 0; k < count; k++) {
      const di = dels[k];
      const ai = adds[k];
      if (di !== undefined && ai !== undefined) {
        rows.push({
          kind: "mod",
          oldLine: di + 1,
          newLine: ai + 1,
          leftText: a[di],
          rightText: b[ai],
        });
      } else if (di !== undefined) {
        rows.push({
          kind: "del",
          oldLine: di + 1,
          newLine: null,
          leftText: a[di],
          rightText: null,
        });
      } else if (ai !== undefined) {
        rows.push({
          kind: "add",
          oldLine: null,
          newLine: ai + 1,
          leftText: null,
          rightText: b[ai],
        });
      }
    }
  }

  for (let k = 0; k < s; k++) {
    const ai = n - s + k;
    const bi = m - s + k;
    rows.push({
      kind: "ctx",
      oldLine: ai + 1,
      newLine: bi + 1,
      leftText: a[ai],
      rightText: b[bi],
    });
  }

  return rows;
}

function buildDisplayChunks(rows: SplitRow[], expandAll: boolean): DisplayChunk[] {
  if (expandAll || rows.length === 0) {
    return [{ type: "rows", id: "all", rows }];
  }
  const CONTEXT = 3;
  const keep = new Uint8Array(rows.length);
  for (let i = 0; i < rows.length; i++) {
    if (rows[i].kind !== "ctx") {
      const start = Math.max(0, i - CONTEXT);
      const end = Math.min(rows.length - 1, i + CONTEXT);
      for (let k = start; k <= end; k++) keep[k] = 1;
    }
  }

  // If no changes found in rows, show everything
  if (!keep.some((v) => v === 1)) {
    return [{ type: "rows", id: "all-ctx", rows }];
  }

  const chunks: DisplayChunk[] = [];
  let i = 0;
  while (i < rows.length) {
    const isKeep = keep[i] === 1;
    let j = i;
    while (j < rows.length && (keep[j] === 1) === isKeep) j++;
    const slice = rows.slice(i, j);
    if (!isKeep && slice.length > 3) {
      chunks.push({ type: "collapsed", id: `c-${i}`, rows: slice });
    } else {
      chunks.push({ type: "rows", id: `r-${i}`, rows: slice });
    }
    i = j;
  }
  return chunks;
}

export default function SplitDiffModal({
  sessionId,
  repo,
  file,
  files,
  busy,
  onSelectFile,
  onReviewFile,
  onReviewHunk,
  onClose,
}: {
  sessionId: string;
  repo: RepoDiff;
  file: DiffFile;
  files: DiffFile[];
  busy: boolean;
  onSelectFile: (path: string) => void;
  onReviewFile: (path: string, action: "accept" | "reject") => void;
  onReviewHunk?: (
    path: string,
    hunkIndex: number,
    action: "accept" | "reject",
  ) => void;
  onClose: () => void;
}) {
  const [pair, setPair] = useState<FileDiffPair | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [expandAll, setExpandAll] = useState(false);
  const [expandedIds, setExpandedIds] = useState<Record<string, boolean>>({});
  const [viewMode, setViewMode] = useState<"split" | "unified">(() =>
    typeof window !== "undefined" && window.innerWidth < 768
      ? "unified"
      : "split",
  );

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    setExpandedIds({});
    api
      .threadFileContents(sessionId, repo.repo, file.path)
      .then((res) => {
        if (!cancelled) setPair(res);
      })
      .catch((e) => {
        if (!cancelled) setError(String(e));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [sessionId, repo.repo, file.path, file.additions, file.deletions]);

  const rows = useMemo(() => {
    if (!pair || pair.binary) return [];
    return buildSplitRows(pair.beforeText, pair.afterText);
  }, [pair]);

  const chunks = useMemo(
    () => buildDisplayChunks(rows, expandAll),
    [rows, expandAll],
  );

  const curIdx = files.findIndex((f) => f.path === file.path);
  const prevFile = curIdx > 0 ? files[curIdx - 1] : null;
  const nextFile =
    curIdx >= 0 && curIdx < files.length - 1 ? files[curIdx + 1] : null;

  return (
    <div
      data-testid="split-diff-modal"
      className="fixed inset-0 z-50 flex flex-col bg-[#0a0a0c] text-zinc-100"
    >
      {/* Top Toolbar */}
      <div className="flex flex-wrap items-center gap-2 border-b border-white/10 bg-[#121216] px-4 py-2.5 text-xs">
        <Columns2 size={14} className="text-sky-400" />
        <span className="font-semibold text-zinc-100">
          {repo.repoName || repo.repo}
        </span>
        {repo.mode === "inplace" ? (
          <Badge tone="amber">In-place Snapshot</Badge>
        ) : (
          <Badge tone="zinc">Worktree</Badge>
        )}
        <span className="truncate font-mono text-xs text-zinc-300">
          {file.oldPath ? `${file.oldPath} → ${file.path}` : file.path}
        </span>
        <span className="font-mono text-[11px]">
          <span className="text-emerald-400">+{file.additions}</span>{" "}
          <span className="text-red-400">-{file.deletions}</span>
        </span>

        <div className="ml-auto flex items-center gap-1.5">
          <button
            className={btn}
            disabled={!prevFile}
            onClick={() => prevFile && onSelectFile(prevFile.path)}
            title="Previous changed file"
          >
            <ChevronLeft size={12} /> Prev
          </button>
          <span className="px-1 font-mono text-[11px] text-zinc-500">
            {curIdx >= 0 ? `${curIdx + 1}/${files.length}` : ""}
          </span>
          <button
            className={btn}
            disabled={!nextFile}
            onClick={() => nextFile && onSelectFile(nextFile.path)}
            title="Next changed file"
          >
            Next <ChevronRight size={12} />
          </button>

          <button
            data-testid="diff-view-mode-btn"
            className={btn}
            onClick={() =>
              setViewMode((v) => (v === "split" ? "unified" : "split"))
            }
            title="Switch between 2-column Split diff and 1-column Mobile Unified Hunk cards"
          >
            {viewMode === "split" ? "Unified Hunks" : "2-Col Split"}
          </button>

          <button
            data-testid="split-diff-expand-btn"
            className={btn}
            onClick={() => setExpandAll((v) => !v)}
            title={
              expandAll
                ? "Collapse unchanged context"
                : "Show entire file side-by-side"
            }
          >
            {expandAll ? <Minimize2 size={12} /> : <Maximize2 size={12} />}
            {expandAll ? "Collapse Context" : "Expand Full File"}
          </button>

          <button
            className="inline-flex items-center gap-1 rounded border border-red-500/30 bg-red-500/10 px-2.5 py-1 text-[11px] font-medium text-red-200 hover:bg-red-500/20 disabled:opacity-40"
            disabled={busy || Boolean(repo.activeLease)}
            onClick={() => onReviewFile(file.path, "reject")}
          >
            <X size={11} /> Reject File
          </button>

          {file.reviewStatus === "accepted" ? (
            <Badge tone="green">Approved (unstaged)</Badge>
          ) : (
            <button
              className="inline-flex items-center gap-1 rounded border border-emerald-500/40 bg-emerald-500/15 px-2.5 py-1 text-[11px] font-medium text-emerald-200 hover:bg-emerald-500/25 disabled:opacity-40"
              disabled={busy || Boolean(repo.activeLease)}
              onClick={() => onReviewFile(file.path, "accept")}
            >
              <Check size={11} /> Approve File
            </button>
          )}

          <button
            data-testid="split-diff-close-btn"
            className={btn}
            onClick={onClose}
            title="Close split diff (Esc)"
          >
            <X size={12} /> Close
          </button>
        </div>
      </div>

      {/* Column Headers (Split mode only) */}
      {viewMode === "split" && (
        <div className="grid grid-cols-2 border-b border-white/10 bg-[#16161b] text-[11px] font-medium text-zinc-400">
          <div className="flex items-center justify-between border-r border-white/10 px-4 py-1.5">
            <span className="truncate font-mono text-zinc-300">
              {file.oldPath || file.path}
            </span>
            <span className="rounded bg-red-500/10 px-1.5 py-0.5 text-[10px] text-red-300">
              Before (Old)
            </span>
          </div>
          <div className="flex items-center justify-between px-4 py-1.5">
            <span className="truncate font-mono text-zinc-300">{file.path}</span>
            <span className="rounded bg-emerald-500/10 px-1.5 py-0.5 text-[10px] text-emerald-300">
              Modified (New)
            </span>
          </div>
        </div>
      )}

      {/* Body */}
      <div className="min-h-0 flex-1 overflow-auto font-mono text-[12px]">
        {loading ? (
          <div className="flex h-full items-center justify-center text-xs text-zinc-500">
            Loading diff…
          </div>
        ) : error ? (
          <div className="p-6 text-xs text-red-300">{error}</div>
        ) : pair?.binary ? (
          <div className="p-6 text-xs text-zinc-400">
            Binary or large file (&gt;2 MB). Use Approve File or Reject File
            above.
          </div>
        ) : viewMode === "unified" ? (
          <div className="space-y-3 p-3">
            {(file.hunks ?? []).length === 0 ? (
              <div className="rounded-lg border border-white/10 bg-white/[0.02] p-4 text-xs text-zinc-400">
                No individual hunks available (use Approve File / Reject File above).
              </div>
            ) : (
              (file.hunks ?? []).map((h, hi) => (
                <div
                  key={`${file.path}-uh-${hi}`}
                  data-testid={`unified-hunk-card-${hi}`}
                  className="overflow-hidden rounded-lg border border-white/10 bg-[#131318]"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2 border-b border-white/10 bg-black/40 px-3 py-2 font-sans text-[11px]">
                    <span className="font-mono text-sky-300">
                      Hunk #{hi + 1} · {h.header}
                    </span>
                    {onReviewHunk && (
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          data-testid={`unified-hunk-reject-${hi}`}
                          disabled={busy || Boolean(repo.activeLease)}
                          onClick={() => onReviewHunk(file.path, hi, "reject")}
                          className="inline-flex items-center gap-1 rounded border border-red-500/30 bg-red-500/10 px-2.5 py-1 text-[11px] font-medium text-red-200 hover:bg-red-500/20 disabled:opacity-40"
                        >
                          <X size={11} /> Reject Hunk
                        </button>
                        <button
                          type="button"
                          data-testid={`unified-hunk-accept-${hi}`}
                          disabled={busy || Boolean(repo.activeLease)}
                          onClick={() => onReviewHunk(file.path, hi, "accept")}
                          className="inline-flex items-center gap-1 rounded border border-emerald-500/40 bg-emerald-500/15 px-2.5 py-1 text-[11px] font-medium text-emerald-200 hover:bg-emerald-500/25 disabled:opacity-40"
                        >
                          <Check size={11} /> Approve Hunk
                        </button>
                      </div>
                    )}
                  </div>
                  <div className="overflow-x-auto p-2 text-[11.5px] leading-5">
                    {h.lines.map((line, li) => (
                      <div
                        key={li}
                        className={`whitespace-pre px-2 ${
                          line.kind === "add"
                            ? "bg-emerald-500/15 text-emerald-100"
                            : line.kind === "del"
                              ? "bg-red-500/15 text-red-100"
                              : "text-zinc-300"
                        }`}
                      >
                        <span className="mr-2 inline-block w-3 select-none opacity-60">
                          {line.kind === "add"
                            ? "+"
                            : line.kind === "del"
                              ? "-"
                              : " "}
                        </span>
                        {line.text}
                      </div>
                    ))}
                  </div>
                </div>
              ))
            )}
          </div>
        ) : (
          <table className="w-full table-fixed border-collapse">
            <colgroup>
              <col className="w-12" />
              <col className="w-[calc(50%-3rem)]" />
              <col className="w-12" />
              <col className="w-[calc(50%-3rem)]" />
            </colgroup>
            <tbody>
              {chunks.map((chunk) => {
                if (chunk.type === "collapsed" && !expandedIds[chunk.id]) {
                  return (
                    <tr
                      key={chunk.id}
                      className="border-y border-white/10 bg-sky-500/[0.06] text-center"
                    >
                      <td colSpan={4} className="py-1">
                        <button
                          type="button"
                          onClick={() =>
                            setExpandedIds((m) => ({ ...m, [chunk.id]: true }))
                          }
                          className="rounded px-3 py-0.5 font-sans text-[11px] font-medium text-sky-300 hover:bg-sky-500/15 hover:text-sky-200"
                        >
                          Show {chunk.rows.length} more lines
                        </button>
                      </td>
                    </tr>
                  );
                }

                return chunk.rows.map((r, i) => {
                  const span =
                    r.kind === "mod" &&
                    r.leftText !== null &&
                    r.rightText !== null
                      ? inlineSpan(r.leftText, r.rightText)
                      : null;

                  const leftCellBg =
                    r.kind === "del" || r.kind === "mod"
                      ? "bg-red-500/14 text-red-100"
                      : r.kind === "add"
                        ? "bg-white/[0.015] text-zinc-700"
                        : "text-zinc-300";

                  const rightCellBg =
                    r.kind === "add" || r.kind === "mod"
                      ? "bg-emerald-500/14 text-emerald-100"
                      : r.kind === "del"
                        ? "bg-white/[0.015] text-zinc-700"
                        : "text-zinc-300";

                  return (
                    <tr
                      key={`${chunk.id}-${i}`}
                      className="border-b border-white/[0.03]"
                    >
                      <td
                        className={`select-none border-r border-white/10 px-2 py-0.5 text-right text-[10px] ${
                          r.kind === "del" || r.kind === "mod"
                            ? "bg-red-500/15 text-red-300/80"
                            : "bg-black/20 text-zinc-600"
                        }`}
                      >
                        {r.oldLine ?? ""}
                      </td>
                      <td
                        className={`overflow-x-auto whitespace-pre-wrap break-all border-r border-white/10 px-3 py-0.5 leading-5 ${leftCellBg}`}
                      >
                        {span ? (
                          <>
                            <span>{span.aPre}</span>
                            {span.aMid && (
                              <span className="rounded-sm bg-red-500/35 text-red-50">
                                {span.aMid}
                              </span>
                            )}
                            <span>{span.aSuf}</span>
                          </>
                        ) : (
                          r.leftText ?? ""
                        )}
                      </td>
                      <td
                        className={`select-none border-r border-white/10 px-2 py-0.5 text-right text-[10px] ${
                          r.kind === "add" || r.kind === "mod"
                            ? "bg-emerald-500/15 text-emerald-300/80"
                            : "bg-black/20 text-zinc-600"
                        }`}
                      >
                        {r.newLine ?? ""}
                      </td>
                      <td
                        className={`overflow-x-auto whitespace-pre-wrap break-all px-3 py-0.5 leading-5 ${rightCellBg}`}
                      >
                        {span ? (
                          <>
                            <span>{span.bPre}</span>
                            {span.bMid && (
                              <span className="rounded-sm bg-emerald-500/35 text-emerald-50">
                                {span.bMid}
                              </span>
                            )}
                            <span>{span.bSuf}</span>
                          </>
                        ) : (
                          r.rightText ?? ""
                        )}
                      </td>
                    </tr>
                  );
                });
              })}
            </tbody>
          </table>
        )}
      </div>
    </div>
  );
}
