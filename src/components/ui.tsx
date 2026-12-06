import type { ReactNode } from "react";
import { Hourglass, PenLine, Sparkles, X } from "lucide-react";
import { agentMeta, providerOf } from "../lib/api";
import { markFor } from "../lib/marks";

export type BotWorkStage = "coding" | "scanning" | "queued";

export function Avatar({
  id,
  size = 28,
  ringPct,
  ringColor,
  ringTitle,
  workingStage,
}: {
  id: string;
  size?: number;
  ringPct?: number | null;
  ringColor?: string;
  ringTitle?: string;
  workingStage?: BotWorkStage | null;
}) {
  const meta = id === "user" || id === "agentmux" ? null : agentMeta(id);
  const color = meta?.color ?? "#6B7280";
  const label =
    id === "user"
      ? "You"
      : meta
        ? meta.name[0]?.toUpperCase()
        : id === "agentmux"
          ? "A"
          : id[0]?.toUpperCase();
  // The provider's mark where we show one (see lib/marks.ts); Claude Code and custom agents get a letter.
  const mark = meta ? markFor(providerOf(id)?.id) : undefined;
  const dark = /^#(0|1)[0-9a-f]/i.test(color);
  const inner = (
    <div
      className={`flex shrink-0 items-center justify-center rounded-full font-display font-semibold text-white ${dark ? "ring-1 ring-white/20" : ""}`}
      style={{
        width: size,
        height: size,
        background: color,
        fontSize: size * 0.4,
      }}
      title={ringTitle ?? meta?.name ?? id}
    >
      {mark ? (
        <svg
          viewBox="0 0 24 24"
          fill="currentColor"
          fillRule="evenodd"
          width={size * 0.58}
          height={size * 0.58}
          aria-hidden
          dangerouslySetInnerHTML={{ __html: mark }}
        />
      ) : (
        label
      )}
    </div>
  );

  if (ringPct == null && !workingStage) return inner;

  const pad = 5;
  const outer = size + pad * 2;
  const stroke = 2.25;
  const r = (outer - stroke) / 2;
  const circ = 2 * Math.PI * r;
  const clamped = ringPct == null ? 0 : Math.max(0, Math.min(100, ringPct));
  const dashOffset = circ * (1 - clamped / 100);

  return (
    <div
      className="relative inline-flex shrink-0 items-center justify-center"
      style={{ width: outer, height: outer }}
      title={
        workingStage
          ? `${workingStage === "coding" ? "Working" : workingStage === "scanning" ? "Analyzing" : "Queued"}${ringTitle ? ` · ${ringTitle}` : ""}`
          : ringTitle ?? `${clamped}% quota remaining`
      }
    >
      {workingStage === "coding" && (
        <svg
          width={outer + 4}
          height={outer + 4}
          viewBox={`0 0 ${outer + 4} ${outer + 4}`}
          className="mesh-orbit pointer-events-none absolute -inset-0.5"
          aria-hidden
        >
          <circle
            cx={(outer + 4) / 2}
            cy={(outer + 4) / 2}
            r={(outer + 1) / 2}
            fill="none"
            stroke="#34d399"
            strokeWidth="1.75"
            strokeLinecap="round"
            strokeDasharray={`${circ * 0.28} ${circ}`}
          />
        </svg>
      )}
      {workingStage === "scanning" && (
        <span
          className="mesh-radar-ping pointer-events-none absolute inset-0 rounded-full border border-sky-400/70"
          aria-hidden
        />
      )}
      {workingStage === "queued" && (
        <span
          className="mesh-breathe pointer-events-none absolute inset-0 rounded-full border border-amber-400/50"
          aria-hidden
        />
      )}
      {ringPct != null && (
        <svg
          width={outer}
          height={outer}
          viewBox={`0 0 ${outer} ${outer}`}
          className="pointer-events-none absolute inset-0 -rotate-90"
          aria-hidden
        >
          <circle
            cx={outer / 2}
            cy={outer / 2}
            r={r}
            fill="none"
            stroke="rgba(255,255,255,0.10)"
            strokeWidth={stroke}
          />
          <circle
            cx={outer / 2}
            cy={outer / 2}
            r={r}
            fill="none"
            stroke={ringColor ?? "#10b981"}
            strokeWidth={stroke}
            strokeLinecap="round"
            strokeDasharray={circ}
            strokeDashoffset={dashOffset}
          />
        </svg>
      )}
      {inner}
    </div>
  );
}

/** Shared animated stage indicator across all Bots (Sidebar rows & Thread bar). */
export function BotWorkIndicator({
  stage,
  title,
}: {
  stage: BotWorkStage;
  title?: string;
}) {
  if (stage === "coding") {
    return (
      <span
        data-testid="bot-anim-coding"
        title={title ?? "Actively working / editing"}
        className="inline-flex items-center gap-1 rounded-full border border-emerald-500/30 bg-emerald-500/10 px-1.5 py-0.5 text-emerald-300"
      >
        <PenLine size={9.5} className="mesh-pen-wiggle text-sky-300" />
        <span className="inline-flex h-2.5 items-end gap-[1.5px]" aria-hidden>
          <span
            className="mesh-eq-bar w-[2px] h-full rounded-full bg-emerald-400"
            style={{ animationDelay: "0ms" }}
          />
          <span
            className="mesh-eq-bar w-[2px] h-full rounded-full bg-sky-400"
            style={{ animationDelay: "180ms" }}
          />
          <span
            className="mesh-eq-bar w-[2px] h-full rounded-full bg-emerald-300"
            style={{ animationDelay: "340ms" }}
          />
        </span>
      </span>
    );
  }
  if (stage === "scanning") {
    return (
      <span
        data-testid="bot-anim-scanning"
        title={title ?? "Reviewing / researching (read-only)"}
        className="relative inline-flex items-center gap-1 rounded-full border border-sky-400/35 bg-sky-500/10 px-1.5 py-0.5 text-sky-300"
      >
        <span className="relative flex h-2.5 w-2.5 items-center justify-center">
          <span className="mesh-radar-ping absolute inline-flex h-full w-full rounded-full bg-sky-400/60" />
          <Sparkles size={10} className="relative text-amber-300" />
        </span>
      </span>
    );
  }
  return (
    <span
      data-testid="bot-anim-queued"
      title={title ?? "Queued / waiting in inbox"}
      className="mesh-breathe inline-flex items-center gap-1 rounded-full border border-amber-400/35 bg-amber-500/10 px-1.5 py-0.5 text-amber-300"
    >
      <Hourglass size={9.5} />
    </span>
  );
}

export function TypingDots({ className = "" }: { className?: string }) {
  return (
    <span className={`inline-flex items-center gap-[2px] ${className}`} aria-hidden>
      <span
        className="mesh-typing-dot h-1 w-1 rounded-full bg-current"
        style={{ animationDelay: "0ms" }}
      />
      <span
        className="mesh-typing-dot h-1 w-1 rounded-full bg-current"
        style={{ animationDelay: "160ms" }}
      />
      <span
        className="mesh-typing-dot h-1 w-1 rounded-full bg-current"
        style={{ animationDelay: "320ms" }}
      />
    </span>
  );
}

export function Dot({
  on,
  pulse,
  tone,
}: {
  on: boolean;
  pulse?: boolean;
  tone?: "green" | "amber" | "red" | "zinc";
}) {
  const resolved = tone ?? (on ? "green" : pulse ? "amber" : "zinc");
  const color =
    resolved === "green"
      ? "bg-emerald-400"
      : resolved === "amber"
        ? "bg-amber-400"
        : resolved === "red"
          ? "bg-red-500"
          : "bg-zinc-600";
  const pingColor = resolved === "red" ? "bg-red-500" : "bg-amber-400";
  return (
    <span className="relative flex h-2 w-2">
      {pulse && (
        <span
          className={`absolute inline-flex h-full w-full animate-ping rounded-full ${pingColor} opacity-60`}
        />
      )}
      <span className={`relative inline-flex h-2 w-2 rounded-full ${color}`} />
    </span>
  );
}

export function Badge({
  children,
  tone = "zinc",
}: {
  children: ReactNode;
  tone?: "zinc" | "green" | "amber" | "red";
}) {
  const tones = {
    zinc: "bg-white/5 text-zinc-400",
    green: "bg-emerald-500/10 text-emerald-300",
    amber: "bg-amber-500/10 text-amber-300",
    red: "bg-red-500/10 text-red-300",
  };
  return (
    <span
      className={`rounded px-1.5 py-0.5 text-[10px] font-medium uppercase tracking-wide ${tones[tone]}`}
    >
      {children}
    </span>
  );
}

export function Modal({
  title,
  onClose,
  children,
  wide,
}: {
  title: string;
  onClose: () => void;
  children: ReactNode;
  wide?: boolean;
}) {
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-6"
      onMouseDown={onClose}
    >
      <div
        className={`flex max-h-[86vh] w-full flex-col rounded-xl border border-white/10 bg-[#161616] shadow-2xl ${wide ? "max-w-4xl" : "max-w-xl"}`}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-white/10 px-5 py-3">
          <h2 className="font-display text-sm font-semibold">{title}</h2>
          <button
            onClick={onClose}
            className="rounded p-1 text-zinc-400 hover:bg-white/10 hover:text-white"
          >
            <X size={16} />
          </button>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto p-5">{children}</div>
      </div>
    </div>
  );
}

export const btn =
  "inline-flex items-center gap-1.5 rounded-md border border-white/10 bg-white/5 px-3 py-1.5 text-xs font-medium text-zinc-200 hover:bg-white/10 disabled:opacity-40 disabled:hover:bg-white/5";
export const btnPrimary =
  "inline-flex items-center gap-1.5 rounded-md bg-white px-3 py-1.5 text-xs font-semibold text-black hover:bg-zinc-200 disabled:opacity-40";

export function MeshBotVisorLogo({ size = 28 }: { size?: number }) {
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      width={size}
      height={size}
      viewBox="0 0 512 512"
      role="img"
      aria-label="MeshBot"
      className="shrink-0 drop-shadow-sm"
    >
      <defs>
        <linearGradient id="mb-ceramic" x1="0" y1="0" x2=".8" y2="1" gradientUnits="objectBoundingBox">
          <stop stopColor="#fffbf5" />
          <stop offset=".45" stopColor="#f8efe6" />
          <stop offset="1" stopColor="#efe4db" />
        </linearGradient>
        <radialGradient id="mb-upperLight" cx=".33" cy=".10" r=".94">
          <stop stopColor="#fff" stopOpacity=".42" />
          <stop offset="1" stopColor="#fff8ef" stopOpacity="0" />
        </radialGradient>
        <linearGradient id="mb-rightFinish" x1=".25" y1="0" x2=".65" y2="1">
          <stop stopColor="#4e4c54" />
          <stop offset=".12" stopColor="#343239" />
          <stop offset=".56" stopColor="#28272c" />
          <stop offset=".94" stopColor="#1b1a1d" />
          <stop offset="1" stopColor="#111113" />
        </linearGradient>
        <linearGradient id="mb-leftFinish" x1=".22" y1="0" x2=".69" y2="1">
          <stop stopColor="#57545c" />
          <stop offset=".12" stopColor="#39363f" />
          <stop offset=".51" stopColor="#302e36" />
          <stop offset=".88" stopColor="#252429" />
          <stop offset="1" stopColor="#171619" />
        </linearGradient>
        <linearGradient id="mb-mint" x1="0" y1="0" x2=".9" y2="1">
          <stop stopColor="#91ffce" />
          <stop offset=".55" stopColor="#7dfac1" />
          <stop offset="1" stopColor="#6ef5b6" />
        </linearGradient>
        <filter id="mb-soft" x="-.3" y="-.3" width="1.6" height="1.6">
          <feGaussianBlur stdDeviation="5" />
        </filter>
        <filter id="mb-glow" x="-.8" y="-.8" width="2.6" height="2.6">
          <feGaussianBlur stdDeviation="10" />
        </filter>
        <filter id="mb-rim" x="-.2" y="-.2" width="1.4" height="1.4">
          <feGaussianBlur stdDeviation="1.6" />
        </filter>
        <path
          id="mb-shell"
          d="M117 4 Q151 2 257 2 T396 4 C464 5 499 40 503 110 Q506 155 506 254 T503 397 C500 463 465 503 396 507 Q270 511 119 507 C50 506 10 469 6 403 Q2 338 2 253 T5 113 C8 44 47 7 117 4Z"
        />
        <path
          id="mb-visor"
          d="M145 157 C89 157 51 187 42 235 C32 282 44 327 78 355 C97 371 119 379 148 379 H352 C407 379 448 352 461 308 C476 260 463 208 432 181 C413 165 389 157 354 157Z"
        />
        <path
          id="mb-plate"
          d="M145 157 H319 C330 157 335 160 333 172 C331 185 324 213 316 227 C310 238 301 241 282 245 L248 251 C226 255 216 263 210 280 C201 305 191 344 182 369 Q180 377 190 379 H148 C119 379 97 371 78 355 C44 327 32 282 42 235 C51 187 89 157 145 157Z"
        />
        <clipPath id="mb-inShell">
          <use href="#mb-shell" />
        </clipPath>
        <clipPath id="mb-inVisor">
          <use href="#mb-visor" />
        </clipPath>
        <clipPath id="mb-inPlate">
          <use href="#mb-plate" />
        </clipPath>
        <g id="mb-eyes">
          <rect x="109" y="236" width="67" height="68" rx="14" />
          <rect x="329" y="236" width="67" height="68" rx="14" />
        </g>
      </defs>
      <g>
        <use href="#mb-shell" fill="url(#mb-ceramic)" />
        <g clipPath="url(#mb-inShell)">
          <use href="#mb-shell" fill="url(#mb-upperLight)" />
          <use
            href="#mb-shell"
            fill="none"
            stroke="#bda48a"
            strokeWidth="10"
            opacity=".42"
            filter="url(#mb-soft)"
          />
          <path
            d="M9 378 V134 Q7 13 124 9 H389"
            fill="none"
            stroke="white"
            strokeWidth="4"
            opacity=".8"
            filter="url(#mb-rim)"
          />
        </g>
      </g>
      <g className="mb-visor-face">
        <g>
          <use
            href="#mb-visor"
            transform="translate(0 8)"
            fill="#5d4937"
            opacity=".36"
            filter="url(#mb-soft)"
          />
          <use href="#mb-visor" fill="url(#mb-rightFinish)" />
          <g clipPath="url(#mb-inVisor)">
            <use
              href="#mb-visor"
              fill="none"
              stroke="#111012"
              strokeWidth="8"
              opacity=".6"
              filter="url(#mb-soft)"
            />
            <path
              d="M340 160 C399 157 443 172 459 229"
              fill="none"
              stroke="#a19ba4"
              strokeWidth="3"
              opacity=".45"
              filter="url(#mb-rim)"
            />
            <use
              href="#mb-plate"
              transform="translate(2.5 2.5)"
              fill="#060607"
              filter="url(#mb-rim)"
            />
            <use href="#mb-plate" fill="url(#mb-leftFinish)" />
            <g clipPath="url(#mb-inPlate)">
              <use
                href="#mb-plate"
                fill="none"
                stroke="#151417"
                strokeWidth="7"
                opacity=".5"
                filter="url(#mb-soft)"
              />
              <path
                d="M42 250 C48 186 86 158 146 159 H318"
                fill="none"
                stroke="#a6a1aa"
                strokeWidth="3.5"
                opacity=".55"
                filter="url(#mb-rim)"
              />
            </g>
          </g>
        </g>
        <g className="mb-visor-gaze">
          <g className="mb-visor-blink">
            <g>
              <use
                href="#mb-eyes"
                fill="#20ea8e"
                opacity=".47"
                filter="url(#mb-glow)"
              />
              <use href="#mb-eyes" fill="url(#mb-mint)" />
            </g>
          </g>
        </g>
      </g>
    </svg>
  );
}
