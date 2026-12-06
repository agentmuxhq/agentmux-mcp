import { useEffect, useState } from "react";
import {
  Cpu,
  KeyRound,
  LogIn,
  LogOut,
  Plus,
  RefreshCw,
  Shield,
  ShieldCheck,
  Terminal,
  Trash2,
} from "lucide-react";
import {
  agentMeta,
  api,
  getCatalog,
  type AgentModels,
  type ConnectionMethod,
  type Overview,
  type ProfileAuthStatus,
  type Provider,
} from "../../lib/api";
import { ask, promptText } from "../Dialogs";
import { Avatar, Badge, Dot, btn, btnPrimary } from "../ui";

const matchesWake = (w: string) => w === "cli" || w === "api";

const CONN_LABELS: Record<ConnectionMethod, string> = {
  cli: "Shared CLI (single Mac login)",
  isolated_cli: "Isolated CLI Home (multi-account)",
  oauth: "OAuth 2.0 PKCE / Token",
  api_key: "API Key + Endpoint",
  webhook: "Webhook + Bearer Token",
  inbox: "Inbox (manual pull)",
};

export default function AgentsModelsPanel({
  ov,
  settings,
  onSaved,
}: {
  ov: Overview;
  settings: Record<string, string | null>;
  onSaved: () => void;
}) {
  const [modelsByAgent, setModelsByAgent] = useState<
    Record<string, AgentModels>
  >({});
  const [authByProfile, setAuthByProfile] = useState<
    Record<string, ProfileAuthStatus>
  >({});
  const [oauthOpen, setOauthOpen] = useState<Record<string, boolean>>({});
  const [oauthDraft, setOauthDraft] = useState<
    Record<
      string,
      { authUrl: string; tokenUrl: string; clientId: string; scopes: string }
    >
  >({});
  const [addForm, setAddForm] = useState<{
    family: string;
    famName: string;
    name: string;
    method: ConnectionMethod;
  } | null>(null);
  const [loadingAgent, setLoadingAgent] = useState<string | null>(null);
  const [saving, setSaving] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const catalog = ov.catalog?.length ? ov.catalog : getCatalog();

  const loadModels = async (agent: string) => {
    setLoadingAgent(agent);
    try {
      const m = await api.agentModels(agent);
      setModelsByAgent((prev) => ({ ...prev, [agent]: m }));
    } catch (e) {
      setErr(String(e));
    } finally {
      setLoadingAgent(null);
    }
  };

  const loadProfileAuth = async (profileId: string) => {
    try {
      const st = await api.profileAuth(profileId);
      setAuthByProfile((prev) => ({ ...prev, [profileId]: st }));
      setOauthDraft((prev) => {
        if (prev[st.family]) return prev;
        return {
          ...prev,
          [st.family]: {
            authUrl: st.oauthConfig.authUrl ?? "",
            tokenUrl: st.oauthConfig.tokenUrl ?? "",
            clientId: st.oauthConfig.clientId ?? "",
            scopes: st.oauthConfig.scopes ?? "",
          },
        };
      });
    } catch {
      // ignore
    }
  };

  useEffect(() => {
    for (const c of catalog) {
      if (matchesWake(c.wake) && !modelsByAgent[c.id]) {
        loadModels(c.id);
      }
    }
    for (const p of ov.providers) {
      if (
        p.connectionMethod === "oauth" ||
        p.connectionMethod === "isolated_cli"
      ) {
        loadProfileAuth(p.id);
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ov.providers.length]);

  const setModelSetting = async (
    agent: string,
    kind: "plan" | "execute",
    val: string,
  ) => {
    const key = `model.${agent}.${kind}`;
    setSaving(key);
    setErr(null);
    try {
      await api.setSetting(key, val);
      onSaved();
    } catch (e) {
      setErr(String(e));
    } finally {
      setSaving(null);
    }
  };

  const changeConnection = async (family: string, method: ConnectionMethod) => {
    setErr(null);
    setNotice(null);
    try {
      await api.setFamilyConnection(family, method);
      onSaved();
      for (const p of ov.providers.filter(
        (x) => (x.family ?? x.id.split(":")[0]) === family,
      )) {
        await loadProfileAuth(p.id);
      }
    } catch (e) {
      setErr(String(e));
    }
  };

  const toggleMultiProfile = async (family: string, next: boolean) => {
    setErr(null);
    setNotice(null);
    try {
      await api.setFamilyMultiProfile(family, next);
      onSaved();
    } catch (e) {
      setErr(String(e));
    }
  };

  const openAddProfile = (
    family: string,
    famName: string,
    supported: ConnectionMethod[],
    current: ConnectionMethod,
  ) => {
    const multiChoices = supported.filter(
      (m): m is "isolated_cli" | "oauth" | "webhook" =>
        m === "isolated_cli" || m === "oauth" || m === "webhook",
    );
    const defaultNew: ConnectionMethod = multiChoices.some((m) => m === current)
      ? current
      : (multiChoices[0] ?? current);
    setAddForm({ family, famName, name: "", method: defaultNew });
  };

  const submitAddProfile = async () => {
    if (!addForm || !addForm.name.trim()) return;
    setErr(null);
    setNotice(null);
    try {
      const id = await api.addProfile(
        addForm.family,
        addForm.name.trim(),
        addForm.method,
      );
      setNotice(`Created profile @${id} (${CONN_LABELS[addForm.method] ?? addForm.method}).`);
      setAddForm(null);
      onSaved();
      await loadProfileAuth(id);
    } catch (e) {
      setErr(String(e));
    }
  };

  const handleRemoveProfile = async (p: Provider) => {
    const ok = await ask({
      title: `Remove @${p.id}?`,
      message: `This removes profile "${p.name}" (@${p.id}), clears its stored OAuth/MCP credentials, and deletes any isolated CLI config directory for it.`,
      confirm: "Remove",
      danger: true,
    });
    if (!ok) return;
    setErr(null);
    try {
      await api.removeProfile(p.id);
      setNotice(`Removed @${p.id}.`);
      onSaved();
    } catch (e) {
      setErr(String(e));
    }
  };

  const handleStartOAuth = async (profileId: string) => {
    setErr(null);
    setNotice(null);
    try {
      const res = await api.startProfileOAuth(profileId, true);
      setNotice(
        `Opened browser for @${profileId} OAuth PKCE (callback ${res.redirectUri}).`,
      );
    } catch (e) {
      setErr(String(e));
    }
  };

  const handlePasteToken = async (profileId: string) => {
    const tok = await promptText({
      title: `Set OAuth / Bearer token for @${profileId}`,
      message:
        "Stored strictly in macOS Keychain (never in SQLite or markdown exports).",
      placeholder: "sk-… or eyJ…",
      confirm: "Save to Keychain",
    });
    if (!tok?.trim()) return;
    setErr(null);
    try {
      const st = await api.saveProfileToken(profileId, tok.trim());
      setAuthByProfile((prev) => ({ ...prev, [profileId]: st }));
      setNotice(`Saved token in Keychain for @${profileId}.`);
      onSaved();
    } catch (e) {
      setErr(String(e));
    }
  };

  const handleSetApiKey = async (profileId: string) => {
    const key = await promptText({
      title: `Set API Key for @${profileId}`,
      message:
        "Stored strictly in macOS Keychain (never written to SQLite or markdown).",
      placeholder: "sk-…",
      confirm: "Save API Key",
    });
    if (!key?.trim()) return;
    setErr(null);
    try {
      const st = await api.saveProfileApiKey(profileId, key.trim(), null);
      setAuthByProfile((prev) => ({ ...prev, [profileId]: st }));
      setNotice(`Saved API key in Keychain for @${profileId}.`);
      onSaved();
    } catch (e) {
      setErr(String(e));
    }
  };

  const handleIsolatedLogin = async (profileId: string) => {
    setErr(null);
    setNotice(null);
    try {
      const msg = await api.openIsolatedLogin(profileId);
      setNotice(msg);
    } catch (e) {
      setErr(String(e));
    }
  };

  return (
    <div className="space-y-4 text-xs">
      <div className="rounded-lg border border-white/10 bg-white/[0.03] p-3 text-[11.5px] leading-relaxed text-zinc-400">
        Manage underlying <b className="text-zinc-200">Provider Connections</b>,{" "}
        <b className="text-zinc-200">Credentials</b>, and{" "}
        <b className="text-zinc-200">Model Catalogs</b> shared by your Bots.
        Configure each provider family&apos;s{" "}
        <b className="text-zinc-200">Connection Method</b> (Shared CLI, Isolated
        CLI Home, OAuth 2.0 PKCE, or Webhook),{" "}
        <b className="text-zinc-200">Multi-Profile</b> support, and per-profile{" "}
        <b className="text-zinc-200">Plan / Execute</b> default models.
      </div>

      {err && (
        <div className="rounded-md border border-red-500/30 bg-red-500/10 p-2.5 text-red-200">
          {err}
        </div>
      )}
      {notice && (
        <div className="rounded-md border border-emerald-500/30 bg-emerald-500/10 p-2.5 text-emerald-200">
          {notice}
        </div>
      )}

      <div className="space-y-3">
        {catalog.map((cat) => {
          const profiles = ov.providers.filter(
            (p) => (p.family ?? p.id.split(":")[0]) === cat.id,
          );
          const primary = profiles.find((p) => p.id === cat.id) ?? profiles[0];
          const fallbackMethod: ConnectionMethod =
            cat.wake === "api" ? "api_key" : cat.wake;
          const supported: ConnectionMethod[] =
            cat.supportedConnections ??
            primary?.supportedConnections ?? [fallbackMethod];
          const connMethod: ConnectionMethod =
            primary?.connectionMethod ??
            cat.defaultConnection ??
            fallbackMethod;
          const multiOn =
            primary?.multiProfile ?? (cat.multiInstance || false);
          const canAddMulti =
            cat.multiInstance ||
            supported.some(
              (m) =>
                m === "isolated_cli" ||
                m === "oauth" ||
                m === "webhook" ||
                m === "api_key",
            );
          const hasOAuthProfile =
            connMethod === "oauth" ||
            profiles.some((p) => p.connectionMethod === "oauth");
          const modelInfo = modelsByAgent[cat.id];
          const showCliModels = cat.wake === "cli" || cat.wake === "api";
          const draft = oauthDraft[cat.id] ?? {
            authUrl: "",
            tokenUrl: "",
            clientId: "",
            scopes: "",
          };

          return (
            <div
              key={cat.id}
              className="rounded-xl border border-white/10 bg-black/25 p-3.5"
            >
              {/* Family Header */}
              <div className="space-y-2 border-b border-white/10 pb-3">
                <div className="flex flex-wrap items-center gap-2">
                  <Avatar id={cat.id} size={24} />
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="whitespace-nowrap font-display text-sm font-semibold text-zinc-100">
                        {cat.name}
                      </span>
                      <Badge>
                        {profiles.length} profile
                        {profiles.length === 1 ? "" : "s"}
                      </Badge>
                      {cat.remoteAccess ? (
                        <Badge tone="amber">
                          <span className="inline-flex items-center gap-1 whitespace-nowrap">
                            <Shield size={10} /> Cloud Scoped
                          </span>
                        </Badge>
                      ) : (
                        <Badge tone="green">
                          <span className="inline-flex items-center gap-1 whitespace-nowrap">
                            <ShieldCheck size={10} /> Local Admin
                          </span>
                        </Badge>
                      )}
                    </div>
                    <div className="mt-0.5 text-[10px] text-zinc-500">
                      {cat.hint}
                    </div>
                  </div>

                  {/* Multi-Profile Checkbox (shown for every provider supporting isolated/OAuth/webhook profiles) */}
                  {canAddMulti ? (
                    <label
                      className="inline-flex shrink-0 cursor-pointer items-center gap-1.5 whitespace-nowrap rounded-md border border-white/10 px-2.5 py-1 text-[11px] hover:border-white/25"
                      title="Enable adding multiple isolated CLI, OAuth, or webhook profiles while keeping your primary profile intact"
                    >
                      <input
                        type="checkbox"
                        checked={multiOn}
                        onChange={(e) =>
                          toggleMultiProfile(cat.id, e.target.checked)
                        }
                      />
                      <span className="text-zinc-300">Multi-Profile</span>
                    </label>
                  ) : (
                    <Badge>Single app</Badge>
                  )}

                  {showCliModels && (
                    <button
                      type="button"
                      onClick={() => loadModels(cat.id)}
                      disabled={loadingAgent === cat.id}
                      className="inline-flex shrink-0 items-center gap-1 rounded-md border border-white/10 bg-white/5 px-2 py-1 text-[11px] text-zinc-300 hover:bg-white/10 disabled:opacity-40"
                      title="Re-fetch live models"
                    >
                      <RefreshCw
                        size={11}
                        className={loadingAgent === cat.id ? "animate-spin" : ""}
                      />
                      {modelInfo?.source ?? "load"}
                    </button>
                  )}
                </div>

                {/* Primary Connection Method row */}
                <div className="flex flex-wrap items-center gap-2 text-[11px]">
                  <span className="text-zinc-500">Primary login:</span>
                  {supported.length > 1 ? (
                    <select
                      value={connMethod}
                      onChange={(e) =>
                        changeConnection(
                          cat.id,
                          e.target.value as ConnectionMethod,
                        )
                      }
                      className="rounded-md border border-white/15 bg-black/50 px-2 py-1 text-[11px] text-zinc-200 outline-none"
                      title="Connection method for the primary profile"
                    >
                      {supported.map((m) => (
                        <option key={m} value={m}>
                          {CONN_LABELS[m] ?? m}
                        </option>
                      ))}
                    </select>
                  ) : (
                    <Badge>{CONN_LABELS[connMethod] ?? connMethod}</Badge>
                  )}
                  {multiOn && canAddMulti && connMethod === "cli" && (
                    <span className="text-[10px] text-zinc-500">
                      Primary stays on Shared CLI; added profiles use Isolated
                      CLI or OAuth 2.0.
                    </span>
                  )}
                </div>
              </div>

              {/* OAuth Client Config drawer when family or any profile uses OAuth */}
              {hasOAuthProfile && (
                <div className="mt-2.5 rounded-lg border border-white/10 bg-black/30 p-2.5">
                  <div className="flex items-center gap-2">
                    <KeyRound size={12} className="text-zinc-400" />
                    <span className="font-medium text-zinc-200">
                      OAuth 2.0 PKCE App Configuration
                    </span>
                    <button
                      type="button"
                      className="ml-auto text-[11px] text-zinc-400 hover:text-white"
                      onClick={() => {
                        if (primary) loadProfileAuth(primary.id);
                        setOauthOpen((o) => ({ ...o, [cat.id]: !o[cat.id] }));
                      }}
                    >
                      {oauthOpen[cat.id] ? "Hide" : "Configure Client ID"}
                    </button>
                  </div>
                  {oauthOpen[cat.id] && (
                    <div className="mt-2.5 grid grid-cols-1 gap-2 sm:grid-cols-2">
                      <input
                        value={draft.clientId}
                        onChange={(e) =>
                          setOauthDraft((prev) => ({
                            ...prev,
                            [cat.id]: { ...draft, clientId: e.target.value },
                          }))
                        }
                        placeholder="OAuth Client ID"
                        className="rounded border border-white/10 bg-black/40 px-2 py-1 font-mono text-[11px] outline-none"
                      />
                      <input
                        value={draft.scopes}
                        onChange={(e) =>
                          setOauthDraft((prev) => ({
                            ...prev,
                            [cat.id]: { ...draft, scopes: e.target.value },
                          }))
                        }
                        placeholder="Scopes (space-separated)"
                        className="rounded border border-white/10 bg-black/40 px-2 py-1 font-mono text-[11px] outline-none"
                      />
                      <input
                        value={draft.authUrl}
                        onChange={(e) =>
                          setOauthDraft((prev) => ({
                            ...prev,
                            [cat.id]: { ...draft, authUrl: e.target.value },
                          }))
                        }
                        placeholder="Authorize URL (https://…)"
                        className="rounded border border-white/10 bg-black/40 px-2 py-1 font-mono text-[11px] outline-none"
                      />
                      <input
                        value={draft.tokenUrl}
                        onChange={(e) =>
                          setOauthDraft((prev) => ({
                            ...prev,
                            [cat.id]: { ...draft, tokenUrl: e.target.value },
                          }))
                        }
                        placeholder="Token URL (https://…)"
                        className="rounded border border-white/10 bg-black/40 px-2 py-1 font-mono text-[11px] outline-none"
                      />
                      <div className="sm:col-span-2">
                        <button
                          type="button"
                          className={btn}
                          disabled={!draft.clientId.trim()}
                          onClick={async () => {
                            try {
                              await api.configureOAuthClient(
                                cat.id,
                                draft.clientId.trim(),
                                draft.authUrl || undefined,
                                draft.tokenUrl || undefined,
                                draft.scopes || undefined,
                              );
                              setNotice(
                                `Saved OAuth client configuration for ${cat.name}.`,
                              );
                              if (primary) await loadProfileAuth(primary.id);
                            } catch (e) {
                              setErr(String(e));
                            }
                          }}
                        >
                          Save OAuth Client
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              )}

              {/* Profiles under this family */}
              <div className="mt-3 space-y-2">
                {profiles.map((p) => {
                  const meta = agentMeta(p.id);
                  const planVal = settings[`model.${p.id}.plan`] ?? "";
                  const execVal = settings[`model.${p.id}.execute`] ?? "";
                  const auth = authByProfile[p.id];
                  const pMethod = p.connectionMethod ?? connMethod;
                  const isSub = p.id.includes(":");

                  return (
                    <div
                      key={p.id}
                      className="rounded-lg border border-white/10 bg-black/30 p-2.5"
                    >
                      <div className="flex flex-wrap items-center gap-2">
                        <Avatar id={p.id} size={20} />
                        <span className="font-medium text-zinc-200">
                          {meta.name}
                        </span>
                        <Dot on={Boolean(p.connectedAt)} />
                        <span className="font-mono text-[10px] text-zinc-500">
                          @{p.id}
                        </span>
                        <Badge>{pMethod}</Badge>
                        {(pMethod === "oauth" || pMethod === "api_key") && (
                          <Badge tone={auth?.authenticated ? "green" : "amber"}>
                            {auth?.authenticated ? "authenticated" : "needs auth"}
                          </Badge>
                        )}
                        <span className="text-[10px] text-zinc-600">
                          {p.calls} calls
                        </span>

                        <div className="ml-auto flex flex-wrap items-center gap-1.5">
                          {pMethod === "api_key" && (
                            <>
                              <button
                                type="button"
                                className={btn}
                                onClick={() => handleSetApiKey(p.id)}
                                title="Save API key to macOS Keychain"
                              >
                                <KeyRound size={11} /> API Key
                              </button>
                              {auth?.authenticated && (
                                <button
                                  type="button"
                                  className={btn}
                                  onClick={() =>
                                    api
                                      .clearProfileAuth(p.id)
                                      .then((st) => {
                                        setAuthByProfile((prev) => ({
                                          ...prev,
                                          [p.id]: st,
                                        }));
                                        onSaved();
                                      })
                                  }
                                  title="Clear saved Keychain key"
                                >
                                  <LogOut size={11} />
                                </button>
                              )}
                            </>
                          )}
                          {pMethod === "oauth" && (
                            <>
                              <button
                                type="button"
                                className={btn}
                                onClick={() => handleStartOAuth(p.id)}
                                title="Launch OAuth 2.0 PKCE browser sign-in"
                              >
                                <LogIn size={11} /> OAuth Sign-in
                              </button>
                              <button
                                type="button"
                                className={btn}
                                onClick={() => handlePasteToken(p.id)}
                                title="Save OAuth / API token to macOS Keychain"
                              >
                                <KeyRound size={11} /> Token
                              </button>
                              {auth?.authenticated && (
                                <button
                                  type="button"
                                  className={btn}
                                  onClick={() =>
                                    api
                                      .clearProfileAuth(p.id)
                                      .then((st) => {
                                        setAuthByProfile((prev) => ({
                                          ...prev,
                                          [p.id]: st,
                                        }));
                                        onSaved();
                                      })
                                  }
                                  title="Clear saved Keychain token"
                                >
                                  <LogOut size={11} />
                                </button>
                              )}
                            </>
                          )}
                          {pMethod === "isolated_cli" && (
                            <button
                              type="button"
                              className={btn}
                              onClick={() => handleIsolatedLogin(p.id)}
                              title={
                                p.profileDir
                                  ? `Isolated home: ${p.profileDir}`
                                  : "Open isolated Terminal login"
                              }
                            >
                              <Terminal size={11} /> Sign in (Isolated)
                            </button>
                          )}
                          {isSub && (
                            <button
                              type="button"
                              className="rounded p-1 text-zinc-500 hover:bg-white/10 hover:text-red-300"
                              onClick={() => handleRemoveProfile(p)}
                              title={`Remove @${p.id}`}
                            >
                              <Trash2 size={12} />
                            </button>
                          )}
                        </div>
                      </div>

                      {p.profileDir && (
                        <div className="mt-1 truncate font-mono text-[10px] text-zinc-500">
                          Isolated config dir: {p.profileDir}
                        </div>
                      )}

                      {showCliModels && (
                        <div className="mt-2.5 grid grid-cols-1 gap-2 sm:grid-cols-2">
                          {(["plan", "execute"] as const).map((kind) => {
                            const curVal = kind === "plan" ? planVal : execVal;
                            const busy = saving === `model.${p.id}.${kind}`;
                            return (
                              <label
                                key={kind}
                                className="block rounded-md border border-white/10 bg-black/30 p-2"
                              >
                                <div className="mb-1 flex items-center gap-1 text-[10px] font-semibold uppercase tracking-wide text-zinc-500">
                                  <Cpu size={10} />
                                  {kind === "plan"
                                    ? "Default Plan Model"
                                    : "Default Execute Model"}
                                </div>
                                <select
                                  value={curVal}
                                  disabled={busy}
                                  onChange={(e) =>
                                    setModelSetting(p.id, kind, e.target.value)
                                  }
                                  className="w-full rounded bg-transparent text-xs text-zinc-200 outline-none"
                                >
                                  <option value="">
                                    {modelInfo?.defaultModel
                                      ? `CLI Default (${modelInfo.defaultModel})`
                                      : "CLI Default"}
                                  </option>
                                  {curVal &&
                                    !modelInfo?.models.some(
                                      (m) => m.id === curVal,
                                    ) && (
                                      <option value={curVal}>{curVal}</option>
                                    )}
                                  {modelInfo?.models.map((m) => (
                                    <option key={m.id} value={m.id}>
                                      {m.label} ({m.id})
                                    </option>
                                  ))}
                                </select>
                              </label>
                            );
                          })}
                        </div>
                      )}
                    </div>
                  );
                })}

                {multiOn &&
                  (addForm?.family === cat.id ? (
                    <div className="flex flex-wrap items-center gap-2 rounded-lg border border-white/15 bg-black/40 p-2.5">
                      <input
                        value={addForm.name}
                        onChange={(e) =>
                          setAddForm({ ...addForm, name: e.target.value })
                        }
                        placeholder="Profile name (e.g. Work)"
                        autoFocus
                        className="w-40 select-text rounded border border-white/10 bg-black/40 px-2 py-1 text-xs outline-none focus:border-white/30"
                      />
                      <select
                        value={addForm.method}
                        onChange={(e) =>
                          setAddForm({
                            ...addForm,
                            method: e.target.value as ConnectionMethod,
                          })
                        }
                        className="rounded border border-white/10 bg-black/40 px-2 py-1 text-[11px] text-zinc-200 outline-none"
                      >
                        {supported
                          .filter(
                            (m) =>
                              m === "isolated_cli" ||
                              m === "oauth" ||
                              m === "webhook",
                          )
                          .map((m) => (
                            <option key={m} value={m}>
                              {CONN_LABELS[m] ?? m}
                            </option>
                          ))}
                      </select>
                      <button
                        type="button"
                        className={btnPrimary}
                        disabled={!addForm.name.trim()}
                        onClick={submitAddProfile}
                      >
                        Create
                      </button>
                      <button
                        type="button"
                        className={btn}
                        onClick={() => setAddForm(null)}
                      >
                        Cancel
                      </button>
                    </div>
                  ) : (
                    <button
                      type="button"
                      className={btnPrimary}
                      onClick={() =>
                        openAddProfile(cat.id, cat.name, supported, connMethod)
                      }
                    >
                      <Plus size={12} /> Add {cat.name} Profile
                    </button>
                  ))}
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
