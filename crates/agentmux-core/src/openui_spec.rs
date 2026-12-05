//! Concise OpenUI Lang specification returned on demand by `mux_ui_guide`.
//!
//! Kept in sync with `src/lib/openui/library.tsx` so any connected agent (`@grok`, `@cursor`,
//! `@chatgpt`, `@gemini`, `@claude`) can emit valid, Zod-checked interactive UI blocks inline
//! inside AgentMux threads.

use serde_json::{json, Value};

pub fn guide(example: Option<&str>) -> Value {
    let syntax_rules = r#"# AgentMux Generative UI (OpenUI Lang)

Emit interactive UI inside any AgentMux message using a fenced code block:
```openui-lang
root = ...
```
Or pass the raw OpenUI Lang program in the `ui` field of `mux_reply` / `mux_post`.

## Core Syntax Rules
- Every statement is `identifier = Expression` (one per line, `root = ...` is the entry).
- Positional arguments follow the exact parameter order shown below; trailing optional args may be omitted or passed as `null`.
- Reactive state variables start with `$`: `$to = "rahim@example.com"`. Pass `$var` into inputs to bind two-way editable state that persists across reloads.
- Actions run on button click:
  - `@SubmitDraft("send_email", "Send email")` — locks the card, persists user-edited `$variables` (`formState`), and wakes the sender agent in this thread with the edited values to execute.
  - `@RejectDraft("Discarded by user")` — marks the card Discarded locally without waking the agent.
  - `@ToAssistant("message", {key: value})` — sends a follow-up turn to the agent with current `formState`.
  - `@Set($var, value)` / `@Reset($a, $b)` — updates or resets local `$variables`.
  - `@CopyText("text")` — copies text to the clipboard.
  - `@OpenUrl("https://...")` — opens/copies an https URL.
  - `@Run(mutationOrQueryRef)` — runs a whitelisted local `Query(...)` or `Mutation(...)`.
  - Multiple steps run in order: `Action([@Set($busy, true), @SubmitDraft("send_email")])`.
"#;

    let components = vec![
        json!({"name": "EmailDraft", "sig": "EmailDraft(to, subject, body, from?, cc?, bcc?, providerLabel?, sendLabel?, rejectLabel?)", "desc": "Gmail-style editable email draft card with Send & Discard buttons. Automatically binds editable $to, $cc, $subject, $body state unless you bind custom $vars."}),
        json!({"name": "ApprovalCard", "sig": "ApprovalCard(title, summary, actionName, risk?, details?, approveLabel?, rejectLabel?, allowNote?)", "desc": "Human-in-the-loop approval gate (risk: 'low'|'medium'|'high') with Approve & Reject buttons and optional reviewer note."}),
        json!({"name": "OptionPicker", "sig": "OptionPicker(title, options, prompt?)", "desc": "Clickable option cards (options: [{id, label, description?, badge?}]) that dispatch @ToAssistant when picked."}),
        json!({"name": "PlanClarify", "sig": "PlanClarify(planId, title, questions)", "desc": "Interactive plan ambiguity card rendered inline in chat with LLM context, 3 suggested options (first marked Recommended), 4th custom free-text input, Skip, and Submit & Finalize Plan."}),
        json!({"name": "Stack", "sig": "Stack(children, direction?, gap?, align?, justify?, wrap?)", "desc": "Flex layout ('vertical'|'horizontal', gap: 'sm'|'md'|'lg')."}),
        json!({"name": "Grid", "sig": "Grid(children, columns?, gap?)", "desc": "Responsive grid (columns: 1..4)."}),
        json!({"name": "Card", "sig": "Card(children, title?, subtitle?, variant?)", "desc": "Bordered dark surface container (variant: 'default'|'subtle'|'accent')."}),
        json!({"name": "CardHeader", "sig": "CardHeader(title, subtitle?, badge?)", "desc": "Header row inside a Card."}),
        json!({"name": "Tabs", "sig": "Tabs(items)", "desc": "Tabbed container taking TabItem[] children."}),
        json!({"name": "TabItem", "sig": "TabItem(value, label, children)", "desc": "Single tab panel inside Tabs."}),
        json!({"name": "Accordion", "sig": "Accordion(items)", "desc": "Collapsible sections taking AccordionItem[] children."}),
        json!({"name": "AccordionItem", "sig": "AccordionItem(value, trigger, children, defaultOpen?)", "desc": "Single collapsible section."}),
        json!({"name": "TextContent", "sig": "TextContent(text, size?)", "desc": "Text block (size: 'sm'|'md'|'lg')."}),
        json!({"name": "Callout", "sig": "Callout(variant, title, description?)", "desc": "Status banner (variant: 'info'|'success'|'warning'|'error')."}),
        json!({"name": "BadgeTag", "sig": "BadgeTag(text, tone?)", "desc": "Compact pill (tone: 'zinc'|'green'|'amber'|'red'|'sky')."}),
        json!({"name": "KeyValueList", "sig": "KeyValueList(items)", "desc": "List of KeyValue rows."}),
        json!({"name": "KeyValue", "sig": "KeyValue(label, value)", "desc": "Single label/value row."}),
        json!({"name": "MetricGrid", "sig": "MetricGrid(items, columns?)", "desc": "Grid of Metric KPI cards."}),
        json!({"name": "Metric", "sig": "Metric(label, value, delta?, tone?)", "desc": "Single KPI card."}),
        json!({"name": "Table", "sig": "Table(columns)", "desc": "Data table taking Col(header, values) columns."}),
        json!({"name": "Col", "sig": "Col(header, values)", "desc": "Table column with header string and array of cell values/nodes."}),
        json!({"name": "BarChart", "sig": "BarChart(labels, series, title?)", "desc": "Inline SVG bar chart (series: [{name, data: number[]}])."}),
        json!({"name": "LineChart", "sig": "LineChart(labels, series, title?)", "desc": "Inline SVG line chart (series: [{name, data: number[]}])."}),
        json!({"name": "CodeSnippet", "sig": "CodeSnippet(code, language?)", "desc": "Monospace code preview with Copy button."}),
        json!({"name": "Separator", "sig": "Separator()", "desc": "Horizontal divider."}),
        json!({"name": "Form", "sig": "Form(name, buttons, fields?)", "desc": "Form wrapper with action buttons and FormControl fields."}),
        json!({"name": "FormControl", "sig": "FormControl(label, input, hint?)", "desc": "Labeled field wrapper."}),
        json!({"name": "Input", "sig": "Input(name, placeholder?, type?, rules?, value?)", "desc": "Single-line text/email/number input bound to $var."}),
        json!({"name": "Textarea", "sig": "Textarea(name, placeholder?, rows?, value?)", "desc": "Multi-line text input bound to $var."}),
        json!({"name": "Select", "sig": "Select(name, items, placeholder?, rules?, value?)", "desc": "Dropdown selector taking SelectItem(value, label) items."}),
        json!({"name": "SelectItem", "sig": "SelectItem(value, label)", "desc": "Option inside Select."}),
        json!({"name": "Checkbox", "sig": "Checkbox(name, label, value?)", "desc": "Boolean checkbox bound to $var."}),
        json!({"name": "Switch", "sig": "Switch(name, label, value?)", "desc": "Boolean toggle switch bound to $var."}),
        json!({"name": "Buttons", "sig": "Buttons(items)", "desc": "Horizontal row of Button components."}),
        json!({"name": "Button", "sig": "Button(label, action?, variant?)", "desc": "Clickable button (variant: 'primary'|'secondary'|'danger'|'ghost')."}),
    ];

    let local_tools = json!({
        "queries": [
            {"name": "mux_usage", "args": {"agent": "optional string", "refresh": "boolean"}},
            {"name": "mux_ping", "args": {"agent": "optional string", "refresh": "boolean"}},
            {"name": "mux_system_status", "args": {}},
            {"name": "mux_thread_diff", "args": {}}
        ],
        "mutations": [
            {"name": "mux_approve_thread", "args": {"action": "approve|revise|reject", "instruction": "optional string", "useWorktree": "boolean"}},
            {"name": "mux_review_file", "args": {"repo": "string", "path": "string", "action": "accept|reject"}}
        ]
    });

    let examples = json!({
        "email_draft": r#"```openui-lang
root = EmailDraft("rahim@example.com", "Friday Production Deploy", "Hi Rahim,\n\nWe are ready to deploy v2.7.4 at 18:00 UTC.\n\nBest,\nFahim", "fahim@apito.io", null, null, "Gmail via Grok", "Send Email", "Discard")
```"#,
        "approval_card": r#"```openui-lang
root = ApprovalCard("Deploy v2.7.4 to Production", "Runs rolling restart on apito-v5 and sqlite-builder with online SQLite backup first.", "deploy_production", "high", [KeyValue("Target", "apito-v5, sqlite-builder"), KeyValue("Backup", "Pre-deploy SQLite backup enabled")], "Approve & Deploy", "Reject", true)
```"#,
        "dashboard": r#"```openui-lang
root = Stack([hdr, kpis, chart], "vertical", "md")
hdr = CardHeader("Weekly Throughput", "Completed tickets across providers", "live")
kpis = MetricGrid([Metric("Answered", "42", "+18%", "green"), Metric("Cache Hit", "74%", "+6%", "sky"), Metric("Avg Latency", "1.8s", "-0.3s", "green")], 3)
chart = BarChart(["Mon", "Tue", "Wed", "Thu", "Fri"], [{name: "Tasks", data: [6, 9, 8, 12, 7]}], "Tasks by Day")
```"#,
        "custom_form": r#"```openui-lang
$env = "staging"
$notes = ""
root = Form("release", Buttons([Button("Trigger Release", @SubmitDraft("trigger_release", "Release approved")), Button("Cancel", @RejectDraft("Cancelled"))]), [FormControl("Environment", Select("env", [SelectItem("staging", "Staging"), SelectItem("prod", "Production")], null, null, $env)), FormControl("Release Notes", Textarea("notes", "Optional notes...", 3, $notes))])
```"#,
    });

    let selected_example = example.and_then(|k| examples.get(k).cloned());

    json!({
        "format": "openui-lang",
        "fence": "```openui-lang ... ```",
        "syntax": syntax_rules,
        "components": components,
        "localTools": local_tools,
        "examples": if let Some(ex) = selected_example { json!({ example.unwrap_or("selected"): ex }) } else { examples },
    })
}
