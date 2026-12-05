import { useEffect, useState } from "react";
import { Check, HelpCircle, SkipForward, Sparkles } from "lucide-react";
import { api, type PlanQuestion, type ThreadPlan } from "../lib/api";
import { Badge, btn, btnPrimary } from "./ui";

type ChoiceState = {
  mode: "option" | "custom" | "skip" | "none";
  optionLabel?: string;
  customText?: string;
};

export default function PlanQuestionsCard({
  plan,
  compact = false,
  onUpdated,
  onOpenPlan,
}: {
  plan: ThreadPlan;
  compact?: boolean;
  onUpdated?: (updated: ThreadPlan) => void;
  onOpenPlan?: () => void;
}) {
  const questions: PlanQuestion[] = plan.questions ?? [];
  const [drafts, setDrafts] = useState<Record<string, ChoiceState>>({});
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [doneMsg, setDoneMsg] = useState<string | null>(null);

  useEffect(() => {
    const init: Record<string, ChoiceState> = {};
    for (const q of questions) {
      if (q.status === "skipped" || q.answer === "__skipped__") {
        init[q.id] = { mode: "skip" };
      } else if (q.status === "answered" && q.answer) {
        if (q.customText) {
          init[q.id] = {
            mode: "custom",
            customText: q.customText,
          };
        } else {
          init[q.id] = { mode: "option", optionLabel: q.answer };
        }
      } else {
        // Pre-highlight nothing or let user pick consciously
        init[q.id] = { mode: "none" };
      }
    }
    setDrafts(init);
  }, [plan.id, plan.updatedAt]); // eslint-disable-line react-hooks/exhaustive-deps

  if (questions.length === 0) return null;

  const isResolved = (q: PlanQuestion) => {
    const d = drafts[q.id];
    if (!d) return q.status === "answered" || q.status === "skipped";
    if (d.mode === "option") return Boolean(d.optionLabel);
    if (d.mode === "custom") return Boolean(d.customText?.trim());
    if (d.mode === "skip") return true;
    return false;
  };

  const resolvedCount = questions.filter(isResolved).length;
  const allResolved = resolvedCount === questions.length;
  const anyPendingInDb = questions.some((q) => q.status === "pending");

  const buildPayload = () =>
    questions
      .map((q) => {
        const d = drafts[q.id];
        if (!d || d.mode === "none") return null;
        if (d.mode === "skip") {
          return { id: q.id, skipped: true };
        }
        if (d.mode === "custom" && d.customText?.trim()) {
          return {
            id: q.id,
            answer: d.customText.trim(),
            customText: d.customText.trim(),
          };
        }
        if (d.mode === "option" && d.optionLabel) {
          return { id: q.id, answer: d.optionLabel };
        }
        return null;
      })
      .filter((x): x is NonNullable<typeof x> => x !== null);

  const submit = async (refine: boolean) => {
    const payload = buildPayload();
    if (payload.length === 0) return;
    setBusy(true);
    setErr(null);
    setDoneMsg(null);
    try {
      const res = await api.answerPlanQuestions(plan.id, payload, refine);
      onUpdated?.(res.plan);
      setDoneMsg(
        res.refinementTicket
          ? `Answers saved — finalizing plan (${res.refinementTicket})`
          : res.pendingQuestions === 0
            ? "All questions resolved — plan is ready to implement."
            : `Saved (${res.pendingQuestions} remaining).`,
      );
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      data-testid={`plan-questions-card-${plan.id}`}
      className="rounded-xl border border-amber-500/30 bg-[#171510] p-3.5 text-xs"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-white/10 pb-2">
        <div className="flex items-center gap-1.5 font-semibold text-amber-200">
          <HelpCircle size={14} className="shrink-0 text-amber-400" />
          <span>
            {anyPendingInDb
              ? `Clarify before finalizing: ${plan.title}`
              : `Clarifications resolved: ${plan.title}`}
          </span>
        </div>
        <div className="flex items-center gap-1.5">
          <Badge tone={allResolved ? "green" : "amber"}>
            {resolvedCount}/{questions.length} answered
          </Badge>
          {onOpenPlan && (
            <button type="button" className={btn} onClick={onOpenPlan}>
              Open in Plans
            </button>
          )}
        </div>
      </div>

      <div className={`mt-3 space-y-3 ${compact ? "max-h-[420px] overflow-y-auto pr-1" : ""}`}>
        {questions.map((q, idx) => {
          const d = drafts[q.id] ?? { mode: "none" };
          const opts = (q.options ?? []).slice(0, 3);
          return (
            <div
              key={q.id}
              data-testid={`plan-question-${q.id}`}
              className="rounded-lg border border-white/10 bg-black/35 p-2.5"
            >
              <div className="flex items-start justify-between gap-2">
                <div className="font-medium text-zinc-100">
                  {idx + 1}. {q.prompt}
                </div>
                <button
                  type="button"
                  data-testid={`plan-question-skip-${q.id}`}
                  onClick={() =>
                    setDrafts((prev) => ({
                      ...prev,
                      [q.id]: { mode: "skip" },
                    }))
                  }
                  className={`inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[10px] transition ${
                    d.mode === "skip"
                      ? "bg-zinc-600/40 text-zinc-200"
                      : "text-zinc-500 hover:bg-white/5 hover:text-zinc-300"
                  }`}
                >
                  <SkipForward size={10} /> Skip
                </button>
              </div>

              {q.context && (
                <div className="mt-1 text-[11px] leading-relaxed text-zinc-400">
                  {q.context}
                </div>
              )}

              <div className="mt-2 space-y-1">
                {opts.map((opt, oi) => {
                  const chosen =
                    d.mode === "option" && d.optionLabel === opt.label;
                  return (
                    <button
                      key={opt.id || oi}
                      type="button"
                      data-testid={`plan-question-${q.id}-opt-${oi}`}
                      onClick={() =>
                        setDrafts((prev) => ({
                          ...prev,
                          [q.id]: { mode: "option", optionLabel: opt.label },
                        }))
                      }
                      className={`flex w-full items-start gap-2 rounded-md border px-2.5 py-1.5 text-left transition ${
                        chosen
                          ? "border-emerald-400/50 bg-emerald-500/15 text-white"
                          : opt.recommended
                            ? "border-white/15 bg-white/[0.04] text-zinc-200 hover:border-emerald-400/35"
                            : "border-white/10 bg-black/25 text-zinc-300 hover:border-white/25"
                      }`}
                    >
                      <span
                        className={`mt-0.5 flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded-full border ${
                          chosen
                            ? "border-emerald-400 bg-emerald-500 text-black"
                            : "border-zinc-600"
                        }`}
                      >
                        {chosen && <Check size={9} strokeWidth={3} />}
                      </span>
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-1.5 font-medium">
                          <span>{opt.label}</span>
                          {opt.recommended && (
                            <Badge tone="green">Recommended</Badge>
                          )}
                        </div>
                        {opt.description && (
                          <div className="mt-0.5 text-[10.5px] text-zinc-400">
                            {opt.description}
                          </div>
                        )}
                      </div>
                    </button>
                  );
                })}

                {q.allowCustom !== false && (
                  <div
                    className={`flex items-center gap-2 rounded-md border px-2.5 py-1 transition ${
                      d.mode === "custom"
                        ? "border-sky-400/50 bg-sky-500/10"
                        : "border-white/10 bg-black/25"
                    }`}
                  >
                    <span className="shrink-0 text-[10.5px] font-medium text-zinc-400">
                      4. Custom:
                    </span>
                    <input
                      data-testid={`plan-question-${q.id}-custom`}
                      value={d.customText ?? ""}
                      onFocus={() =>
                        setDrafts((prev) => ({
                          ...prev,
                          [q.id]: {
                            mode: "custom",
                            customText: prev[q.id]?.customText ?? "",
                          },
                        }))
                      }
                      onChange={(e) =>
                        setDrafts((prev) => ({
                          ...prev,
                          [q.id]: {
                            mode: "custom",
                            customText: e.target.value,
                          },
                        }))
                      }
                      placeholder="Type your own decision…"
                      className="min-w-0 flex-1 select-text bg-transparent py-0.5 text-[11px] text-zinc-100 outline-none placeholder:text-zinc-600"
                    />
                  </div>
                )}
              </div>
            </div>
          );
        })}
      </div>

      {err && <div className="mt-2 text-[11px] text-red-300">{err}</div>}
      {doneMsg && (
        <div className="mt-2 text-[11px] text-emerald-300">{doneMsg}</div>
      )}

      <div className="mt-3 flex flex-wrap items-center justify-between gap-2 border-t border-white/10 pt-2.5">
        <span className="text-[10.5px] text-zinc-400">
          {allResolved
            ? "Ready — submit to refine & unlock implementation."
            : "Answer or skip every question above to unlock Implement."}
        </span>
        <div className="flex items-center gap-1.5">
          {!allResolved && resolvedCount > 0 && (
            <button
              type="button"
              className={btn}
              disabled={busy}
              onClick={() => submit(false)}
            >
              Save Partial
            </button>
          )}
          <button
            type="button"
            data-testid={`submit-plan-questions-${plan.id}`}
            className={btnPrimary}
            disabled={busy || !allResolved}
            onClick={() => submit(true)}
          >
            <Sparkles size={11} />{" "}
            {busy ? "Finalizing…" : "Submit & Finalize Plan"}
          </button>
        </div>
      </div>
    </div>
  );
}
