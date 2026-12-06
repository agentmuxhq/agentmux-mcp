import { useEffect, useState } from "react";
import {
  Globe,
  Hand,
  Maximize2,
  Minimize2,
  Play,
  Plus,
  Power,
  RefreshCw,
  ShieldCheck,
  UserCheck,
} from "lucide-react";
import {
  api,
  type BotConfig,
  type BrowserFrame,
  type BrowserProfile,
  type BrowserStatus,
} from "../lib/api";
import { Badge, btn, btnPrimary } from "./ui";

export default function BrowserViewerPanel({
  bots,
  eventSeq,
}: {
  bots: BotConfig[];
  eventSeq: number;
}) {
  const [profiles, setProfiles] = useState<BrowserProfile[]>([]);
  const [selectedProfileId, setSelectedProfileId] = useState<string>("bp_research");
  const [status, setStatus] = useState<BrowserStatus | null>(null);
  const [frame, setFrame] = useState<BrowserFrame | null>(null);
  const [urlInput, setUrlInput] = useState("https://example.com");
  const [typeInput, setTypeInput] = useState("");
  const [fullscreen, setFullscreen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [newProfileName, setNewProfileName] = useState("");
  const [showNewProfile, setShowNewProfile] = useState(false);

  const [viewerId] = useState(
    () => `viewer_${Math.random().toString(36).slice(2, 8)}`,
  );

  const loadAll = async (refreshFrame = false) => {
    try {
      const [profs, st, fr] = await Promise.all([
        api.listBrowserProfiles(),
        api.browserStatus(),
        api.browserFrame(refreshFrame),
      ]);
      setProfiles(profs);
      setStatus(st);
      setFrame(fr);
      if (st.profileId) setSelectedProfileId(st.profileId);
      else if (profs.length > 0 && !profs.some((p) => p.id === selectedProfileId)) {
        setSelectedProfileId(profs[0].id);
      }
      if (fr.currentUrl) setUrlInput(fr.currentUrl);
    } catch (e) {
      setErr(String(e));
    }
  };

  useEffect(() => {
    loadAll(false);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [eventSeq]);

  // Live poll frames ONLY while mounted and browser is running
  useEffect(() => {
    if (!status?.running) return;
    const id = setInterval(() => {
      api.browserFrame(true).then(setFrame).catch(() => {});
    }, 2500);
    return () => clearInterval(id);
  }, [status?.running]);

  const activeProfile =
    profiles.find((p) => p.id === selectedProfileId) ?? profiles[0] ?? null;

  const isHumanControl = status?.controller === "human";
  const isBotControl = status?.controller === "bot";

  const handleNavigate = async () => {
    if (!activeProfile || !urlInput.trim()) return;
    setBusy(true);
    setErr(null);
    try {
      const targetUrl = /^https?:\/\//i.test(urlInput.trim())
        ? urlInput.trim()
        : `https://${urlInput.trim()}`;
      await api.browserNavigate(activeProfile.id, targetUrl);
      await loadAll(true);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleTakeOver = async () => {
    setBusy(true);
    setErr(null);
    try {
      const st = await api.browserTakeOver(viewerId);
      setStatus(st);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleHandBack = async (force = false) => {
    setBusy(true);
    setErr(null);
    try {
      const st = await api.browserHandBack(
        viewerId,
        force ? status?.epoch ?? null : null,
      );
      setStatus(st);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleCanvasClick = async (
    e: React.MouseEvent<HTMLImageElement, MouseEvent>,
  ) => {
    if (!isHumanControl) return;
    const rect = e.currentTarget.getBoundingClientRect();
    const x = ((e.clientX - rect.left) / rect.width) * 1280;
    const y = ((e.clientY - rect.top) / rect.height) * 800;
    try {
      const fr = await api.browserInput({ kind: "click", x, y });
      setFrame(fr);
    } catch (err2) {
      setErr(String(err2));
    }
  };

  const handleToggleBotAcl = async (botId: string) => {
    if (!activeProfile) return;
    const cur = activeProfile.allowedBots;
    const next = cur.includes(botId)
      ? cur.filter((b) => b !== botId)
      : [...cur.filter((b) => b !== "*"), botId];
    await api.updateBrowserProfile(activeProfile.id, { allowedBots: next });
    await loadAll(false);
  };

  const viewerBody = (
    <div
      data-testid="browser-viewer-panel"
      className={`space-y-3 text-xs ${
        fullscreen ? "flex h-full flex-col p-4" : ""
      }`}
    >
      {/* Profile & Control Lease Header */}
      <div className="flex flex-wrap items-center gap-1.5">
        <select
          data-testid="browser-profile-select"
          value={activeProfile?.id ?? ""}
          onChange={(e) => setSelectedProfileId(e.target.value)}
          className="min-w-0 flex-1 rounded border border-white/10 bg-black/40 px-2 py-1 text-[11px] text-zinc-100 outline-none"
        >
          {profiles.map((p) => (
            <option key={p.id} value={p.id}>
              {p.name} ({p.mode})
            </option>
          ))}
        </select>
        <button
          type="button"
          onClick={() => setShowNewProfile((v) => !v)}
          className="rounded border border-white/10 p-1 text-zinc-400 hover:bg-white/10 hover:text-white"
          title="New named browser profile"
        >
          <Plus size={12} />
        </button>
        <button
          type="button"
          onClick={() => setFullscreen((v) => !v)}
          className="rounded border border-white/10 p-1 text-zinc-400 hover:bg-white/10 hover:text-white"
          title={fullscreen ? "Exit fullscreen" : "Expand Live Browser"}
        >
          {fullscreen ? <Minimize2 size={12} /> : <Maximize2 size={12} />}
        </button>
      </div>

      {showNewProfile && (
        <div className="flex gap-1.5 rounded border border-white/10 bg-black/40 p-2">
          <input
            value={newProfileName}
            onChange={(e) => setNewProfileName(e.target.value)}
            placeholder="Profile name (e.g. Babur TV)"
            className="min-w-0 flex-1 rounded border border-white/10 bg-black/50 px-2 py-1 text-[11px] outline-none"
          />
          <button
            type="button"
            disabled={!newProfileName.trim()}
            onClick={async () => {
              const p = await api.createBrowserProfile({
                name: newProfileName.trim(),
                mode: status?.xvfbAvailable ? "stealth" : "cdp",
              });
              setNewProfileName("");
              setShowNewProfile(false);
              setSelectedProfileId(p.id);
              await loadAll(false);
            }}
            className={btnPrimary}
          >
            Add
          </button>
        </div>
      )}

      {/* Control Lease Chip + Take Over / Hand Back */}
      <div className="flex flex-wrap items-center gap-1.5">
        {isHumanControl ? (
          <Badge tone="red">You are in control (epoch {status?.epoch})</Badge>
        ) : isBotControl ? (
          <Badge tone="amber">
            Bot in control ({status?.controllerId})
          </Badge>
        ) : (
          <Badge tone={status?.running ? "green" : "zinc"}>
            {status?.running ? "Ready (Awake)" : "Asleep (0 MB RAM)"}
          </Badge>
        )}

        <div className="ml-auto flex items-center gap-1">
          {!isHumanControl ? (
            <button
              type="button"
              data-testid="browser-takeover-btn"
              disabled={busy}
              onClick={handleTakeOver}
              className="inline-flex items-center gap-1 rounded border border-red-500/40 bg-red-500/15 px-2 py-1 text-[10.5px] font-medium text-red-200 hover:bg-red-500/25"
              title="Pause bot input and take control to log in or solve 2FA"
            >
              <Hand size={11} /> Take Over
            </button>
          ) : (
            <>
              <button
                type="button"
                data-testid="browser-handback-btn"
                disabled={busy}
                onClick={() => handleHandBack(false)}
                className="inline-flex items-center gap-1 rounded border border-emerald-500/40 bg-emerald-500/15 px-2 py-1 text-[10.5px] font-medium text-emerald-200 hover:bg-emerald-500/25"
              >
                <UserCheck size={11} /> Hand Back
              </button>
              <button
                type="button"
                onClick={() => handleHandBack(true)}
                className="rounded border border-white/10 px-1.5 py-1 text-[10px] text-zinc-400 hover:bg-white/10"
                title="Force release control lease using current epoch"
              >
                Force
              </button>
            </>
          )}
          {status?.running && (
            <button
              type="button"
              onClick={() => api.browserClose().then(() => loadAll(false))}
              className="rounded border border-white/10 p-1 text-zinc-400 hover:bg-white/10 hover:text-amber-300"
              title="Sleep Chrome (preserves cookies on disk)"
            >
              <Power size={11} />
            </button>
          )}
        </div>
      </div>

      {/* URL Navigation Bar */}
      <div className="flex gap-1.5">
        <input
          data-testid="browser-url-input"
          value={urlInput}
          onChange={(e) => setUrlInput(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && handleNavigate()}
          placeholder="https://..."
          className="min-w-0 flex-1 select-text rounded border border-white/10 bg-black/40 px-2 py-1 font-mono text-[11px] text-zinc-100 outline-none focus:border-white/30"
        />
        <button
          type="button"
          data-testid="browser-go-btn"
          disabled={busy}
          onClick={handleNavigate}
          className={btn}
        >
          <Play size={11} /> Go
        </button>
        <button
          type="button"
          onClick={() => loadAll(true)}
          className="rounded border border-white/10 p-1 text-zinc-400 hover:bg-white/10"
          title="Refresh screenshot"
        >
          <RefreshCw size={11} />
        </button>
      </div>

      {err && (
        <div className="rounded border border-red-500/30 bg-red-950/40 px-2.5 py-1.5 text-[11px] text-red-200">
          {err}
        </div>
      )}

      {/* Live Viewport Frame (Red border when Human holds Take Over lease) */}
      <div
        className={`relative overflow-hidden rounded-lg border-2 bg-black ${
          isHumanControl
            ? "border-red-500 shadow-[0_0_20px_rgba(239,68,68,0.2)]"
            : "border-white/10"
        } ${fullscreen ? "flex-1 flex items-center justify-center" : "aspect-[16/10]"}`}
      >
        {frame?.frameB64 ? (
          <img
            src={`data:image/jpeg;base64,${frame.frameB64}`}
            alt={frame.title || "Live Browser"}
            onClick={handleCanvasClick}
            className={`h-full w-full object-contain ${
              isHumanControl ? "cursor-crosshair" : "cursor-default"
            }`}
          />
        ) : (
          <div className="flex h-full w-full flex-col items-center justify-center gap-2 p-4 text-center text-zinc-500">
            <Globe size={20} className="text-zinc-600" />
            <div className="text-[11px]">
              {status?.chromeAvailable
                ? "Click Go or ask a bot to open a page. Chrome starts on demand and auto-sleeps after 90s idle."
                : "Chrome/Chromium not detected on this host."}
            </div>
          </div>
        )}
      </div>

      {/* Type / Enter bar when user has Take Over control */}
      {isHumanControl && status?.running && (
        <div className="flex gap-1.5">
          <input
            value={typeInput}
            onChange={(e) => setTypeInput(e.target.value)}
            onKeyDown={async (e) => {
              if (e.key === "Enter" && typeInput) {
                const fr = await api.browserInput({ kind: "type", text: typeInput });
                setFrame(fr);
                setTypeInput("");
              }
            }}
            placeholder="Type text into focused field (Enter to send)…"
            className="min-w-0 flex-1 select-text rounded border border-red-500/30 bg-black/40 px-2 py-1 text-[11px] outline-none"
          />
          <button
            type="button"
            onClick={async () => {
              const fr = await api.browserInput({ kind: "key", key: "Enter" });
              setFrame(fr);
            }}
            className={btn}
          >
            Enter
          </button>
        </div>
      )}

      {/* Bot Access Control List for Named Profile */}
      {activeProfile && (
        <div className="rounded border border-white/10 bg-black/25 p-2 space-y-1.5">
          <div className="flex items-center gap-1.5 text-[10.5px] font-medium text-zinc-400">
            <ShieldCheck size={11} className="text-emerald-400" />
            <span>
              Bots allowed to use "{activeProfile.name}" cookies:
            </span>
          </div>
          <div className="flex flex-wrap gap-1">
            <button
              type="button"
              onClick={async () => {
                const next = activeProfile.allowedBots.includes("*") ? [] : ["*"];
                await api.updateBrowserProfile(activeProfile.id, { allowedBots: next });
                await loadAll(false);
              }}
              className={`rounded px-1.5 py-0.5 text-[10px] border ${
                activeProfile.allowedBots.includes("*")
                  ? "border-emerald-500/40 bg-emerald-500/15 text-emerald-200"
                  : "border-white/10 text-zinc-500 hover:text-zinc-200"
              }`}
            >
              All Bots
            </button>
            {bots.slice(0, 8).map((b) => {
              const allowed =
                activeProfile.allowedBots.includes("*") ||
                activeProfile.allowedBots.includes(b.id);
              return (
                <button
                  key={b.id}
                  type="button"
                  onClick={() => handleToggleBotAcl(b.id)}
                  className={`rounded px-1.5 py-0.5 text-[10px] border ${
                    allowed
                      ? "border-sky-500/40 bg-sky-500/15 text-sky-200"
                      : "border-white/10 text-zinc-500 hover:text-zinc-200"
                  }`}
                >
                  {b.name}
                </button>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );

  if (fullscreen) {
    return (
      <div className="fixed inset-0 z-50 bg-[#0d0d10]">
        {viewerBody}
      </div>
    );
  }
  return viewerBody;
}
