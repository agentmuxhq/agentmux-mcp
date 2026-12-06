import { useEffect, useState } from "react";
import { Activity, Cpu, HardDrive, MemoryStick, Network, RefreshCw } from "lucide-react";
import { api, type SysMonitorSnapshot } from "../lib/api";

function fmtBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(1)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb.toFixed(1)} MB`;
  return `${(mb / 1024).toFixed(2)} GB`;
}

function barColor(pct: number): string {
  if (pct >= 85) return "bg-red-500";
  if (pct >= 65) return "bg-amber-400";
  return "bg-emerald-400";
}

export default function SystemMonitorCard() {
  const [snap, setSnap] = useState<SysMonitorSnapshot | null>(null);
  const [busy, setBusy] = useState(false);

  const load = async () => {
    setBusy(true);
    try {
      setSnap(await api.sysMonitor());
    } catch {
      // Ignore transient errors
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    load();
    const id = setInterval(load, 4000);
    return () => clearInterval(id);
  }, []);

  if (!snap) {
    return (
      <div
        data-testid="system-monitor-card"
        className="rounded-lg border border-white/10 bg-black/30 p-3 text-[11px] text-zinc-500"
      >
        Sampling node CPU, RAM, disk & traffic…
      </div>
    );
  }

  const ramPct =
    snap.ramTotalMb > 0
      ? Math.min(100, Math.round((snap.ramUsedMb / snap.ramTotalMb) * 100))
      : 0;
  const diskPct =
    snap.diskTotalGb > 0
      ? Math.min(100, Math.round((snap.diskUsedGb / snap.diskTotalGb) * 100))
      : 0;
  const cpuPct = Math.min(100, Math.round(snap.cpuUsagePct));

  return (
    <div
      data-testid="system-monitor-card"
      className="space-y-3 rounded-lg border border-white/10 bg-black/30 p-3 text-[11px]"
    >
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-1.5 font-semibold uppercase tracking-wide text-zinc-400">
          <Activity size={12} className="text-emerald-400" />
          <span>VPS System Monitor</span>
        </div>
        <button
          type="button"
          onClick={load}
          disabled={busy}
          className="rounded p-1 text-zinc-500 hover:bg-white/10 hover:text-zinc-200"
          title="Refresh telemetry"
        >
          <RefreshCw size={11} className={busy ? "animate-spin" : ""} />
        </button>
      </div>

      {/* CPU */}
      <div className="space-y-1">
        <div className="flex items-center justify-between text-zinc-300">
          <span className="flex items-center gap-1.5">
            <Cpu size={11} className="text-zinc-400" /> CPU ({snap.cpuCores} cores)
          </span>
          <span className="font-mono text-[10.5px]">
            {cpuPct}% · load {snap.loadAvg[0].toFixed(2)}
          </span>
        </div>
        <div className="h-1.5 w-full overflow-hidden rounded-full bg-white/10">
          <div
            className={`h-full transition-all ${barColor(cpuPct)}`}
            style={{ width: `${cpuPct}%` }}
          />
        </div>
      </div>

      {/* RAM + Process Tree RSS Breakdown */}
      <div className="space-y-1">
        <div className="flex items-center justify-between text-zinc-300">
          <span className="flex items-center gap-1.5">
            <MemoryStick size={11} className="text-zinc-400" /> RAM
          </span>
          <span className="font-mono text-[10.5px]">
            {(snap.ramUsedMb / 1024).toFixed(2)} / {(snap.ramTotalMb / 1024).toFixed(2)} GB ({ramPct}%)
          </span>
        </div>
        <div className="h-1.5 w-full overflow-hidden rounded-full bg-white/10">
          <div
            className={`h-full transition-all ${barColor(ramPct)}`}
            style={{ width: `${ramPct}%` }}
          />
        </div>
        <div className="flex flex-wrap gap-x-2.5 gap-y-0.5 font-mono text-[10px] text-zinc-500">
          <span>Daemon {snap.daemonRssMb.toFixed(0)}MB</span>
          <span>Browser {snap.browserRssMb.toFixed(0)}MB ({snap.browserState})</span>
          <span>Workers {snap.workerRssMb.toFixed(0)}MB</span>
          {snap.swapTotalMb > 0 && (
            <span>Swap {snap.swapUsedMb.toFixed(0)}/{snap.swapTotalMb.toFixed(0)}MB</span>
          )}
        </div>
      </div>

      {/* Disk / Storage */}
      <div className="space-y-1">
        <div className="flex items-center justify-between text-zinc-300">
          <span className="flex items-center gap-1.5">
            <HardDrive size={11} className="text-zinc-400" /> Storage
          </span>
          <span className="font-mono text-[10.5px]">
            {snap.diskFreeGb.toFixed(1)} GB free / {snap.diskTotalGb.toFixed(1)} GB
          </span>
        </div>
        <div className="h-1.5 w-full overflow-hidden rounded-full bg-white/10">
          <div
            className={`h-full transition-all ${barColor(diskPct)}`}
            style={{ width: `${diskPct}%` }}
          />
        </div>
        <div className="font-mono text-[10px] text-zinc-500">
          Vault & Profiles: {snap.vaultSizeMb.toFixed(1)} MB
        </div>
      </div>

      {/* Network Traffic & Concurrency Slots */}
      <div className="grid grid-cols-2 gap-2 border-t border-white/10 pt-2 font-mono text-[10px] text-zinc-400">
        <div>
          <div className="flex items-center gap-1 text-zinc-500">
            <Network size={10} /> Traffic
          </div>
          <div>
            ↓ {fmtBytes(snap.netRxBytes)} ({snap.netRxKbps.toFixed(0)} KB/s)
          </div>
          <div>
            ↑ {fmtBytes(snap.netTxBytes)} ({snap.netTxKbps.toFixed(0)} KB/s)
          </div>
        </div>
        <div>
          <div className="text-zinc-500">Worker Pools</div>
          <div>
            API: {snap.activeApiWorkers}/{snap.maxApiWorkers}
          </div>
          <div>
            Heavy (CLI/FF): {snap.activeHeavyWorkers}/{snap.maxHeavyWorkers}
          </div>
        </div>
      </div>
    </div>
  );
}
