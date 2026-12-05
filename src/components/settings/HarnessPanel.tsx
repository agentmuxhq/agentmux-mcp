import { useEffect, useState } from "react";
import { api } from "../../lib/api";
import { btn } from "../ui";

const RESUME_TOGGLES: {
  key: string;
  title: string;
  desc: string;
  defaultOn: boolean;
}[] = [
  {
    key: "resume.enabled",
    title: "Master Session Resumption",
    desc: "Deliver follow-up turns into each agent's existing conversation (--resume) with compact deltas instead of cold restarts.",
    defaultOn: true,
  },
  {
    key: "resume.agent_sessions",
    title: "AgentMux-owned Sessions (Cursor & Gemini)",
    desc: "Keep one native Cursor chatId / Gemini session UUID per thread and resume it across turns.",
    defaultOn: true,
  },
  {
    key: "resume.codex_desktop",
    title: "Codex Desktop / ChatGPT Conversations",
    desc: "Resume linked Codex threads automatically when Codex desktop isn't holding the single-writer lock.",
    defaultOn: true,
  },
  {
    key: "resume.claude_code",
    title: "Claude Code Interactive Chats",
    desc: "Allow AgentMux to resume your open Claude Code sessions (off by default unless opted in).",
    defaultOn: false,
  },
  {
    key: "resume.gemini_cli",
    title: "Gemini CLI Interactive Chats",
    desc: "Allow AgentMux to resume user-started Gemini CLI chats (off by default unless opted in).",
    defaultOn: false,
  },
];

export default function HarnessPanel({
  settings,
  onSaved,
}: {
  settings: Record<string, string | null>;
  onSaved: () => void;
}) {
  const [maxAge, setMaxAge] = useState(
    settings["resume.owned_max_age_hours"] ?? "24",
  );
  const [msg, setMsg] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    setMaxAge(settings["resume.owned_max_age_hours"] ?? "24");
  }, [settings]);

  const isOn = (key: string, defaultOn: boolean) => {
    const v = settings[key];
    if (v === null || v === undefined) return defaultOn;
    return v !== "off" && v !== "0" && v !== "false";
  };

  const toggle = async (key: string, next: boolean) => {
    setErr(null);
    setMsg(null);
    try {
      await api.setSetting(key, next ? "on" : "off");
      onSaved();
    } catch (e) {
      setErr(String(e));
    }
  };

  const saveTtl = async () => {
    setErr(null);
    setMsg(null);
    try {
      await api.setSetting("resume.owned_max_age_hours", maxAge || "24");
      setMsg("Saved session TTL.");
      onSaved();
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

      <div className="space-y-2">
        <div className="text-[11px] font-semibold uppercase tracking-wide text-zinc-500">
          Session Resumption
        </div>
        {RESUME_TOGGLES.map((t) => {
          const checked = isOn(t.key, t.defaultOn);
          return (
            <label
              key={t.key}
              className="flex cursor-pointer items-start gap-2.5 rounded-lg border border-white/10 bg-black/20 p-3 hover:border-white/20"
            >
              <input
                type="checkbox"
                checked={checked}
                onChange={(e) => toggle(t.key, e.target.checked)}
                className="mt-0.5"
              />
              <div className="min-w-0 flex-1">
                <div className="font-medium text-zinc-200">{t.title}</div>
                <div className="mt-0.5 text-[11px] leading-relaxed text-zinc-500">
                  {t.desc}
                </div>
              </div>
              <span className="font-mono text-[10px] text-zinc-600">
                {t.key}
              </span>
            </label>
          );
        })}
      </div>

      <div className="flex flex-wrap items-center gap-3 rounded-lg border border-white/10 bg-black/20 p-3">
        <div className="min-w-0 flex-1">
          <div className="font-medium text-zinc-200">
            Owned Session Warm TTL (hours)
          </div>
          <div className="text-[11px] text-zinc-500">
            Sessions older than this start fresh with a clean 4 KB brief instead
            of resuming a stale vendor cache.
          </div>
        </div>
        <input
          value={maxAge}
          onChange={(e) => setMaxAge(e.target.value.replace(/\D/g, ""))}
          className="w-20 select-text rounded-md border border-white/10 bg-black/40 px-2.5 py-1 text-right font-mono text-xs text-zinc-200 outline-none"
        />
        <button className={btn} onClick={saveTtl}>
          Save
        </button>
        {msg && <span className="w-full text-[11px] text-emerald-300">{msg}</span>}
      </div>
    </div>
  );
}
