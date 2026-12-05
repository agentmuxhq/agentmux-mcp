import {
  Component,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { Renderer } from "@openuidev/react-lang";
import { Code2, Sparkles } from "lucide-react";
import { api, inTauri, type Message } from "../lib/api";
import {
  agentmuxOpenUILibrary,
  UiBlockContext,
  type UiBlockStatus,
} from "../lib/openui/library";

class OpenUIErrorBoundary extends Component<
  { fallback: ReactNode; children: ReactNode },
  { error: Error | null }
> {
  state: { error: Error | null } = { error: null };
  static getDerivedStateFromError(error: Error) {
    return { error };
  }
  render() {
    if (this.state.error) {
      return (
        <div className="space-y-2 rounded-lg border border-red-500/20 bg-red-500/5 p-3 text-xs text-red-200">
          <div>Failed to render OpenUI block: {this.state.error.message}</div>
          {this.props.fallback}
        </div>
      );
    }
    return this.props.children;
  }
}

export type SubmitUiActionFn = (params: {
  message: Message;
  blockIndex: number;
  actionName: string;
  summary: string;
  formState: Record<string, unknown>;
}) => Promise<string | null>;

export default function OpenUIBlock({
  code,
  message,
  blockIndex = 0,
  sessionId,
  onSubmitUiAction,
  onUiStateChanged,
}: {
  code: string;
  message?: Message;
  blockIndex?: number;
  sessionId?: string | null;
  onSubmitUiAction?: SubmitUiActionFn;
  onUiStateChanged?: () => void;
}) {
  const persisted = message?.uiStates?.[String(blockIndex)];
  const [status, setStatus] = useState<UiBlockStatus>(persisted?.status ?? "idle");
  const [resultNote, setResultNote] = useState<string | null>(
    persisted?.resultNote ?? null,
  );
  const [showSource, setShowSource] = useState(false);
  const [actionErr, setActionErr] = useState<string | null>(null);
  const latestStateRef = useRef<Record<string, unknown>>(
    (persisted?.formState as Record<string, unknown> | undefined) ?? {},
  );
  const saveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    if (persisted?.status) setStatus(persisted.status);
    if (persisted?.resultNote !== undefined) setResultNote(persisted.resultNote);
    if (persisted?.formState) {
      latestStateRef.current = persisted.formState as Record<string, unknown>;
    }
  }, [persisted?.status, persisted?.resultNote, persisted?.formState]);

  useEffect(() => {
    return () => {
      if (saveTimerRef.current) clearTimeout(saveTimerRef.current);
    };
  }, []);

  const persistState = (
    formState: Record<string, unknown>,
    nextStatus: UiBlockStatus,
    ticketId?: string | null,
    note?: string | null,
    reloadAfter = true,
  ) => {
    if (!message?.id || !inTauri()) return Promise.resolve();
    return api
      .saveUiState(message.id, blockIndex, formState, nextStatus, ticketId, note)
      .then(() => {
        if (reloadAfter) onUiStateChanged?.();
      })
      .catch(() => {});
  };

  const toolProvider = useMemo(
    () => ({
      mux_usage: async (args: Record<string, unknown>) =>
        await api.providerUsage(
          typeof args.agent === "string" ? args.agent : undefined,
          Boolean(args.refresh),
        ),
      mux_ping: async (args: Record<string, unknown>) =>
        await api.providerHealth(
          typeof args.agent === "string" ? args.agent : undefined,
          Boolean(args.refresh),
        ),
      mux_system_status: async () => await api.systemStatus(),
      mux_thread_diff: async () =>
        sessionId ? await api.threadDiff(sessionId) : { files: [], totalFiles: 0 },
      mux_approve_thread: async (args: Record<string, unknown>) => {
        if (!sessionId) throw new Error("No active thread");
        return await api.approveThread(
          sessionId,
          (args.action as "approve" | "revise" | "reject") ?? "approve",
          typeof args.instruction === "string" ? args.instruction : undefined,
          args.useWorktree !== false,
        );
      },
      mux_review_file: async (args: Record<string, unknown>) => {
        if (!sessionId) throw new Error("No active thread");
        return await api.reviewFile(
          sessionId,
          String(args.repo ?? ""),
          String(args.path ?? ""),
          args.action === "reject" ? "reject" : "accept",
        );
      },
    }),
    [sessionId],
  );

  const rawCodeFallback = (
    <pre className="overflow-x-auto rounded-md border border-white/10 bg-black/50 p-3 font-mono text-[11px] text-zinc-300">
      <code>{code}</code>
    </pre>
  );

  return (
    <div className="my-2.5 space-y-2 rounded-lg border border-white/10 bg-[#121212] p-2.5">
      <div className="flex items-center gap-2 text-[10.5px] text-zinc-500">
        <Sparkles size={11} className="text-sky-400" />
        <span className="font-medium text-zinc-400">Interactive UI</span>
        <div className="ml-auto flex items-center gap-2">
          <button
            type="button"
            onClick={() => setShowSource((s) => !s)}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10.5px] text-zinc-500 hover:bg-white/10 hover:text-zinc-200"
          >
            <Code2 size={11} /> {showSource ? "Hide source" : "Code"}
          </button>
        </div>
      </div>

      {showSource ? (
        rawCodeFallback
      ) : (
        <UiBlockContext.Provider value={{ status, resultNote }}>
          <OpenUIErrorBoundary fallback={rawCodeFallback}>
            <Renderer
              library={agentmuxOpenUILibrary}
              response={code}
              initialState={persisted?.formState}
              toolProvider={toolProvider}
              onStateUpdate={(nextState) => {
                latestStateRef.current = nextState;
                if (!message?.id || !inTauri()) return;
                if (saveTimerRef.current) clearTimeout(saveTimerRef.current);
                saveTimerRef.current = setTimeout(() => {
                  void persistState(nextState, status, null, null, false);
                }, 300);
              }}
              onAction={async (ev) => {
                setActionErr(null);
                const formState =
                  (ev.formState as Record<string, unknown> | undefined) ??
                  latestStateRef.current ??
                  {};
                latestStateRef.current = formState;

                if (ev.type === "CopyText") {
                  const text = String(ev.params?.text ?? "");
                  navigator.clipboard?.writeText(text).catch(() => {});
                  return;
                }

                if (ev.type === "open_url") {
                  const url = String(ev.params?.url ?? "");
                  if (/^https?:\/\//i.test(url)) {
                    navigator.clipboard?.writeText(url).catch(() => {});
                    setResultNote(`Copied link: ${url}`);
                  }
                  return;
                }

                if (ev.type === "RejectDraft") {
                  const reason = String(
                    ev.params?.reason ?? "Discarded by user",
                  );
                  setStatus("rejected");
                  setResultNote(reason);
                  await persistState(formState, "rejected", null, reason);
                  return;
                }

                if (
                  ev.type === "SubmitDraft" ||
                  ev.type === "continue_conversation"
                ) {
                  if (status === "submitting" || status === "submitted") return;
                  const actionName =
                    ev.type === "SubmitDraft"
                      ? String(ev.params?.actionName ?? "submit_draft")
                      : "continue_conversation";
                  const summary =
                    ev.type === "SubmitDraft"
                      ? String(ev.params?.summary ?? ev.humanFriendlyMessage)
                      : String(ev.humanFriendlyMessage);

                  setStatus("submitting");
                  setResultNote(`Sending to agent (${summary})…`);
                  try {
                    let ticketId: string | null = null;
                    if (message && onSubmitUiAction) {
                      ticketId = await onSubmitUiAction({
                        message,
                        blockIndex,
                        actionName,
                        summary,
                        formState,
                      });
                    }
                    const nextStatus: UiBlockStatus = ticketId
                      ? "submitting"
                      : "submitted";
                    await persistState(
                      formState,
                      nextStatus,
                      ticketId,
                      ticketId
                        ? `Dispatched (${ticketId}) — waiting for agent confirmation`
                        : summary,
                    );
                    if (!ticketId) setStatus("submitted");
                  } catch (err) {
                    const msg = String(err);
                    setStatus("error");
                    setActionErr(msg);
                    setResultNote(msg);
                    await persistState(formState, "error", null, msg);
                  }
                }
              }}
            />
          </OpenUIErrorBoundary>
        </UiBlockContext.Provider>
      )}

      {actionErr && (
        <div className="rounded border border-red-500/20 bg-red-500/10 px-2.5 py-1.5 text-[11px] text-red-200">
          {actionErr}
        </div>
      )}
    </div>
  );
}
