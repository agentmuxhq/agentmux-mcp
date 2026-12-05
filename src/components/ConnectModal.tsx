import { useEffect, useState } from "react";
import { Check, Copy, KeyRound, Radio, RefreshCw, XCircle } from "lucide-react";
import {
  agentMeta,
  ago,
  api,
  getCatalog,
  isGrok,
  providerOf,
  providerState,
  type Detect,
  type GrokWebhook,
  type Overview,
  type ProviderHealth,
} from "../lib/api";
import TunnelPanel from "./TunnelPanel";
import { Avatar, Badge, Dot, Modal, btn, btnPrimary } from "./ui";
import { ask, promptText } from "./Dialogs";

interface Props {
  ov: Overview;
  initial?: string;
  /** connect: the full provider picker · edit: one provider or bot, nothing else · add: name a new Grok bot */
  scope?: "connect" | "edit" | "add";
  replies: Record<string, { status: string; text: string }>;
  health?: Record<string, ProviderHealth>;
  onRefreshHealth?: (force?: boolean) => void;
  onClose: () => void;
  onChanged: () => void;
}

// A wake that failed because the agent's CLI is signed out (same words AgentMux's core checks).
const signedOut = (t: string) =>
  /failed to authenticate|oauth|not logged in|please log ?in|\/login|invalid api key|unauthenticated|authentication required|login required|\b401\b|login has expired/i.test(
    t,
  );

export default function ConnectModal({
  ov,
  initial = "cursor",
  scope = "connect",
  replies,
  health: parentHealth,
  onRefreshHealth,
  onClose,
  onChanged,
}: Props) {
  // The tab is a provider type; a multi-instance one (Grok) has one entry per bot, picked separately.
  const [sel, setSel] = useState<string>(providerOf(initial)?.id ?? initial);
  const [bot, setBot] = useState(isGrok(initial) ? initial : "grok");
  const [mode, setMode] = useState(scope);
  const adding = mode === "add";
  const [newName, setNewName] = useState("");
  const [renameTo, setRenameTo] = useState("");
  const [detect, setDetect] = useState<Record<string, Detect>>({});
  const [localHealth, setLocalHealth] = useState<Record<string, ProviderHealth>>(
    parentHealth ?? {},
  );
  const [pinging, setPinging] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [ticket, setTicket] = useState<string | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  const [gk, setGk] = useState<GrokWebhook | null>(null);
  const [whUrl, setWhUrl] = useState("");
  const [whKey, setWhKey] = useState("");

  useEffect(() => {
    if (parentHealth) setLocalHealth((prev) => ({ ...parentHealth, ...prev }));
  }, [parentHealth]);

  const load = () =>
    api
      .detect()
      .then((d) => setDetect(Object.fromEntries(d.map((x) => [x.agent, x]))))
      .catch(() => {});
  const loadHealth = (agent?: string, refresh = false) => {
    setPinging(true);
    return api
      .providerHealth(agent, refresh)
      .then((hs) =>
        setLocalHealth((prev) => ({
          ...prev,
          ...Object.fromEntries(hs.map((x) => [x.agent, x])),
        })),
      )
      .catch(() => {})
      .finally(() => {
        setPinging(false);
        if (refresh) onRefreshHealth?.(false);
      });
  };
  useEffect(() => {
    load();
    loadHealth(scope === "edit" ? target : undefined, false);
  }, []);
  useEffect(() => {
    setMsg(null);
    setTicket(null);
  }, [sel]);

  useEffect(() => {
    setGk(null);
    if (sel === "grok")
      api
        .grokStatus(bot)
        .then(setGk)
        .catch(() => {});
  }, [sel, bot]);

  const bots = ov.providers.filter((x) => isGrok(x.id));
  const target = sel === "grok" ? bot : sel; // the agent this tab is configuring
  useEffect(() => {
    setRenameTo(agentMeta(target).name);
    // Only when the agent or its saved name changes: the overview refreshes every few seconds,
    // and resetting on every refresh wiped whatever the user was typing.
  }, [target, ov.providers.find((x) => x.id === target)?.name]);

  const p = ov.providers.find((x) => x.id === target);
  const d = detect[sel];
  const h = localHealth[target];
  const liveState = providerState(target, !!p?.connectedAt, d, h);
  const cat = providerOf(sel);
  const catalog = ov.catalog?.length ? ov.catalog : getCatalog();
  // Remote providers (Grok) and direct API providers are not registered via local CLI MCP config.
  const manual = !!cat?.remoteAccess || cat?.wake === "api";
  const handshake = !!p?.connectedAt;
  // The ping's answer: from this window's events, or by polling the vault when another AgentMux
  // process (the background service) is the one handling it.
  const [polled, setPolled] = useState<
    { status: string; text: string } | undefined
  >(undefined);
  useEffect(() => {
    setPolled(undefined);
    if (!ticket) return;
    const t = setInterval(() => {
      api
        .ticketStatus(ticket)
        .then((v) => {
          if (v && (v.status === "answered" || v.status === "failed")) {
            setPolled({ status: v.status, text: v.answer ?? "" });
            clearInterval(t);
          }
        })
        .catch(() => {});
    }, 2000);
    return () => clearInterval(t);
  }, [ticket]);
  const reply = ticket ? (replies[ticket] ?? polled) : undefined;
  const pingPrompt = `Check AgentMux: call mux_inbox and answer the test ping (${ticket ?? ""}) with mux_reply.`;
  const meta = agentMeta(target);

  const run = async (fn: () => Promise<string>, label: string) => {
    setBusy(true);
    setMsg(null);
    try {
      const text = await fn();
      setMsg({ ok: true, text });
    } catch (e) {
      setMsg({ ok: false, text: `${label} failed: ${e}` });
    } finally {
      setBusy(false);
      load();
      onChanged();
    }
  };

  const copy = (what: string, value: string) => {
    navigator.clipboard?.writeText(value).then(() => {
      setCopied(what);
      setTimeout(() => setCopied(null), 1500);
    });
  };

  const saveWebhook = async () => {
    setBusy(true);
    setMsg(null);
    try {
      setGk(await api.grokSave(bot, whUrl.trim(), whKey));
      setWhUrl("");
      setWhKey(""); // the key now lives only in the macOS Keychain
      setMsg({
        ok: true,
        text: "Webhook saved. The key is stored in the macOS Keychain, not in AgentMux's vault.",
      });
    } catch (e) {
      setMsg({ ok: false, text: `Save failed: ${e}` });
    } finally {
      setBusy(false);
      onChanged();
    }
  };

  const addBot = async () => {
    const name = newName.trim();
    if (!name || busy) return;
    setBusy(true);
    setMsg(null);
    try {
      const id = await api.addBot(name);
      setSel("grok");
      setBot(id);
      setNewName("");
      setMode("edit"); // straight into the new bot's own setup
      setMsg({
        ok: true,
        text: `Added ${name} (@${id}). Now give it a connector token and a routine below.`,
      });
    } catch (e) {
      setMsg({ ok: false, text: `${e}` });
    } finally {
      setBusy(false);
      onChanged();
    }
  };

  const tileState = (id: string, seen: boolean) => {
    const th = localHealth[id];
    return detect[id] || providerOf(id)?.remoteAccess || th
      ? providerState(id, seen, detect[id], th)
      : { label: "checking…", on: false, pulse: true, tone: "amber" as const };
  };
  const registered = manual || !!d?.configured;

  return (
    <Modal
      title={
        adding
          ? "Add a Grok bot"
          : mode === "edit"
            ? `Edit ${meta.name}`
            : "Connect a provider"
      }
      onClose={onClose}
    >
      {adding ? (
        <div className="space-y-3 text-sm">
          <div className="text-xs text-zinc-500">
            Each Grok bot is its own contact with its own token, webhook and
            inbox, so answers never mix. Name it, then set up its connector and
            routine.
          </div>
          <div className="flex gap-2">
            <input
              autoFocus
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && addBot()}
              placeholder="Bot name, e.g. Job Hunter"
              className="min-w-0 flex-1 select-text rounded-md border border-white/10 bg-black/40 px-2 py-1.5 text-xs text-zinc-200 outline-none focus:border-white/30"
            />
            <button
              className={btnPrimary}
              disabled={busy || !newName.trim()}
              onClick={addBot}
            >
              Add
            </button>
            <button className={btn} onClick={onClose}>
              Cancel
            </button>
          </div>
          {msg && (
            <pre className="whitespace-pre-wrap rounded-md bg-red-500/10 p-3 font-mono text-[11px] text-red-200">
              {msg.text}
            </pre>
          )}
        </div>
      ) : (
        <>
          {mode === "connect" && (
            <div className="mb-5 grid grid-cols-[repeat(auto-fill,minmax(120px,1fr))] gap-2">
              {catalog.map(({ id, name, multiInstance }) => {
                const group = ov.providers.filter((x) =>
                  multiInstance ? providerOf(x.id)?.id === id : x.id === id,
                );
                const st = tileState(
                  id,
                  group.some((x) => x.connectedAt),
                );
                return (
                  <button
                    key={id}
                    onClick={() => setSel(id)}
                    className={`flex flex-col items-center gap-2 rounded-lg border px-2 py-3 text-xs ${
                      sel === id
                        ? "border-white/30 bg-white/10"
                        : "border-white/10 hover:bg-white/5"
                    }`}
                  >
                    <Avatar id={id} size={32} />
                    <span className="font-medium">{name}</span>
                    <span className="flex items-center gap-1 text-[10px] text-zinc-500">
                      <Dot on={st.on} pulse={st.pulse} tone={st.tone} />
                      {st.label}
                    </span>
                  </button>
                );
              })}
            </div>
          )}

          <div className="space-y-4 text-sm">
            <div className="rounded-lg border border-white/10 p-3 text-xs">
              <div className="mb-2 flex flex-wrap items-center gap-2">
                <Dot
                  on={liveState.on}
                  pulse={liveState.pulse}
                  tone={liveState.tone}
                />
                <span className="font-display text-sm font-semibold">
                  {meta.name}
                </span>
                <Badge tone={liveState.tone}>{liveState.label}</Badge>
                <Badge tone={d?.installed ? "green" : "red"}>
                  {d?.installed ? "detected" : "not found"}
                </Badge>
                {!manual && (
                  <Badge tone={d?.configured ? "green" : "zinc"}>
                    {d?.configured ? "registered" : "not registered"}
                  </Badge>
                )}
                <Badge>
                  {p?.wakeKind === "cli"
                    ? "wake: headless CLI"
                    : p?.wakeKind === "api"
                      ? "wake: direct API"
                      : p?.wakeKind === "webhook"
                        ? "wake: webhook"
                        : "wake: inbox only"}
                </Badge>
                <button
                  type="button"
                  disabled={pinging}
                  onClick={() => loadHealth(target, true)}
                  title="Ping this provider now"
                  className="ml-auto inline-flex items-center gap-1 rounded border border-white/10 px-2 py-0.5 text-[10.5px] text-zinc-400 hover:bg-white/10 hover:text-zinc-200 disabled:opacity-40"
                >
                  <RefreshCw
                    size={11}
                    className={pinging ? "animate-spin" : ""}
                  />
                  {pinging ? "Pinging…" : "Ping"}
                </button>
              </div>
              {h?.detail && (
                <div
                  className={`mb-1.5 rounded px-2 py-1.5 text-[11px] leading-snug ${
                    liveState.tone === "red"
                      ? "bg-red-500/10 text-red-200"
                      : liveState.tone === "amber"
                        ? "bg-amber-500/10 text-amber-200"
                        : "bg-white/5 text-zinc-300"
                  }`}
                >
                  {h.detail}
                  {h.latencyMs > 0 && (
                    <span className="ml-2 font-mono text-[10px] text-zinc-500">
                      ({h.latencyMs}ms)
                    </span>
                  )}
                </div>
              )}
              <div className="text-zinc-500">{cat?.hint}</div>
              {d && (
                <div className="mt-1 break-all font-mono text-[11px] text-zinc-500">
                  {d.detail}
                </div>
              )}
            </div>

            {mode === "edit" && (
              <div className="flex flex-wrap items-center gap-2 text-xs">
                <span className="font-mono text-[11px] text-zinc-500">
                  @{target}
                </span>
                <input
                  value={renameTo}
                  onChange={(e) => setRenameTo(e.target.value)}
                  className="min-w-0 flex-1 select-text rounded-md border border-white/10 bg-black/40 px-2 py-1 text-[11px] text-zinc-200 outline-none focus:border-white/30"
                />
                <button
                  className={btn}
                  disabled={
                    busy || !renameTo.trim() || renameTo.trim() === meta.name
                  }
                  onClick={async () => {
                    if (
                      !(await ask({
                        title: "Rename for everyone?",
                        confirm: "Rename",
                        message: `Rename "${meta.name}" to "${renameTo.trim()}"?\n\nEveryone sees the new name, agents that worked with it get a notice, and ${isGrok(target) ? "the bot is told" : "it is told on its next run"}. Its address @${target} doesn't change.`,
                      }))
                    )
                      return;
                    api
                      .renameAgent(target, renameTo.trim())
                      .then(onChanged)
                      .catch((e) => setMsg({ ok: false, text: `${e}` }));
                  }}
                >
                  Rename
                </button>
                {isGrok(target) && target !== "grok" && (
                  <button
                    className={btn}
                    disabled={busy}
                    onClick={async () => {
                      if (
                        !(await ask({
                          title: `Remove ${meta.name}?`,
                          confirm: "Remove bot",
                          danger: true,
                          message: "Its token and webhook key are deleted.",
                        }))
                      )
                        return;
                      try {
                        await api.removeBot(target);
                        onChanged();
                        onClose();
                      } catch (e) {
                        setMsg({ ok: false, text: `${e}` });
                      }
                    }}
                  >
                    Remove bot
                  </button>
                )}
              </div>
            )}

            <div className="flex flex-wrap gap-2">
              {cat?.wake === "api" && (
                <button
                  className={h?.reachable ? btn : btnPrimary}
                  disabled={busy}
                  onClick={async () => {
                    const key = await promptText({
                      title: `Set API Key / Token for ${meta.name}`,
                      message:
                        "Stored strictly in macOS Keychain (never written to SQLite).",
                      placeholder: "sk-…",
                      confirm: "Save to Keychain",
                    });
                    if (!key?.trim()) return;
                    await run(async () => {
                      await api.saveProfileApiKey(target, key.trim(), null);
                      await loadHealth(target, true);
                      return `Saved API key in Keychain for @${target}.`;
                    }, "Save API Key");
                  }}
                >
                  <KeyRound size={13} /> Set API Key
                </button>
              )}
              {h?.status === "auth_error" && !isGrok(target) && cat?.wake !== "api" && (
                <button
                  className={btnPrimary}
                  disabled={busy}
                  onClick={() => {
                    if (p?.connectionMethod === "oauth") {
                      run(
                        async () => {
                          await api.startProfileOAuth(target, true);
                          await loadHealth(target, true);
                          return "OAuth sign-in completed.";
                        },
                        "OAuth sign-in",
                      );
                    } else if (p?.connectionMethod === "isolated_cli") {
                      run(
                        () => api.openIsolatedLogin(target),
                        "Re-authenticate",
                      );
                    } else {
                      run(() => api.openLogin(target), "Re-authenticate");
                    }
                  }}
                >
                  <KeyRound size={13} /> Re-authenticate
                </button>
              )}
              {h?.status === "waiting" && h.waitingTicket && (
                <button
                  className={btnPrimary}
                  disabled={busy}
                  onClick={() =>
                    run(
                      async () => {
                        await api.cancelTicket(h.waitingTicket!);
                        await loadHealth(target, true);
                        return `Cancelled waiting ticket ${h.waitingTicket}.`;
                      },
                      "Cancel ticket",
                    )
                  }
                >
                  <XCircle size={13} /> Cancel waiting ({h.waitingTicket})
                </button>
              )}
              {!manual && (
                <button
                  className={
                    !d?.configured && h?.status !== "auth_error"
                      ? btnPrimary
                      : btn
                  }
                  disabled={busy}
                  onClick={() =>
                    run(async () => {
                      const out = await api.connect(target);
                      await loadHealth(target, true);
                      return out;
                    }, d?.configured ? "Re-register" : "Connect")
                  }
                >
                  {d?.configured ? "Re-register" : "Register MCP"}
                </button>
              )}
              {!manual && d?.configured && (
                <button
                  className={btn}
                  disabled={busy}
                  onClick={() =>
                    run(async () => {
                      const out = await api.disconnect(target);
                      await loadHealth(target, true);
                      return out;
                    }, "Disconnect")
                  }
                >
                  Disconnect
                </button>
              )}
              <button
                className={
                  h?.reachable &&
                  h?.status !== "auth_error" &&
                  h?.status !== "waiting" &&
                  (manual || d?.configured)
                    ? btnPrimary
                    : btn
                }
                disabled={busy || (!manual && !registered) || h?.reachable === false}
                title={
                  h?.reachable === false
                    ? h.detail
                    : handshake
                      ? "Wake this agent and wait for a PONG reply"
                      : "Send test ping ticket"
                }
                onClick={async () => {
                  setMsg(null);
                  try {
                    setTicket(await api.ping(target));
                    loadHealth(target, false);
                  } catch (e) {
                    setMsg({ ok: false, text: `${e}` });
                    loadHealth(target, true);
                  }
                }}
              >
                <Radio size={13} /> Send test ping
              </button>
            </div>

            {msg && (
              <pre
                className={`whitespace-pre-wrap rounded-md p-3 font-mono text-[11px] ${msg.ok ? "bg-emerald-500/10 text-emerald-200" : "bg-red-500/10 text-red-200"}`}
              >
                {msg.text}
              </pre>
            )}

            {sel === "claude-desktop" && (
              <div className="space-y-2.5 rounded-lg border border-white/10 p-3 text-xs text-zinc-400">
                <div className="font-semibold text-zinc-200">
                  Using AgentMux from Claude Desktop
                </div>
                <div className="leading-relaxed">
                  Claude Desktop can&apos;t be woken automatically: it only
                  reads AgentMux when you chat with it. After <b>Connect</b>,
                  quit and reopen the Claude app. Then paste these into any
                  Claude chat:
                </div>
                {[
                  {
                    key: "check",
                    label: "1 · Check it works",
                    text: "Use AgentMux: call mux_whoami and tell me which agent you are and which room you're in.",
                    note: "It should say it's Claude Desktop. If it has no AgentMux tools, quit and reopen the Claude app, or click Re-register.",
                  },
                  {
                    key: "inbox",
                    label: "2 · Answer what's waiting",
                    text: "Check AgentMux: call mux_inbox and answer every question waiting for you with mux_reply (use each ticket id). Include anything only this chat has, like scripts or decisions.",
                    note: "Use this whenever AgentMux shows questions waiting for Claude Desktop, including test pings.",
                  },
                  {
                    key: "ask",
                    label: "3 · Hand work to another agent",
                    text: "Use AgentMux: call mux_contacts, then ask the right agent with mux_ask_peer and a short topic. Wait for its reply with mux_get_reply.",
                    note: "Replies come back in the same AgentMux thread; bots are woken with the answer.",
                  },
                ].map((x) => (
                  <div key={x.key}>
                    <div className="mb-1 text-zinc-300">{x.label}</div>
                    <div className="flex items-start gap-2 rounded bg-black/40 p-2 text-[11px] leading-relaxed text-zinc-300">
                      <span className="min-w-0 flex-1 select-text">
                        {x.text}
                      </span>
                      <button
                        onClick={() => copy(x.key, x.text)}
                        className="shrink-0 text-zinc-400 hover:text-white"
                        title="Copy"
                      >
                        {copied === x.key ? (
                          <Check size={14} />
                        ) : (
                          <Copy size={14} />
                        )}
                      </button>
                    </div>
                    <div className="mt-1 text-[11px] text-zinc-500">
                      {x.note}
                    </div>
                  </div>
                ))}
              </div>
            )}

            {d?.contextHook && (
              <label className="flex cursor-pointer items-start gap-2 rounded-lg border border-white/10 p-3 text-xs">
                <input
                  type="checkbox"
                  className="mt-0.5"
                  checked={!!d.options?.hook}
                  disabled={busy}
                  onChange={(e) =>
                    run(
                      () =>
                        api.setProviderOption(sel, "hook", e.target.checked),
                      "Hook",
                    )
                  }
                />
                <span className="text-zinc-300">
                  Tell {cat?.name} what&apos;s new each time you send a message
                  <span className="mt-0.5 block text-[11px] leading-relaxed text-zinc-500">
                    Adds a hook to{" "}
                    {sel === "gemini"
                      ? "~/.gemini/settings.json"
                      : "~/.claude/settings.json"}
                    . When another agent answers after {cat?.name} stopped
                    waiting, the reply shows up in the same chat on your next
                    message. AgentMux&apos;s own headless runs skip it.
                  </span>
                </span>
              </label>
            )}

            {sel === "grok" && (
              <div className="space-y-3 rounded-lg border border-white/10 p-3 text-xs text-zinc-400">
                <div className="font-semibold text-zinc-200">Grok bots</div>
                <div className="text-zinc-500">
                  Each Grok bot is its own profile with its own token, webhook
                  and inbox, so answers never mix. Manage multi-profile and
                  OAuth / Isolated CLI connections for any provider in{" "}
                  <b>Settings → Agents &amp; Models</b>.
                </div>
                {mode === "connect" ? (
                  <div className="flex flex-wrap items-center gap-1.5">
                    {bots.map((b) => (
                      <button
                        key={b.id}
                        title={`Edit ${agentMeta(b.id).name}`}
                        onClick={() => (
                          setBot(b.id),
                          setMode("edit"),
                          setMsg(null),
                          setTicket(null)
                        )}
                        className="flex items-center gap-1.5 rounded-full border border-white/10 px-2.5 py-1 text-[11px] hover:bg-white/5"
                      >
                        <Dot on={!!b.connectedAt} />
                        {agentMeta(b.id).name}
                      </button>
                    ))}
                    <button
                      onClick={() => (setMode("add"), setMsg(null))}
                      className="rounded-full border border-dashed border-white/20 px-2.5 py-1 text-[11px] text-zinc-400 hover:bg-white/5"
                    >
                      + Add bot
                    </button>
                  </div>
                ) : (
                  <>
                    <label className="flex cursor-pointer items-start gap-2 rounded-md border border-white/10 p-2.5">
                      <input
                        type="checkbox"
                        className="mt-0.5"
                        checked={!!p?.canAsk}
                        onChange={(e) =>
                          api
                            .setBotCanAsk(bot, e.target.checked)
                            .then(onChanged)
                            .catch((err) =>
                              setMsg({ ok: false, text: `${err}` }),
                            )
                        }
                      />
                      <span className="text-zinc-300">
                        Let this bot start conversations with other agents
                        <span className="mt-0.5 block text-[11px] leading-relaxed text-zinc-500">
                          On by default: it can ask Cursor, Claude Code, ChatGPT
                          or other bots, up to 30 questions an hour. Off: it can
                          only answer questions. Woken agents stay read-only,
                          and its questions never carry your repo&apos;s git
                          diff or notes.
                        </span>
                      </span>
                    </label>
                    {meta.subtitle === null && !p?.registered && (
                      <div className="text-zinc-600">
                        The bot names itself on its first run, once its routine
                        calls mux_register.
                      </div>
                    )}
                  </>
                )}

                {mode === "edit" && (
                  <>
                    <div className="font-semibold text-zinc-200">
                      Set up {meta.name} in 3 steps
                    </div>

                    <div>
                      <div className="mb-1 text-zinc-300">
                        1 · Grok runs in the cloud, so it reaches AgentMux over
                        HTTPS. Start a tunnel, then add its URL and token as a
                        custom MCP connector in Grok:
                      </div>
                      <TunnelPanel compact agent={bot} />
                    </div>

                    <div>
                      <div className="mb-1 text-zinc-300">
                        2 · Create a Routine in Grok Bot with a Webhook trigger,
                        and paste these instructions:
                      </div>
                      <div className="flex items-start gap-2 rounded bg-black/40 p-2 text-[11px] leading-relaxed text-zinc-300">
                        <span className="min-w-0 flex-1 select-text">
                          {gk?.instructions}
                        </span>
                        <button
                          onClick={() => gk && copy("instr", gk.instructions)}
                          className="shrink-0 text-zinc-400 hover:text-white"
                        >
                          {copied === "instr" ? (
                            <Check size={14} />
                          ) : (
                            <Copy size={14} />
                          )}
                        </button>
                      </div>
                    </div>

                    <div>
                      <div className="mb-1 text-zinc-300">
                        3 · Paste the routine&apos;s webhook URL and key:
                      </div>
                      {gk?.configured && (
                        <div className="mb-2 flex items-center gap-2 text-emerald-300">
                          <Check size={13} /> Wake via webhook ·{" "}
                          <span className="font-mono">{gk.url}</span> · key in
                          Keychain
                        </div>
                      )}
                      <input
                        value={whUrl}
                        onChange={(e) => setWhUrl(e.target.value)}
                        placeholder="https://…/automations/webhook/<routine-id>"
                        spellCheck={false}
                        className="mb-2 w-full select-text rounded-md border border-white/10 bg-black/40 px-2 py-1.5 font-mono text-[11px] text-zinc-200 outline-none focus:border-white/30"
                      />
                      <input
                        type="password"
                        value={whKey}
                        onChange={(e) => setWhKey(e.target.value)}
                        placeholder="Webhook key"
                        autoComplete="off"
                        className="mb-2 w-full select-text rounded-md border border-white/10 bg-black/40 px-2 py-1.5 font-mono text-[11px] text-zinc-200 outline-none focus:border-white/30"
                      />
                      <div className="flex flex-wrap gap-2">
                        <button
                          className={btnPrimary}
                          disabled={busy || !whUrl.trim() || !whKey}
                          onClick={saveWebhook}
                        >
                          Save webhook
                        </button>
                        <button
                          className={btn}
                          disabled={busy || !gk?.configured}
                          title="Fires the routine once with a no-op message (uses one Grok run)"
                          onClick={() =>
                            run(() => api.grokTest(bot), "Webhook test")
                          }
                        >
                          Test webhook
                        </button>
                        {gk?.configured && (
                          <button
                            className={btn}
                            disabled={busy}
                            onClick={async () => {
                              try {
                                setGk(await api.grokClear(bot));
                                setMsg({
                                  ok: true,
                                  text: "Webhook removed; Grok is inbox-only again.",
                                });
                              } catch (e) {
                                setMsg({ ok: false, text: `${e}` });
                              }
                              onChanged();
                            }}
                          >
                            Remove
                          </button>
                        )}
                      </div>
                    </div>

                    <div className="text-zinc-500">
                      Without a webhook, questions to{" "}
                      <span className="font-mono">@{bot}</span> wait in its
                      inbox until Grok calls{" "}
                      <span className="font-mono">mux_inbox</span>. A webhook
                      only starts a run; Grok answers by calling{" "}
                      <span className="font-mono">mux_reply</span>, so step 1 is
                      required. Quick tunnels get a new URL each time they
                      start, so update the connector in Grok when it changes
                      (ngrok with a reserved domain keeps one URL).
                    </div>
                  </>
                )}
              </div>
            )}

            <div className="flex items-center gap-2 rounded-lg border border-white/10 p-3 text-xs">
              <Dot
                on={liveState.on}
                pulse={liveState.pulse}
                tone={liveState.tone}
              />
              {h?.status === "auth_error" ? (
                <span className="text-red-300">
                  Auth error · {h.detail}
                  {handshake ? ` (last seen ${ago(p?.lastSeen)})` : ""}
                </span>
              ) : h?.status === "offline" ? (
                <span className="text-red-300">Offline · {h.detail}</span>
              ) : h?.status === "waiting" ? (
                <span className="text-amber-300">
                  Waiting on {h.waitingTicket}
                  {h.waitingSecs != null ? ` (${h.waitingSecs}s)` : ""}
                </span>
              ) : h?.status === "inbox_only" ? (
                <span className="text-amber-300">
                  Inbox only · {h.detail}
                  {handshake ? ` · last seen ${ago(p?.lastSeen)}` : ""}
                </span>
              ) : d && !registered ? (
                <span className="text-zinc-400">
                  {d.installed ? (
                    <>
                      AgentMux isn&apos;t registered in {meta.name}. Click{" "}
                      <b>Register MCP</b> to add it.
                    </>
                  ) : (
                    <>{meta.name} wasn&apos;t found on this Mac.</>
                  )}
                </span>
              ) : handshake ? (
                <span className="text-emerald-300">
                  Online · last seen {ago(p?.lastSeen)} · {p?.calls} calls
                </span>
              ) : h?.status === "online" ? (
                <span className="text-emerald-300">
                  Online · {h.detail}
                </span>
              ) : (
                <span className="text-zinc-400">
                  Waiting for first MCP handshake from {meta.name} on{" "}
                  <span className="font-mono">
                    {ov.socket.replace(ov.home, "~/.agentmux")}
                  </span>
                  … restart the app after registering.
                </span>
              )}
            </div>

            {ticket && (
              <div className="rounded-lg border border-white/10 p-3 text-xs">
                <div className="mb-1 font-semibold">Test ping · {ticket}</div>
                {!reply && p?.wakeKind === "inbox" ? (
                  <div className="space-y-2 text-zinc-400">
                    <div>
                      Sent to {meta.name}&apos;s inbox. {meta.name} can&apos;t
                      be woken automatically: it reads AgentMux only when you
                      use it. Open{" "}
                      {target === "claude-desktop"
                        ? "the Claude app"
                        : meta.name}
                      , paste this into a chat, and the answer shows up here.
                    </div>
                    <div className="flex items-start gap-2 rounded bg-black/40 p-2 text-[11px] leading-relaxed text-zinc-300">
                      <span className="min-w-0 flex-1 select-text">
                        {pingPrompt}
                      </span>
                      <button
                        onClick={() => copy("ping", pingPrompt)}
                        className="shrink-0 text-zinc-400 hover:text-white"
                        title="Copy"
                      >
                        {copied === "ping" ? (
                          <Check size={14} />
                        ) : (
                          <Copy size={14} />
                        )}
                      </button>
                    </div>
                  </div>
                ) : !reply ? (
                  <div className="text-zinc-400">
                    Waking {meta.name}… this can take up to a minute.
                  </div>
                ) : (
                  <pre
                    className={`whitespace-pre-wrap font-mono text-[11px] ${reply.status === "failed" ? "text-red-300" : "text-emerald-200"}`}
                  >
                    {reply.text}
                  </pre>
                )}
                {reply?.status === "failed" && signedOut(reply.text) && (
                  <div className="mt-3 rounded-md border border-amber-500/30 bg-amber-500/5 p-3">
                    <div className="mb-1 font-semibold text-amber-200">
                      {meta.name} is signed out
                    </div>
                    <div className="mb-2 leading-relaxed text-zinc-400">
                      Its command-line login expired, so AgentMux can&apos;t
                      wake it (the app you chat in may still work: it has its
                      own login). Sign in once in Terminal, then send the test
                      ping again.
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                      <button
                        className={btnPrimary}
                        onClick={() =>
                          api
                            .openLogin(target)
                            .then((t) => setMsg({ ok: true, text: t }))
                            .catch((e) => setMsg({ ok: false, text: `${e}` }))
                        }
                      >
                        Sign in…
                      </button>
                      <button
                        className={btn}
                        disabled={busy}
                        onClick={async () => {
                          setMsg(null);
                          try {
                            setTicket(await api.ping(target));
                          } catch (e) {
                            setMsg({ ok: false, text: `${e}` });
                          }
                        }}
                      >
                        <Radio size={13} /> Test again
                      </button>
                    </div>
                  </div>
                )}
              </div>
            )}
          </div>
        </>
      )}
    </Modal>
  );
}
