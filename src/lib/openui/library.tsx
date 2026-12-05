import {
  createContext,
  useContext,
  useState,
  type ReactNode,
} from "react";
import {
  action,
  createLibrary,
  defineAction,
  defineComponent,
  type DefinedComponent,
  reactive,
  useFormName,
  useGetFieldValue,
  useRenderNode,
  useSetDefaultValue,
  useSetFieldValue,
  useStateField,
  useTriggerAction,
} from "@openuidev/react-lang";
import { z } from "zod/v4";
import {
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Mail,
  Send,
  ShieldAlert,
  X,
} from "lucide-react";

export type UiBlockStatus =
  | "idle"
  | "submitting"
  | "submitted"
  | "rejected"
  | "error"
  | string;

export interface UiBlockContextValue {
  status: UiBlockStatus;
  resultNote?: string | null;
}

export const UiBlockContext = createContext<UiBlockContextValue>({
  status: "idle",
  resultNote: null,
});

export const useUiBlockStatus = () => useContext(UiBlockContext);

// ── Custom Actions ──

export const submitDraftAction = defineAction({
  name: "SubmitDraft",
  description:
    "Approves and submits the current interactive draft or form (with any user edits in formState) back to the originating agent to execute.",
  params: z.object({
    actionName: z.string(),
    summary: z.string().optional(),
  }),
});

export const rejectDraftAction = defineAction({
  name: "RejectDraft",
  description:
    "Rejects or discards the current draft locally without executing the action.",
  params: z.object({
    reason: z.string().optional(),
  }),
});

export const copyTextAction = defineAction({
  name: "CopyText",
  description: "Copies the supplied text to the clipboard.",
  params: z.object({
    text: z.string(),
  }),
});

// ── Shared helpers ──

const inputCls =
  "w-full select-text rounded-md border border-white/10 bg-black/40 px-2.5 py-1.5 text-[12px] text-zinc-100 outline-none placeholder:text-zinc-600 focus:border-white/30 disabled:opacity-60";

const toneText = {
  zinc: "bg-white/5 text-zinc-300 border-white/10",
  green: "bg-emerald-500/10 text-emerald-300 border-emerald-500/20",
  amber: "bg-amber-500/10 text-amber-300 border-amber-500/20",
  red: "bg-red-500/10 text-red-300 border-red-500/20",
  sky: "bg-sky-500/10 text-sky-300 border-sky-500/20",
} as const;

const buttonVariantCls = {
  primary:
    "bg-white text-black hover:bg-zinc-200 disabled:opacity-40 disabled:hover:bg-white",
  secondary:
    "border border-white/15 bg-white/5 text-zinc-200 hover:bg-white/10 disabled:opacity-40",
  danger:
    "border border-red-500/30 bg-red-500/15 text-red-200 hover:bg-red-500/25 disabled:opacity-40",
  ghost: "text-zinc-400 hover:bg-white/10 hover:text-zinc-100 disabled:opacity-40",
} as const;

function StatusPill({ status }: { status: UiBlockStatus }) {
  const map: Record<string, { label: string; cls: string }> = {
    idle: { label: "Draft", cls: toneText.zinc },
    submitting: { label: "Sending…", cls: toneText.amber },
    submitted: { label: "Sent / Approved", cls: toneText.green },
    rejected: { label: "Discarded", cls: toneText.red },
    error: { label: "Error", cls: toneText.red },
  };
  const item = map[status] ?? { label: status, cls: toneText.zinc };
  return (
    <span
      className={`rounded border px-1.5 py-0.5 text-[10px] font-medium uppercase tracking-wide ${item.cls}`}
    >
      {item.label}
    </span>
  );
}

// ── Primitives & Layout Components ──

export const TextContent = defineComponent({
  name: "TextContent",
  description: "Displays text content.",
  props: z.object({
    text: z.string(),
    size: z.enum(["sm", "md", "lg"]).optional(),
  }),
  component: ({ props, bindSource }) => {
    const sizeCls =
      props.size === "lg"
        ? "text-[14px] text-zinc-100"
        : props.size === "sm"
          ? "text-[11.5px] text-zinc-400"
          : "text-[12.5px] text-zinc-200";
    return (
      <div
        {...bindSource?.()}
        className={`whitespace-pre-wrap break-words leading-relaxed ${sizeCls}`}
      >
        {props.text}
      </div>
    );
  },
});

export const BadgeTag = defineComponent({
  name: "BadgeTag",
  description: "Compact status pill.",
  props: z.object({
    text: z.string(),
    tone: z.enum(["zinc", "green", "amber", "red", "sky"]).optional(),
  }),
  component: ({ props, bindSource }) => (
    <span
      {...bindSource?.()}
      className={`inline-flex items-center rounded border px-1.5 py-0.5 text-[10px] font-medium uppercase tracking-wide ${toneText[props.tone ?? "zinc"]}`}
    >
      {props.text}
    </span>
  ),
});

export const Separator = defineComponent({
  name: "Separator",
  description: "Horizontal divider line.",
  props: z.object({}),
  component: () => <hr className="my-2 border-white/10" />,
});

export const Callout = defineComponent({
  name: "Callout",
  description: "Status or warning callout banner.",
  props: z.object({
    variant: z.enum(["info", "success", "warning", "error"]).default("info"),
    title: z.string(),
    description: z.string().optional(),
  }),
  component: ({ props, bindSource }) => {
    const cls =
      props.variant === "success"
        ? toneText.green
        : props.variant === "warning"
          ? toneText.amber
          : props.variant === "error"
            ? toneText.red
            : toneText.sky;
    return (
      <div {...bindSource?.()} className={`rounded-lg border px-3 py-2 text-xs ${cls}`}>
        <div className="font-semibold">{props.title}</div>
        {props.description && (
          <div className="mt-0.5 opacity-85">{props.description}</div>
        )}
      </div>
    );
  },
});

export const KeyValue = defineComponent({
  name: "KeyValue",
  description: "Single label/value row.",
  props: z.object({
    label: z.string(),
    value: z.union([z.string(), z.number(), z.boolean()]),
  }),
  component: ({ props, bindSource }) => (
    <div
      {...bindSource?.()}
      className="flex items-baseline justify-between gap-3 border-b border-white/5 py-1 text-xs last:border-b-0"
    >
      <span className="text-zinc-500">{props.label}</span>
      <span className="select-text text-right font-mono text-[11.5px] text-zinc-200">
        {String(props.value)}
      </span>
    </div>
  ),
});

export const KeyValueList = defineComponent({
  name: "KeyValueList",
  description: "Group of KeyValue rows.",
  props: z.object({
    items: z.array(KeyValue.ref),
  }),
  component: ({ props, renderNode, bindSource }) => (
    <div
      {...bindSource?.()}
      className="rounded-md border border-white/10 bg-black/25 px-3 py-1.5"
    >
      {props.items.map((item, i) => (
        <div key={i}>{renderNode(item)}</div>
      ))}
    </div>
  ),
});

export const Metric = defineComponent({
  name: "Metric",
  description: "Single KPI metric tile.",
  props: z.object({
    label: z.string(),
    value: z.union([z.string(), z.number()]),
    delta: z.string().optional(),
    tone: z.enum(["zinc", "green", "amber", "red", "sky"]).optional(),
  }),
  component: ({ props, bindSource }) => {
    const deltaCls =
      props.tone === "green"
        ? "text-emerald-400"
        : props.tone === "amber"
          ? "text-amber-300"
          : props.tone === "red"
            ? "text-red-400"
            : props.tone === "sky"
              ? "text-sky-300"
              : "text-zinc-400";
    return (
      <div
        {...bindSource?.()}
        className="rounded-lg border border-white/10 bg-white/[0.03] px-3 py-2.5"
      >
        <div className="text-[11px] text-zinc-500">{props.label}</div>
        <div className="mt-1 flex items-baseline gap-2">
          <span className="font-display text-base font-semibold text-zinc-100">
            {String(props.value)}
          </span>
          {props.delta && (
            <span className={`font-mono text-[11px] ${deltaCls}`}>
              {props.delta}
            </span>
          )}
        </div>
      </div>
    );
  },
});

export const MetricGrid = defineComponent({
  name: "MetricGrid",
  description: "Responsive grid of Metric tiles.",
  props: z.object({
    items: z.array(Metric.ref),
    columns: z.number().min(1).max(4).optional(),
  }),
  component: ({ props, renderNode, bindSource }) => {
    const cols = props.columns ?? 3;
    const gridCls =
      cols === 1
        ? "grid-cols-1"
        : cols === 2
          ? "grid-cols-2"
          : cols === 4
            ? "grid-cols-2 sm:grid-cols-4"
            : "grid-cols-2 sm:grid-cols-3";
    return (
      <div {...bindSource?.()} className={`grid gap-2 ${gridCls}`}>
        {props.items.map((item, i) => (
          <div key={i}>{renderNode(item)}</div>
        ))}
      </div>
    );
  },
});

export const CodeSnippet = defineComponent({
  name: "CodeSnippet",
  description: "Monospace code snippet with copy button.",
  props: z.object({
    code: z.string(),
    language: z.string().optional(),
  }),
  component: ({ props, bindSource }) => {
    const [copied, setCopied] = useState(false);
    return (
      <div
        {...bindSource?.()}
        className="overflow-hidden rounded-md border border-white/10 bg-black/50"
      >
        <div className="flex items-center justify-between border-b border-white/10 px-3 py-1 text-[10.5px] text-zinc-500">
          <span className="font-mono">{props.language || "code"}</span>
          <button
            type="button"
            onClick={() => {
              navigator.clipboard?.writeText(props.code).catch(() => {});
              setCopied(true);
              setTimeout(() => setCopied(false), 1200);
            }}
            className="inline-flex items-center gap-1 hover:text-zinc-200"
          >
            {copied ? <Check size={11} /> : <Copy size={11} />}
            {copied ? "Copied" : "Copy"}
          </button>
        </div>
        <pre className="overflow-x-auto p-3 font-mono text-[11px] leading-relaxed text-zinc-200">
          <code>{props.code}</code>
        </pre>
      </div>
    );
  },
});

export const CardHeader = defineComponent({
  name: "CardHeader",
  description: "Header row inside a Card or layout.",
  props: z.object({
    title: z.string(),
    subtitle: z.string().optional(),
    badge: z.string().optional(),
  }),
  component: ({ props, bindSource }) => (
    <div {...bindSource?.()} className="flex items-start justify-between gap-2">
      <div>
        <div className="font-display text-sm font-semibold text-zinc-100">
          {props.title}
        </div>
        {props.subtitle && (
          <div className="mt-0.5 text-[11.5px] text-zinc-400">
            {props.subtitle}
          </div>
        )}
      </div>
      {props.badge && (
        <span className="rounded border border-white/10 bg-white/5 px-1.5 py-0.5 text-[10px] font-medium uppercase tracking-wide text-zinc-300">
          {props.badge}
        </span>
      )}
    </div>
  ),
});

// ── Tables & Charts ──

export const Col = defineComponent({
  name: "Col",
  description: "Column inside Table.",
  props: z.object({
    header: z.string(),
    values: z.array(z.union([z.string(), z.number(), z.boolean(), z.null()])),
  }),
  component: () => null,
});

export const Table = defineComponent({
  name: "Table",
  description: "Tabular display composed from Col(header, values) definitions.",
  props: z.object({
    columns: z.array(Col.ref),
  }),
  component: ({ props, bindSource }) => {
    const cols = props.columns.map((c) => {
      const p = (c as { props?: { header?: string; values?: unknown[] } })
        ?.props;
      return {
        header: p?.header ?? "",
        values: Array.isArray(p?.values) ? p.values : [],
      };
    });
    const rowCount = cols.reduce((m, c) => Math.max(m, c.values.length), 0);
    return (
      <div
        {...bindSource?.()}
        className="overflow-x-auto rounded-lg border border-white/10"
      >
        <table className="w-full border-collapse text-left text-[12px]">
          <thead>
            <tr className="border-b border-white/10 bg-white/[0.04]">
              {cols.map((c, idx) => (
                <th
                  key={idx}
                  className="px-3 py-1.5 font-semibold text-zinc-300"
                >
                  {c.header}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {Array.from({ length: rowCount }).map((_, rIdx) => (
              <tr
                key={rIdx}
                className="border-b border-white/5 last:border-b-0 hover:bg-white/[0.02]"
              >
                {cols.map((c, cIdx) => (
                  <td key={cIdx} className="px-3 py-1.5 text-zinc-300">
                    {c.values[rIdx] == null ? "—" : String(c.values[rIdx])}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    );
  },
});

const seriesPalette = ["#34d399", "#38bdf8", "#fbbf24", "#f87171", "#a78bfa"];

export const BarChart = defineComponent({
  name: "BarChart",
  description: "Responsive inline SVG bar chart.",
  props: z.object({
    labels: z.array(z.string()),
    series: z.array(
      z.object({
        name: z.string(),
        data: z.array(z.number()),
      }),
    ),
    title: z.string().optional(),
  }),
  component: ({ props, bindSource }) => {
    const maxVal = Math.max(
      1,
      ...props.series.flatMap((s) => s.data.map((n) => (Number.isFinite(n) ? n : 0))),
    );
    const nGroups = Math.max(1, props.labels.length);
    const nSeries = Math.max(1, props.series.length);
    const width = 460;
    const height = 160;
    const padL = 28;
    const padR = 10;
    const padT = 12;
    const padB = 26;
    const innerW = width - padL - padR;
    const innerH = height - padT - padB;
    const groupW = innerW / nGroups;
    const barW = Math.max(6, Math.min(28, (groupW - 8) / nSeries));

    return (
      <div
        {...bindSource?.()}
        data-testid="openui-bar-chart"
        className="rounded-lg border border-white/10 bg-black/25 p-3"
      >
        {props.title && (
          <div className="mb-2 text-xs font-semibold text-zinc-200">
            {props.title}
          </div>
        )}
        <svg
          viewBox={`0 0 ${width} ${height}`}
          width="100%"
          height={height}
          className="block h-40 w-full"
        >
          <line
            x1={padL}
            y1={padT + innerH}
            x2={width - padR}
            y2={padT + innerH}
            stroke="rgba(255,255,255,0.12)"
          />
          {props.labels.map((lbl, gIdx) => {
            const gx = padL + gIdx * groupW + (groupW - barW * nSeries) / 2;
            return (
              <g key={gIdx}>
                {props.series.map((s, sIdx) => {
                  const val = Math.max(0, s.data[gIdx] ?? 0);
                  const bh = (val / maxVal) * innerH;
                  const bx = gx + sIdx * barW;
                  const by = padT + innerH - bh;
                  return (
                    <rect
                      key={sIdx}
                      x={bx}
                      y={by}
                      width={Math.max(2, barW - 2)}
                      height={bh}
                      rx={2}
                      fill={seriesPalette[sIdx % seriesPalette.length]}
                      opacity={0.88}
                    >
                      <title>{`${lbl} · ${s.name}: ${val}`}</title>
                    </rect>
                  );
                })}
                <text
                  x={padL + gIdx * groupW + groupW / 2}
                  y={height - 8}
                  textAnchor="middle"
                  fill="#71717a"
                  fontSize="10"
                >
                  {lbl.slice(0, 8)}
                </text>
              </g>
            );
          })}
        </svg>
        <div className="mt-1 flex flex-wrap gap-3 text-[10.5px] text-zinc-400">
          {props.series.map((s, i) => (
            <span key={i} className="inline-flex items-center gap-1.5">
              <span
                className="h-2 w-2 rounded-sm"
                style={{ background: seriesPalette[i % seriesPalette.length] }}
              />
              {s.name}
            </span>
          ))}
        </div>
      </div>
    );
  },
});

export const LineChart = defineComponent({
  name: "LineChart",
  description: "Responsive inline SVG line chart.",
  props: z.object({
    labels: z.array(z.string()),
    series: z.array(
      z.object({
        name: z.string(),
        data: z.array(z.number()),
      }),
    ),
    title: z.string().optional(),
  }),
  component: ({ props, bindSource }) => {
    const maxVal = Math.max(
      1,
      ...props.series.flatMap((s) => s.data.map((n) => (Number.isFinite(n) ? n : 0))),
    );
    const nPts = Math.max(1, props.labels.length);
    const width = 460;
    const height = 160;
    const padL = 24;
    const padR = 14;
    const padT = 14;
    const padB = 26;
    const innerW = width - padL - padR;
    const innerH = height - padT - padB;

    const xFor = (i: number) =>
      nPts === 1 ? padL + innerW / 2 : padL + (i / (nPts - 1)) * innerW;
    const yFor = (v: number) => padT + innerH - (Math.max(0, v) / maxVal) * innerH;

    return (
      <div
        {...bindSource?.()}
        className="rounded-lg border border-white/10 bg-black/25 p-3"
      >
        {props.title && (
          <div className="mb-2 text-xs font-semibold text-zinc-200">
            {props.title}
          </div>
        )}
        <svg viewBox={`0 0 ${width} ${height}`} className="h-40 w-full">
          <line
            x1={padL}
            y1={padT + innerH}
            x2={width - padR}
            y2={padT + innerH}
            stroke="rgba(255,255,255,0.12)"
          />
          {props.series.map((s, sIdx) => {
            const pts = props.labels
              .map((_, i) => `${xFor(i)},${yFor(s.data[i] ?? 0)}`)
              .join(" ");
            const color = seriesPalette[sIdx % seriesPalette.length];
            return (
              <g key={sIdx}>
                <polyline
                  fill="none"
                  stroke={color}
                  strokeWidth="2"
                  points={pts}
                />
                {props.labels.map((lbl, i) => (
                  <circle
                    key={i}
                    cx={xFor(i)}
                    cy={yFor(s.data[i] ?? 0)}
                    r="3"
                    fill={color}
                  >
                    <title>{`${lbl} · ${s.name}: ${s.data[i] ?? 0}`}</title>
                  </circle>
                ))}
              </g>
            );
          })}
          {props.labels.map((lbl, i) => (
            <text
              key={i}
              x={xFor(i)}
              y={height - 8}
              textAnchor="middle"
              fill="#71717a"
              fontSize="10"
            >
              {lbl.slice(0, 8)}
            </text>
          ))}
        </svg>
      </div>
    );
  },
});

// ── Form Primitives & Buttons ──

export const Button = defineComponent({
  name: "Button",
  description: "Clickable button that runs an OpenUI Action.",
  props: z.object({
    label: z.string(),
    action: action().optional(),
    variant: z.enum(["primary", "secondary", "danger", "ghost"]).optional(),
  }),
  component: ({ props, bindSource }) => {
    const triggerAction = useTriggerAction();
    const formName = useFormName();
    const { status } = useUiBlockStatus();
    const locked = status === "submitting" || status === "submitted" || status === "rejected";
    return (
      <button
        {...bindSource?.()}
        type="button"
        disabled={locked}
        onClick={() => triggerAction(props.label, formName, props.action)}
        className={`inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition ${buttonVariantCls[props.variant ?? "primary"]}`}
      >
        {props.label}
      </button>
    );
  },
});

export const Buttons = defineComponent({
  name: "Buttons",
  description: "Horizontal row of Button items.",
  props: z.object({
    items: z.array(Button.ref),
  }),
  component: ({ props, renderNode, bindSource }) => (
    <div {...bindSource?.()} className="flex flex-wrap items-center gap-2">
      {props.items.map((btn, i) => (
        <span key={i}>{renderNode(btn)}</span>
      ))}
    </div>
  ),
});

export const Input = defineComponent({
  name: "Input",
  description: "Single-line input field bound to reactive $var or form state.",
  props: z.object({
    name: z.string(),
    placeholder: z.string().optional(),
    type: z.enum(["text", "email", "number", "url"]).optional(),
    rules: z.record(z.string(), z.unknown()).optional(),
    value: reactive(z.string()).optional(),
  }),
  component: ({ props, bindSource }) => {
    const formName = useFormName();
    const getField = useGetFieldValue();
    const setField = useSetFieldValue();
    const field = useStateField<string>(props.name, props.value as never);
    const { status } = useUiBlockStatus();
    const locked = status === "submitting" || status === "submitted" || status === "rejected";

    const currentVal = String(
      field.value ?? getField(formName, props.name) ?? "",
    );

    useSetDefaultValue({
      formName,
      componentType: "Input",
      name: props.name,
      existingValue: getField(formName, props.name),
      defaultValue: currentVal,
    });

    return (
      <input
        {...bindSource?.()}
        type={props.type ?? "text"}
        name={props.name}
        value={currentVal}
        disabled={locked}
        placeholder={props.placeholder}
        onChange={(e) => {
          field.setValue(e.target.value);
          setField(formName, "Input", props.name, e.target.value, true);
        }}
        className={inputCls}
      />
    );
  },
});

export const Textarea = defineComponent({
  name: "Textarea",
  description: "Multi-line textarea bound to reactive $var or form state.",
  props: z.object({
    name: z.string(),
    placeholder: z.string().optional(),
    rows: z.number().min(2).max(16).optional(),
    value: reactive(z.string()).optional(),
  }),
  component: ({ props, bindSource }) => {
    const formName = useFormName();
    const getField = useGetFieldValue();
    const setField = useSetFieldValue();
    const field = useStateField<string>(props.name, props.value as never);
    const { status } = useUiBlockStatus();
    const locked = status === "submitting" || status === "submitted" || status === "rejected";

    const currentVal = String(
      field.value ?? getField(formName, props.name) ?? "",
    );

    return (
      <textarea
        {...bindSource?.()}
        name={props.name}
        rows={props.rows ?? 4}
        value={currentVal}
        disabled={locked}
        placeholder={props.placeholder}
        onChange={(e) => {
          field.setValue(e.target.value);
          setField(formName, "Textarea", props.name, e.target.value, true);
        }}
        className={`${inputCls} resize-y font-sans leading-relaxed`}
      />
    );
  },
});

export const SelectItem = defineComponent({
  name: "SelectItem",
  description: "Option item inside Select.",
  props: z.object({
    value: z.string(),
    label: z.string(),
  }),
  component: () => null,
});

export const Select = defineComponent({
  name: "Select",
  description: "Dropdown select bound to reactive $var or form state.",
  props: z.object({
    name: z.string(),
    items: z.array(SelectItem.ref),
    placeholder: z.string().optional(),
    rules: z.record(z.string(), z.unknown()).optional(),
    value: reactive(z.string()).optional(),
  }),
  component: ({ props, bindSource }) => {
    const formName = useFormName();
    const getField = useGetFieldValue();
    const setField = useSetFieldValue();
    const field = useStateField<string>(props.name, props.value as never);
    const { status } = useUiBlockStatus();
    const locked = status === "submitting" || status === "submitted" || status === "rejected";

    const opts = props.items.map((it) => {
      const p = (it as { props?: { value?: string; label?: string } })?.props;
      return { value: p?.value ?? "", label: p?.label ?? p?.value ?? "" };
    });
    const currentVal = String(
      field.value ?? getField(formName, props.name) ?? opts[0]?.value ?? "",
    );

    return (
      <select
        {...bindSource?.()}
        name={props.name}
        value={currentVal}
        disabled={locked}
        onChange={(e) => {
          field.setValue(e.target.value);
          setField(formName, "Select", props.name, e.target.value, true);
        }}
        className={inputCls}
      >
        {props.placeholder && <option value="">{props.placeholder}</option>}
        {opts.map((o) => (
          <option key={o.value} value={o.value}>
            {o.label}
          </option>
        ))}
      </select>
    );
  },
});

export const Checkbox = defineComponent({
  name: "Checkbox",
  description: "Boolean checkbox bound to reactive $var or form state.",
  props: z.object({
    name: z.string(),
    label: z.string(),
    value: reactive(z.boolean()).optional(),
  }),
  component: ({ props, bindSource }) => {
    const formName = useFormName();
    const getField = useGetFieldValue();
    const setField = useSetFieldValue();
    const field = useStateField<boolean>(props.name, props.value as never);
    const { status } = useUiBlockStatus();
    const locked = status === "submitting" || status === "submitted" || status === "rejected";
    const checked = Boolean(field.value ?? getField(formName, props.name));

    return (
      <label
        {...bindSource?.()}
        className="flex cursor-pointer items-center gap-2 text-xs text-zinc-300"
      >
        <input
          type="checkbox"
          checked={checked}
          disabled={locked}
          onChange={(e) => {
            field.setValue(e.target.checked);
            setField(formName, "Checkbox", props.name, e.target.checked, true);
          }}
        />
        <span>{props.label}</span>
      </label>
    );
  },
});

export const Switch = defineComponent({
  name: "Switch",
  description: "Boolean toggle switch bound to reactive $var or form state.",
  props: z.object({
    name: z.string(),
    label: z.string(),
    value: reactive(z.boolean()).optional(),
  }),
  component: ({ props, bindSource }) => {
    const formName = useFormName();
    const getField = useGetFieldValue();
    const setField = useSetFieldValue();
    const field = useStateField<boolean>(props.name, props.value as never);
    const { status } = useUiBlockStatus();
    const locked = status === "submitting" || status === "submitted" || status === "rejected";
    const checked = Boolean(field.value ?? getField(formName, props.name));

    return (
      <button
        {...bindSource?.()}
        type="button"
        disabled={locked}
        onClick={() => {
          const next = !checked;
          field.setValue(next);
          setField(formName, "Switch", props.name, next, true);
        }}
        className="inline-flex items-center gap-2 text-xs text-zinc-300 disabled:opacity-50"
      >
        <span
          className={`flex h-4 w-7 items-center rounded-full p-0.5 transition ${checked ? "bg-emerald-500" : "bg-white/15"}`}
        >
          <span
            className={`h-3 w-3 rounded-full bg-white transition ${checked ? "translate-x-3" : "translate-x-0"}`}
          />
        </span>
        <span>{props.label}</span>
      </button>
    );
  },
});

export const FormControl = defineComponent({
  name: "FormControl",
  description: "Labeled form field wrapper.",
  props: z.object({
    label: z.string(),
    input: z.union([Input.ref, Textarea.ref, Select.ref, Checkbox.ref, Switch.ref]),
    hint: z.string().optional(),
  }),
  component: ({ props, renderNode, bindSource }) => (
    <div {...bindSource?.()} className="space-y-1">
      <div className="text-[11px] font-medium text-zinc-400">{props.label}</div>
      {renderNode(props.input)}
      {props.hint && (
        <div className="text-[10.5px] text-zinc-500">{props.hint}</div>
      )}
    </div>
  ),
});

export const Form = defineComponent({
  name: "Form",
  description: "Form container with labeled fields and action buttons.",
  props: z.object({
    name: z.string(),
    buttons: z.union([Buttons.ref, Button.ref]),
    fields: z.array(FormControl.ref).optional(),
  }),
  component: ({ props, renderNode, bindSource }) => (
    <div
      {...bindSource?.()}
      className="space-y-3 rounded-lg border border-white/10 bg-white/[0.02] p-3"
    >
      {props.fields && props.fields.length > 0 && (
        <div className="space-y-2.5">
          {props.fields.map((f, i) => (
            <div key={i}>{renderNode(f)}</div>
          ))}
        </div>
      )}
      <div className="border-t border-white/10 pt-2.5">
        {renderNode(props.buttons)}
      </div>
    </div>
  ),
});

// ── Workflow & Approval Cards (Grok Gmail Draft, Approval Gate, Option Picker) ──

export const EmailDraft = defineComponent({
  name: "EmailDraft",
  description:
    "Gmail-style editable email draft card with From, To, Cc, Subject, Body, Send button, and Discard button.",
  props: z.object({
    to: reactive(z.string()),
    subject: reactive(z.string()),
    body: reactive(z.string()),
    from: reactive(z.string()).optional(),
    cc: reactive(z.string()).optional(),
    bcc: reactive(z.string()).optional(),
    providerLabel: z.string().optional(),
    sendLabel: z.string().optional(),
    rejectLabel: z.string().optional(),
  }),
  component: ({ props, bindSource }) => {
    const triggerAction = useTriggerAction();
    const getField = useGetFieldValue();
    const setField = useSetFieldValue();
    const { status, resultNote } = useUiBlockStatus();
    const locked =
      status === "submitting" || status === "submitted" || status === "rejected";
    const formName = "email_draft";

    const toField = useStateField<string>("to", props.to as never);
    const fromField = useStateField<string>("from", props.from as never);
    const ccField = useStateField<string>("cc", props.cc as never);
    const subjectField = useStateField<string>("subject", props.subject as never);
    const bodyField = useStateField<string>("body", props.body as never);

    const val = (
      f: { value: unknown },
      key: string,
      fallback?: string,
    ): string =>
      String(getField(formName, key) ?? f.value ?? fallback ?? "");

    const fromVal = val(fromField, "from", typeof props.from === "string" ? props.from : "");
    const toVal = val(toField, "to", typeof props.to === "string" ? props.to : "");
    const ccVal = val(ccField, "cc", typeof props.cc === "string" ? props.cc : "");
    const subjectVal = val(
      subjectField,
      "subject",
      typeof props.subject === "string" ? props.subject : "",
    );
    const bodyVal = val(
      bodyField,
      "body",
      typeof props.body === "string" ? props.body : "",
    );

    const update = (
      f: { setValue: (v: string) => void },
      key: string,
      next: string,
    ) => {
      f.setValue(next);
      setField(formName, "EmailDraft", key, next, true);
    };

    const sendLabel = props.sendLabel || "Send Email";
    const rejectLabel = props.rejectLabel || "Discard";

    return (
      <div
        {...bindSource?.()}
        className="overflow-hidden rounded-lg border border-white/15 bg-[#151515] shadow-lg"
      >
        <div className="flex items-center gap-2 border-b border-white/10 bg-white/[0.03] px-3.5 py-2">
          <Mail size={14} className="text-sky-400" />
          <span className="font-display text-xs font-semibold text-zinc-100">
            Email Draft
          </span>
          {props.providerLabel && (
            <span className="text-[10.5px] text-zinc-500">
              · {props.providerLabel}
            </span>
          )}
          <div className="ml-auto">
            <StatusPill status={status} />
          </div>
        </div>

        <div className="space-y-2 p-3.5 text-xs">
          {fromVal && (
            <div className="grid grid-cols-[54px_1fr] items-center gap-2">
              <span className="text-[11px] text-zinc-500">From</span>
              <input
                type="text"
                aria-label="From"
                value={fromVal}
                disabled={locked}
                onChange={(e) => update(fromField, "from", e.target.value)}
                className={inputCls}
              />
            </div>
          )}

          <div className="grid grid-cols-[54px_1fr] items-center gap-2">
            <span className="text-[11px] text-zinc-500">To</span>
            <input
              type="text"
              aria-label="To"
              value={toVal}
              disabled={locked}
              placeholder="recipient@example.com"
              onChange={(e) => update(toField, "to", e.target.value)}
              className={inputCls}
            />
          </div>

          {(ccVal || !locked) && props.cc !== undefined && (
            <div className="grid grid-cols-[54px_1fr] items-center gap-2">
              <span className="text-[11px] text-zinc-500">Cc</span>
              <input
                type="text"
                aria-label="Cc"
                value={ccVal}
                disabled={locked}
                placeholder="cc@example.com"
                onChange={(e) => update(ccField, "cc", e.target.value)}
                className={inputCls}
              />
            </div>
          )}

          <div className="grid grid-cols-[54px_1fr] items-center gap-2">
            <span className="text-[11px] text-zinc-500">Subject</span>
            <input
              type="text"
              aria-label="Subject"
              value={subjectVal}
              disabled={locked}
              placeholder="Email subject"
              onChange={(e) => update(subjectField, "subject", e.target.value)}
              className={inputCls}
            />
          </div>

          <div>
            <textarea
              aria-label="Email body"
              rows={6}
              value={bodyVal}
              disabled={locked}
              onChange={(e) => update(bodyField, "body", e.target.value)}
              className={`${inputCls} resize-y font-sans leading-relaxed`}
            />
          </div>

          {resultNote && (
            <div className="rounded border border-white/10 bg-black/30 px-2.5 py-1.5 text-[11px] text-zinc-300">
              {resultNote}
            </div>
          )}

          <div className="flex flex-wrap items-center gap-2 border-t border-white/10 pt-2.5">
            <button
              type="button"
              disabled={locked || !toVal.trim() || !subjectVal.trim()}
              onClick={() => {
                setField(formName, "EmailDraft", "from", fromVal, false);
                setField(formName, "EmailDraft", "to", toVal, false);
                setField(formName, "EmailDraft", "cc", ccVal, false);
                setField(formName, "EmailDraft", "subject", subjectVal, false);
                setField(formName, "EmailDraft", "body", bodyVal, false);
                triggerAction(sendLabel, formName, {
                  steps: [
                    {
                      type: "custom_action",
                      name: "SubmitDraft",
                      params: {
                        actionName: "send_email",
                        summary: `Send email to ${toVal} (${subjectVal})`,
                      },
                    },
                  ],
                });
              }}
              className={`inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium ${buttonVariantCls.primary}`}
            >
              <Send size={12} /> {sendLabel}
            </button>
            <button
              type="button"
              disabled={locked}
              onClick={() =>
                triggerAction(rejectLabel, formName, {
                  steps: [
                    {
                      type: "custom_action",
                      name: "RejectDraft",
                      params: { reason: "Email draft discarded by user" },
                    },
                  ],
                })
              }
              className={`inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium ${buttonVariantCls.danger}`}
            >
              <X size={12} /> {rejectLabel}
            </button>
          </div>
        </div>
      </div>
    );
  },
});

export const ApprovalCard = defineComponent({
  name: "ApprovalCard",
  description:
    "Human-in-the-loop approval gate with Approve and Reject buttons plus optional reviewer note.",
  props: z.object({
    title: z.string(),
    summary: z.string(),
    actionName: z.string(),
    risk: z.enum(["low", "medium", "high"]).optional(),
    details: z.array(KeyValue.ref).optional(),
    approveLabel: z.string().optional(),
    rejectLabel: z.string().optional(),
    allowNote: z.boolean().optional(),
  }),
  component: ({ props, renderNode, bindSource }) => {
    const triggerAction = useTriggerAction();
    const getField = useGetFieldValue();
    const setField = useSetFieldValue();
    const { status, resultNote } = useUiBlockStatus();
    const locked =
      status === "submitting" || status === "submitted" || status === "rejected";
    const formName = `approval_${props.actionName}`;
    const note = String(getField(formName, "reviewerNote") ?? "");
    const approveLabel = props.approveLabel || "Approve";
    const rejectLabel = props.rejectLabel || "Reject";

    const riskCls =
      props.risk === "high"
        ? toneText.red
        : props.risk === "medium"
          ? toneText.amber
          : toneText.sky;

    return (
      <div
        {...bindSource?.()}
        className="space-y-3 rounded-lg border border-white/15 bg-[#151515] p-3.5 text-xs"
      >
        <div className="flex items-start gap-2">
          <ShieldAlert size={15} className="mt-0.5 shrink-0 text-amber-400" />
          <div className="min-w-0 flex-1">
            <div className="font-display text-[13px] font-semibold text-zinc-100">
              {props.title}
            </div>
            <div className="mt-0.5 leading-relaxed text-zinc-400">
              {props.summary}
            </div>
          </div>
          {props.risk && (
            <span
              className={`rounded border px-1.5 py-0.5 text-[10px] font-medium uppercase ${riskCls}`}
            >
              {props.risk} risk
            </span>
          )}
          <StatusPill status={status} />
        </div>

        {props.details && props.details.length > 0 && (
          <div className="rounded-md border border-white/10 bg-black/25 px-3 py-1.5">
            {props.details.map((d, i) => (
              <div key={i}>{renderNode(d)}</div>
            ))}
          </div>
        )}

        {props.allowNote && (
          <input
            type="text"
            aria-label="Reviewer note"
            value={note}
            disabled={locked}
            placeholder="Optional reviewer note…"
            onChange={(e) =>
              setField(formName, "ApprovalCard", "reviewerNote", e.target.value, true)
            }
            className={inputCls}
          />
        )}

        {resultNote && (
          <div className="rounded border border-white/10 bg-black/30 px-2.5 py-1.5 text-[11px] text-zinc-300">
            {resultNote}
          </div>
        )}

        <div className="flex flex-wrap gap-2 border-t border-white/10 pt-2.5">
          <button
            type="button"
            disabled={locked}
            onClick={() =>
              triggerAction(approveLabel, formName, {
                steps: [
                  {
                    type: "custom_action",
                    name: "SubmitDraft",
                    params: {
                      actionName: props.actionName,
                      summary: props.title,
                    },
                  },
                ],
              })
            }
            className={`inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium ${buttonVariantCls.primary}`}
          >
            <Check size={12} /> {approveLabel}
          </button>
          <button
            type="button"
            disabled={locked}
            onClick={() =>
              triggerAction(rejectLabel, formName, {
                steps: [
                  {
                    type: "custom_action",
                    name: "RejectDraft",
                    params: { reason: `${props.title} rejected by user` },
                  },
                ],
              })
            }
            className={`inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium ${buttonVariantCls.danger}`}
          >
            <X size={12} /> {rejectLabel}
          </button>
        </div>
      </div>
    );
  },
});

export const OptionPicker = defineComponent({
  name: "OptionPicker",
  description: "Clickable option cards that reply to the agent when clicked.",
  props: z.object({
    title: z.string(),
    options: z.array(
      z.object({
        id: z.string(),
        label: z.string(),
        description: z.string().optional(),
        badge: z.string().optional(),
      }),
    ),
    prompt: z.string().optional(),
  }),
  component: ({ props, bindSource }) => {
    const triggerAction = useTriggerAction();
    const { status } = useUiBlockStatus();
    const locked = status === "submitting" || status === "submitted" || status === "rejected";
    return (
      <div
        {...bindSource?.()}
        className="space-y-2 rounded-lg border border-white/10 bg-[#151515] p-3 text-xs"
      >
        <div className="font-display font-semibold text-zinc-100">
          {props.title}
        </div>
        <div className="space-y-1.5">
          {props.options.map((o) => (
            <button
              key={o.id}
              type="button"
              disabled={locked}
              onClick={() =>
                triggerAction(o.label, "option_picker", {
                  steps: [
                    {
                      type: "custom_action",
                      name: "SubmitDraft",
                      params: {
                        actionName: "pick_option",
                        summary: props.prompt
                          ? `${props.prompt}: ${o.label} (${o.id})`
                          : `Selected option: ${o.label} (${o.id})`,
                      },
                    },
                  ],
                })
              }
              className="flex w-full items-start justify-between gap-2 rounded-md border border-white/10 bg-white/[0.02] px-3 py-2 text-left hover:border-white/25 hover:bg-white/[0.06] disabled:opacity-40"
            >
              <div>
                <div className="font-medium text-zinc-100">{o.label}</div>
                {o.description && (
                  <div className="mt-0.5 text-[11px] text-zinc-400">
                    {o.description}
                  </div>
                )}
              </div>
              {o.badge && (
                <span className="rounded border border-white/10 bg-white/5 px-1.5 py-0.5 text-[10px] text-zinc-300">
                  {o.badge}
                </span>
              )}
            </button>
          ))}
        </div>
      </div>
    );
  },
});

const PlanClarifyQuestionSchema = z.object({
  id: z.string(),
  prompt: z.string(),
  context: z.string().nullable().optional(),
  options: z.array(
    z.object({
      id: z.string().optional(),
      label: z.string(),
      description: z.string().nullable().optional(),
      recommended: z.boolean().optional(),
    }),
  ),
  allowCustom: z.boolean().optional(),
});

export const PlanClarify = defineComponent({
  name: "PlanClarify",
  description:
    "Interactive plan clarification card with LLM context, 3 suggested options (one Recommended), 4th custom input, and Skip.",
  props: z.object({
    planId: z.string(),
    title: z.string().optional(),
    questions: z.array(PlanClarifyQuestionSchema),
  }),
  component: ({ props }) => {
    const triggerAction = useTriggerAction();
    const [picks, setPicks] = useState<
      Record<string, { mode: "opt" | "custom" | "skip"; val: string }>
    >({});
    const [sent, setSent] = useState(false);

    const resolvedCount = props.questions.filter((q) => {
      const p = picks[q.id];
      return (
        p &&
        (p.mode === "skip" || (p.mode === "opt" && p.val) || (p.mode === "custom" && p.val.trim()))
      );
    }).length;
    const allDone = resolvedCount === props.questions.length;

    return (
      <div className="rounded-xl border border-amber-500/30 bg-[#171510] p-3 text-xs">
        <div className="mb-2 flex items-center justify-between border-b border-white/10 pb-2">
          <span className="font-semibold text-amber-200">
            {props.title ?? "Clarify Plan Ambiguities"}
          </span>
          <span className="rounded bg-amber-500/20 px-1.5 py-0.5 font-mono text-[10px] text-amber-200">
            {resolvedCount}/{props.questions.length}
          </span>
        </div>
        <div className="space-y-2.5">
          {props.questions.map((q, qi) => {
            const p = picks[q.id];
            return (
              <div
                key={q.id}
                className="rounded-lg border border-white/10 bg-black/35 p-2.5"
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="font-medium text-zinc-100">
                    {qi + 1}. {q.prompt}
                  </div>
                  <button
                    type="button"
                    disabled={sent}
                    onClick={() =>
                      setPicks((prev) => ({
                        ...prev,
                        [q.id]: { mode: "skip", val: "__skipped__" },
                      }))
                    }
                    className={`rounded px-1.5 py-0.5 text-[10px] ${
                      p?.mode === "skip"
                        ? "bg-zinc-600/40 text-zinc-100"
                        : "text-zinc-500 hover:text-zinc-300"
                    }`}
                  >
                    Skip
                  </button>
                </div>
                {q.context && (
                  <div className="mt-1 text-[11px] text-zinc-400">
                    {q.context}
                  </div>
                )}
                <div className="mt-2 space-y-1">
                  {q.options.slice(0, 3).map((opt, oi) => {
                    const active = p?.mode === "opt" && p.val === opt.label;
                    return (
                      <button
                        key={opt.id ?? oi}
                        type="button"
                        disabled={sent}
                        onClick={() =>
                          setPicks((prev) => ({
                            ...prev,
                            [q.id]: { mode: "opt", val: opt.label },
                          }))
                        }
                        className={`block w-full rounded-md border px-2.5 py-1.5 text-left transition ${
                          active
                            ? "border-emerald-400/60 bg-emerald-500/15 text-white"
                            : "border-white/10 bg-black/25 text-zinc-200 hover:border-white/25"
                        }`}
                      >
                        <div className="flex items-center gap-1.5 font-medium">
                          <span>{opt.label}</span>
                          {opt.recommended && (
                            <span className="rounded bg-emerald-500/20 px-1.5 py-0.5 text-[9.5px] text-emerald-300">
                              Recommended
                            </span>
                          )}
                        </div>
                        {opt.description && (
                          <div className="mt-0.5 text-[10.5px] text-zinc-400">
                            {opt.description}
                          </div>
                        )}
                      </button>
                    );
                  })}
                  {q.allowCustom !== false && (
                    <input
                      disabled={sent}
                      value={p?.mode === "custom" ? p.val : ""}
                      onChange={(e) =>
                        setPicks((prev) => ({
                          ...prev,
                          [q.id]: { mode: "custom", val: e.target.value },
                        }))
                      }
                      placeholder="4. Custom answer…"
                      className="w-full select-text rounded-md border border-white/10 bg-black/30 px-2.5 py-1 text-[11px] text-zinc-100 outline-none placeholder:text-zinc-600 focus:border-sky-400/50"
                    />
                  )}
                </div>
              </div>
            );
          })}
        </div>
        <div className="mt-2.5 flex justify-end">
          <button
            type="button"
            disabled={sent || !allDone}
            onClick={() => {
              setSent(true);
              const formatted = props.questions
                .map((q) => {
                  const p = picks[q.id];
                  const val = p?.mode === "skip" ? "(skipped)" : p?.val ?? "";
                  return `- [${q.id}] ${q.prompt} => ${val}`;
                })
                .join("\n");
              triggerAction(
                `Finalize plan ${props.planId}`,
                "plan_clarify",
                {
                  steps: [
                    {
                      type: "custom_action",
                      name: "SubmitDraft",
                      params: {
                        actionName: "clarify_plan",
                        summary: `Resolved clarifications for plan ${props.planId}:\n${formatted}`,
                      },
                    },
                  ],
                },
              );
            }}
            className="rounded-md bg-emerald-500/90 px-3 py-1 text-[11px] font-medium text-black hover:bg-emerald-400 disabled:opacity-40"
          >
            {sent ? "Submitted" : "Submit & Finalize Plan"}
          </button>
        </div>
      </div>
    );
  },
});

// ── Recursive Containers (Tabs, Accordion, Card, Stack, Grid) ──

const leafNodeSchema: z.ZodType<unknown> = z.lazy(() =>
  z.union([
    TextContent.ref,
    BadgeTag.ref,
    Separator.ref,
    Callout.ref,
    KeyValueList.ref,
    KeyValue.ref,
    MetricGrid.ref,
    Metric.ref,
    Table.ref,
    BarChart.ref,
    LineChart.ref,
    CodeSnippet.ref,
    CardHeader.ref,
    Buttons.ref,
    Button.ref,
    Form.ref,
    EmailDraft.ref,
    ApprovalCard.ref,
    OptionPicker.ref,
    PlanClarify.ref,
    Card.ref,
    Stack.ref,
    Grid.ref,
    Tabs.ref,
    Accordion.ref,
  ]),
);

export const TabItem: DefinedComponent<any> = defineComponent({
  name: "TabItem",
  description: "Single tab inside Tabs.",
  props: z.object({
    value: z.string(),
    label: z.string(),
    children: z.array(leafNodeSchema),
  }),
  component: ({ props, renderNode }) => (
    <div className="space-y-2">
      {(props.children as unknown[]).map((c, i) => (
        <div key={i}>{renderNode(c)}</div>
      ))}
    </div>
  ),
}) as unknown as DefinedComponent<any>;

export const Tabs: DefinedComponent<any> = defineComponent({
  name: "Tabs",
  description: "Tabbed panel container.",
  props: z.object({
    items: z.array(TabItem.ref),
  }),
  component: ({ props, renderNode, bindSource }) => {
    const items = (props.items as { props?: { value?: string; label?: string } }[]).map(
      (it, idx) => ({
        raw: it,
        value: it?.props?.value ?? String(idx),
        label: it?.props?.label ?? `Tab ${idx + 1}`,
      }),
    );
    const [active, setActive] = useState(items[0]?.value ?? "0");
    const current = items.find((x) => x.value === active) ?? items[0];
    return (
      <div
        {...bindSource?.()}
        className="rounded-lg border border-white/10 bg-black/20 p-3"
      >
        <div className="mb-2.5 flex flex-wrap gap-1 border-b border-white/10 pb-2">
          {items.map((it) => (
            <button
              key={it.value}
              type="button"
              onClick={() => setActive(it.value)}
              className={`rounded px-2.5 py-1 text-xs ${
                (current?.value ?? "") === it.value
                  ? "bg-white/15 font-medium text-zinc-100"
                  : "text-zinc-500 hover:text-zinc-300"
              }`}
            >
              {it.label}
            </button>
          ))}
        </div>
        {current && <div>{renderNode(current.raw)}</div>}
      </div>
    );
  },
}) as unknown as DefinedComponent<any>;

export const AccordionItem: DefinedComponent<any> = defineComponent({
  name: "AccordionItem",
  description: "Collapsible section inside Accordion.",
  props: z.object({
    value: z.string(),
    trigger: z.string(),
    children: z.array(leafNodeSchema),
    defaultOpen: z.boolean().optional(),
  }),
  component: ({ props, renderNode, bindSource }) => {
    const [open, setOpen] = useState(Boolean(props.defaultOpen));
    return (
      <div
        {...bindSource?.()}
        className="border-b border-white/10 last:border-b-0"
      >
        <button
          type="button"
          onClick={() => setOpen((o) => !o)}
          className="flex w-full items-center gap-2 py-2 text-left text-xs font-medium text-zinc-200 hover:text-white"
        >
          {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          <span>{props.trigger}</span>
        </button>
        {open && (
          <div className="space-y-2 pb-2.5 pl-5">
            {(props.children as unknown[]).map((c, i) => (
              <div key={i}>{renderNode(c)}</div>
            ))}
          </div>
        )}
      </div>
    );
  },
}) as unknown as DefinedComponent<any>;

export const Accordion: DefinedComponent<any> = defineComponent({
  name: "Accordion",
  description: "List of collapsible AccordionItem sections.",
  props: z.object({
    items: z.array(AccordionItem.ref),
  }),
  component: ({ props, renderNode, bindSource }) => (
    <div
      {...bindSource?.()}
      className="rounded-lg border border-white/10 bg-black/20 px-3"
    >
      {(props.items as unknown[]).map((it, i) => (
        <div key={i}>{renderNode(it)}</div>
      ))}
    </div>
  ),
}) as unknown as DefinedComponent<any>;

export const Card: DefinedComponent<any> = defineComponent({
  name: "Card",
  description: "Bordered dark surface container.",
  props: z.object({
    children: z.array(leafNodeSchema),
    title: z.string().optional(),
    subtitle: z.string().optional(),
    variant: z.enum(["default", "subtle", "accent"]).optional(),
  }),
  component: ({ props, renderNode, bindSource }) => {
    const bg =
      props.variant === "accent"
        ? "border-sky-500/25 bg-sky-500/[0.04]"
        : props.variant === "subtle"
          ? "border-white/10 bg-white/[0.02]"
          : "border-white/15 bg-[#151515]";
    return (
      <div {...bindSource?.()} className={`space-y-2.5 rounded-lg border p-3.5 ${bg}`}>
        {(props.title || props.subtitle) && (
          <div>
            {props.title && (
              <div className="font-display text-sm font-semibold text-zinc-100">
                {props.title}
              </div>
            )}
            {props.subtitle && (
              <div className="text-[11.5px] text-zinc-400">
                {props.subtitle}
              </div>
            )}
          </div>
        )}
        {(props.children as unknown[]).map((c, i) => (
          <div key={i}>{renderNode(c)}</div>
        ))}
      </div>
    );
  },
}) as unknown as DefinedComponent<any>;

export const Stack: DefinedComponent<any> = defineComponent({
  name: "Stack",
  description: "Vertical or horizontal flex layout.",
  props: z.object({
    children: z.array(leafNodeSchema),
    direction: z.enum(["vertical", "horizontal"]).optional(),
    gap: z.enum(["sm", "md", "lg"]).optional(),
    align: z.enum(["start", "center", "end", "stretch"]).optional(),
    justify: z.enum(["start", "center", "end", "between"]).optional(),
    wrap: z.boolean().optional(),
  }),
  component: ({ props, renderNode, bindSource }) => {
    const gapCls =
      props.gap === "lg" ? "gap-4" : props.gap === "sm" ? "gap-1.5" : "gap-2.5";
    const dirCls = props.direction === "horizontal" ? "flex-row" : "flex-col";
    const wrapCls = props.wrap ? "flex-wrap" : "";
    return (
      <div {...bindSource?.()} className={`flex ${dirCls} ${gapCls} ${wrapCls}`}>
        {(props.children as unknown[]).map((c, i) => (
          <div key={i} className="min-w-0">
            {renderNode(c)}
          </div>
        ))}
      </div>
    );
  },
}) as unknown as DefinedComponent<any>;

export const Grid: DefinedComponent<any> = defineComponent({
  name: "Grid",
  description: "Responsive multi-column grid.",
  props: z.object({
    children: z.array(leafNodeSchema),
    columns: z.number().min(1).max(4).optional(),
    gap: z.enum(["sm", "md", "lg"]).optional(),
  }),
  component: ({ props, renderNode, bindSource }) => {
    const cols = props.columns ?? 2;
    const gridCls =
      cols === 1
        ? "grid-cols-1"
        : cols === 3
          ? "grid-cols-1 sm:grid-cols-3"
          : cols === 4
            ? "grid-cols-2 sm:grid-cols-4"
            : "grid-cols-1 sm:grid-cols-2";
    const gapCls =
      props.gap === "lg" ? "gap-4" : props.gap === "sm" ? "gap-1.5" : "gap-2.5";
    return (
      <div {...bindSource?.()} className={`grid ${gridCls} ${gapCls}`}>
        {(props.children as unknown[]).map((c, i) => (
          <div key={i} className="min-w-0">
            {renderNode(c)}
          </div>
        ))}
      </div>
    );
  },
}) as unknown as DefinedComponent<any>;

export const agentmuxOpenUILibrary = createLibrary({
  root: "Stack",
  components: [
    Stack,
    Grid,
    Card,
    CardHeader,
    Tabs,
    TabItem,
    Accordion,
    AccordionItem,
    TextContent,
    Callout,
    BadgeTag,
    KeyValueList,
    KeyValue,
    MetricGrid,
    Metric,
    Table,
    Col,
    BarChart,
    LineChart,
    CodeSnippet,
    Separator,
    Form,
    FormControl,
    Input,
    Textarea,
    Select,
    SelectItem,
    Checkbox,
    Switch,
    Buttons,
    Button,
    EmailDraft,
    ApprovalCard,
    OptionPicker,
    PlanClarify,
  ],
  actions: [submitDraftAction, rejectDraftAction, copyTextAction],
});

export type AgentMuxOpenUILibrary = typeof agentmuxOpenUILibrary;
export type { ReactNode };
