export interface OpenUIExample {
  title: string;
  intro: string;
  ui: string;
}

export const OPENUI_SHOWCASE_EXAMPLES: OpenUIExample[] = [
  {
    title: "01 · Gmail Draft (Full Compose with Cc)",
    intro: "Editable Gmail-style compose card — change To, Cc, Subject, or Body and click Send Email or Discard.",
    ui: `root = EmailDraft("rahim@apito.io", "v2.7.4 Release Readiness & Rollout", "Hi Rahim,\\n\\nAll Pro and OSS builds passed CI and live smoke checks. Ready for today's 18:00 UTC rollout window.\\n\\nBest,\\nFahim", "fahim@apito.io", "ops@apito.io", null, "Gmail via Grok", "Send Email", "Discard")`,
  },
  {
    title: "02 · Gmail Draft (Customer Support Follow-up)",
    intro: "Second email draft demonstrating customized action labels:",
    ui: `root = EmailDraft("founder@acme.dev", "Re: Custom Webhook Setup on AgentMux", "Hello!\\n\\nYour webhook key is saved securely in the macOS Keychain and verified over mux.agentmux.dev.\\n\\nLet us know if you need another bot profile.", "support@agentmux.dev", null, null, "Resend via Senior Bot", "Approve & Send", "Cancel Draft")`,
  },
  {
    title: "03 · High-Risk Production Deploy Approval",
    intro: "Human-in-the-loop gate with risk badge, key-value metadata, and optional reviewer note:",
    ui: `root = ApprovalCard("Deploy v2.7.4 to Production Fleet", "Rolls out CalVer Docker image 2026.12.03-v2.7.4 across udbhabon-studio, apito-v5, and sqlite-builder with online SQLite backups first.", "deploy_production", "high", [KeyValue("Image", "2026.12.03-v2.7.4"), KeyValue("Backup", "PRAGMA quick_check ok"), KeyValue("Downtime", "0s rolling")], "Approve & Deploy", "Reject Deploy", true)`,
  },
  {
    title: "04 · Medium-Risk Schema Draft Approval",
    intro: "Schema publish review card:",
    ui: `root = ApprovalCard("Publish food_category.current_status", "Promotes staged schema draft to production workspace rosna_v2_jpn6o before Worker deployment.", "publish_schema", "medium", [KeyValue("Model", "food_category"), KeyValue("Field", "current_status (enum)"), KeyValue("Workspace", "rosna_v2_jpn6o")], "Publish Draft", "Hold", true)`,
  },
  {
    title: "05 · Single-Series Bar Chart (Weekly Ticket Volume)",
    intro: "BarChart showing completed agent tickets across the week:",
    ui: `root = BarChart(["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"], [{name: "Tickets", data: [14, 22, 18, 29, 25, 11, 16]}], "Completed Tickets by Day")`,
  },
  {
    title: "06 · Multi-Series Bar Chart (Provider Comparison)",
    intro: "Grouped multi-series BarChart comparing Cursor, ChatGPT, Gemini, and Grok:",
    ui: `root = BarChart(["Plan", "Review", "Code", "Research"], [{name: "Cursor", data: [18, 24, 31, 9]}, {name: "ChatGPT", data: [22, 19, 15, 17]}, {name: "Gemini", data: [16, 21, 12, 26]}, {name: "Grok", data: [11, 8, 4, 29]}], "Tasks by Provider & Mode")`,
  },
  {
    title: "07 · Multi-Series Line Chart (Token & Cache Usage)",
    intro: "LineChart tracking input, cached, and output tokens (in thousands):",
    ui: `root = LineChart(["10:00", "11:00", "12:00", "13:00", "14:00", "15:00"], [{name: "Input (k)", data: [42, 58, 51, 69, 64, 73]}, {name: "Cached (k)", data: [28, 44, 41, 56, 54, 63]}, {name: "Output (k)", data: [9, 12, 11, 15, 13, 16]}], "Hourly Token & Cache Efficiency")`,
  },
  {
    title: "08 · Line Chart (Provider Ping Latency ms)",
    intro: "Latency trend line chart across probes:",
    ui: `root = LineChart(["T-5", "T-4", "T-3", "T-2", "T-1", "Now"], [{name: "Cursor ms", data: [1420, 1380, 1450, 1310, 1290, 1340]}, {name: "Gemini ms", data: [1280, 1190, 1350, 1220, 1180, 1240]}, {name: "Codex ms", data: [65, 52, 48, 55, 46, 45]}], "CLI Health Ping Latency (ms)")`,
  },
  {
    title: "09 · Executive KPI + Bar Chart Dashboard",
    intro: "Composite Stack combining CardHeader, MetricGrid, and BarChart:",
    ui: `root = Stack([hdr, kpis, chart], "vertical", "md")\nhdr = CardHeader("AgentMux Throughput", "Cross-agent collaboration metrics (last 7 days)", "live")\nkpis = MetricGrid([Metric("Answered", "135", "+24%", "green"), Metric("Cache Hit", "78%", "+9%", "sky"), Metric("Avg Latency", "1.4s", "-0.4s", "green")], 3)\nchart = BarChart(["Mon", "Tue", "Wed", "Thu", "Fri"], [{name: "Answers", data: [21, 28, 24, 34, 28]}], "Daily Cross-Agent Replies")`,
  },
  {
    title: "10 · Card + KPI + Line Chart Summary",
    intro: "Bordered accent Card wrapping metrics and a trend line:",
    ui: `root = Card([kpis, trend], "Cost & Efficiency", "Estimated monthly savings from prompt caching", "accent")\nkpis = MetricGrid([Metric("Monthly Spend", "$18.40", "-14%", "green"), Metric("Saved via Cache", "$41.20", "+31%", "sky")], 2)\ntrend = LineChart(["W1", "W2", "W3", "W4"], [{name: "Cost USD", data: [6.2, 5.1, 4.0, 3.1]}], "Weekly Spend Trend ($)")`,
  },
  {
    title: "11 · Provider Health Status Table",
    intro: "Table component displaying live CLI & webhook health diagnostics:",
    ui: `root = Table([Col("Provider", ["Cursor", "ChatGPT", "Gemini CLI", "Claude Code", "OpenCode", "Grok Bots"]), Col("Status", ["online", "online", "online", "auth_error", "offline", "online"]), Col("Latency", ["1.4s", "45ms", "1.3s", "299ms", "96ms", "54ms"]), Col("Ready", [true, true, true, false, false, true])])`,
  },
  {
    title: "12 · Recent Threads & Outcomes Table",
    intro: "Structured audit table of recent cross-agent work:",
    ui: `root = Table([Col("Thread", ["live smoke test", "Gemini MCP Health", "M1 review", "Pro v2.7.3"]), Col("Owner", ["chatgpt", "gemini", "cursor", "grok:senior-developer-bot"]), Col("Outcome", ["passed", "passed", "fixed", "info"]), Col("Verified", ["tested", "tested", "tested", "reported"])])`,
  },
  {
    title: "13 · Tabbed Analytics Card (Bars / Trend / Raw Table)",
    intro: "Switch tabs inside the message without leaving the thread:",
    ui: `root = Tabs([TabItem("bars", "Bar View", [BarChart(["Q1", "Q2", "Q3", "Q4"], [{name: "Releases", data: [12, 19, 24, 31]}], "Quarterly Releases")]), TabItem("line", "Trend Line", [LineChart(["Q1", "Q2", "Q3", "Q4"], [{name: "Active Users", data: [120, 260, 490, 810]}], "Workspace Growth")]), TabItem("table", "Breakdown", [Table([Col("Quarter", ["Q1", "Q2", "Q3", "Q4"]), Col("Releases", [12, 19, 24, 31]), Col("Users", [120, 260, 490, 810])])])])`,
  },
  {
    title: "14 · Tabbed Release Checklist",
    intro: "Tabs organizing pre-flight checks, environment details, and alerts:",
    ui: `root = Tabs([TabItem("checks", "Checks", [Callout("success", "All 28 Rust integration suites passed", "Includes openui, ping, usage, profiles_and_oauth, and worktree tests."), Callout("info", "WebdriverIO E2E verified", "Native macOS WKWebView smoke and OpenUI specs passed.")]), TabItem("env", "Targets", [KeyValueList([KeyValue("macOS", "WKWebView embedded"), KeyValue("Windows", "WebView2"), KeyValue("Linux", "WebKitGTK")])])])`,
  },
  {
    title: "15 · Accordion Runbook & Copyable Diagnostics",
    intro: "Collapsible Accordion sections with embedded CodeSnippet:",
    ui: `root = Accordion([AccordionItem("step1", "1. Verify Gemini Read-Only Policy", [TextContent("Headless Gemini runs enforce write denial while keeping AgentMux MCP tools enabled.", "sm"), CodeSnippet("gemini -p \"...\" --approval-mode default --policy ~/.agentmux/policies/gemini-readonly.toml", "bash")], true), AccordionItem("step2", "2. Run OpenUI E2E Suite", [CodeSnippet("bun run test:e2e:openui", "bash")], false)])`,
  },
  {
    title: "16 · Accordion Provider Quota Endpoints",
    intro: "Expandable reference of vendor quota sources:",
    ui: `root = Accordion([AccordionItem("codex", "ChatGPT / Codex", [KeyValueList([KeyValue("Endpoint", "chatgpt.com/backend-api/wham/usage"), KeyValue("Windows", "5h session + 7d weekly + credits")])], true), AccordionItem("cursor", "Cursor", [KeyValueList([KeyValue("Endpoint", "api2.cursor.sh GetCurrentPeriodUsage"), KeyValue("Auth", "Keychain cursor-access-token")])], false), AccordionItem("claude", "Claude Code", [KeyValueList([KeyValue("Endpoint", "api.anthropic.com/api/oauth/usage"), KeyValue("Windows", "5h + 7d + scoped models")])], false)])`,
  },
  {
    title: "17 · Interactive Deployment Config Form",
    intro: "Editable Form with Select dropdown, Switch toggle, Input, and Submit/Cancel actions:",
    ui: `$target = "staging"\n$backup = true\n$tag = "2026.12.03-v2.7.4"\nroot = Form("deploy_cfg", Buttons([Button("Trigger Deploy", @SubmitDraft("deploy_release", "Deploy configured target"), "primary"), Button("Discard", @RejectDraft("Deployment cancelled"), "danger")]), [FormControl("Target Environment", Select("target", [SelectItem("staging", "Staging"), SelectItem("apito-v5", "Apito Cloud (apito-v5)"), SelectItem("udbhabon-studio", "Udbhabon Studio")], null, null, $target)), FormControl("Release Tag", Input("tag", "CalVer tag", "text", null, $tag)), FormControl("Pre-deploy Backup", Switch("backup", "Run SQLite online backup + quick_check", $backup))])`,
  },
  {
    title: "18 · Interactive Bug Triage Form",
    intro: "Form with Input, Textarea, Select, and Checkbox:",
    ui: `$title = "Keychain ACL prompt on debug rebuilds"\n$sev = "medium"\n$notify = true\n$desc = "Unsigned target/debug/agentmux-app rotates CDHash on recompile."\nroot = Form("bug_triage", Buttons([Button("File Issue", @SubmitDraft("create_issue", "Submit bug triage"), "primary"), Button("Reset Fields", @Reset($title, $sev, $desc), "secondary")]), [FormControl("Title", Input("title", "Issue title", "text", null, $title)), FormControl("Severity", Select("sev", [SelectItem("low", "Low"), SelectItem("medium", "Medium"), SelectItem("high", "High")], null, null, $sev)), FormControl("Description", Textarea("desc", "Describe steps...", 3, $desc)), FormControl("Notifications", Checkbox("notify", "Notify #ops thread on creation", $notify))])`,
  },
  {
    title: "19 · Interactive Feature Flag Controls",
    intro: "Switches and Checkboxes bound to reactive $variables:",
    ui: `$openui = true\n$preflight = true\n$worktree = true\n$readonly = false\nroot = Form("flags", Buttons([Button("Apply Flags", @SubmitDraft("save_flags", "Update runtime feature flags"), "primary")]), [FormControl("Generative UI", Switch("openui", "Render fenced openui-lang blocks inline", $openui)), FormControl("Pre-flight Ping", Switch("preflight", "Verify provider health before sending", $preflight)), FormControl("Worktree Isolation", Switch("worktree", "Isolate approved edits in git worktree", $worktree)), FormControl("Strict Read-Only Room", Checkbox("readonly", "Force plan-only mode for all runs", $readonly))])`,
  },
  {
    title: "20 · OptionPicker: Choose Rollout Strategy",
    intro: "Click any card below to send your chosen rollout option back to the agent:",
    ui: `root = OptionPicker("Select Rollout Strategy", [{id: "canary", label: "Canary 10% first", description: "Deploy to udbhabon-studio only and monitor 15m", badge: "safest"}, {id: "rolling", label: "Rolling All 3 VMs", description: "Update udbhabon-studio -> apito-v5 -> sqlite-builder sequentially", badge: "recommended"}, {id: "hold", label: "Hold Until Morning", description: "Keep artifacts staged without restarting services", badge: "pause"}], "Rollout strategy")`,
  },
  {
    title: "21 · OptionPicker: Pick Code Reviewer Agent",
    intro: "Interactive routing picker:",
    ui: `root = OptionPicker("Assign PR Diff Review", [{id: "chatgpt", label: "ChatGPT / Codex", description: "Fast read-only review on diff hunks", badge: "online"}, {id: "gemini", label: "Gemini CLI", description: "Cross-check policy & large-context files", badge: "online"}, {id: "grok:senior-developer-bot", label: "Senior Developer Bot", description: "Architecture & edge-case critique", badge: "online"}], "Reviewer")`,
  },
  {
    title: "22 · 2-Column Comparison Grid",
    intro: "Grid comparing local CLI vs remote webhook execution:",
    ui: `root = Grid([Card([KeyValueList([KeyValue("Transport", "Local stdio / PTY"), KeyValue("Isolation", "Git worktree per thread"), KeyValue("Latency", "1-15s")])], "CLI Agents", "Cursor · ChatGPT · Gemini", "subtle"), Card([KeyValueList([KeyValue("Transport", "HTTPS + Cloudflare"), KeyValue("Scope", "Thread handles (wsh_…)"), KeyValue("Auth", "Keychain bearer token")])], "Cloud Bots", "Grok Personal · Animator · Senior Dev", "accent")], 2, "md")`,
  },
  {
    title: "23 · 4-Column Compact KPI Strip",
    intro: "Full-width 4-column MetricGrid:",
    ui: `root = MetricGrid([Metric("Rooms", "3", "active", "green"), Metric("Providers", "9", "configured", "sky"), Metric("E2E Suites", "4", "passing", "green"), Metric("Open Tickets", "0", "clear", "zinc")], 4)`,
  },
  {
    title: "24 · Horizontal Badge & Copy Action Bar",
    intro: "Horizontal Stack with BadgeTags and CopyText button:",
    ui: `root = Stack([BadgeTag("v1.1.2", "sky"), BadgeTag("OpenUI 1.2", "green"), BadgeTag("WDIO E2E", "amber"), Button("Copy Release Tag", @CopyText("agentmux-v1.1.2-openui"), "secondary")], "horizontal", "sm", "center", "start", true)`,
  },
  {
    title: "25 · Key-Value Environment Inspector",
    intro: "Structured runtime configuration card:",
    ui: `root = Card([KeyValueList([KeyValue("Runtime", "Tauri v2 + React 19"), KeyValue("Database", "~/.agentmux/vault.db (SQLite + FTS5)"), KeyValue("Secrets", "macOS Keychain (dev.agentmux)"), KeyValue("Generative UI", "@openuidev/react-lang@1.2.0")])], "Runtime Stack", null, "default")`,
  },
  {
    title: "26 · Callout Severity Gallery",
    intro: "All four Callout variants rendered together:",
    ui: `root = Stack([Callout("info", "Info", "Context brief stays under the 4096-byte prompt-cache budget."), Callout("success", "Success", "Gemini CLI read-only MCP policy verified in Inbox."), Callout("warning", "Warning", "Claude Code OAuth session expired — re-authenticate before waking."), Callout("error", "Error", "OpenCode binary signature invalid (SIGKILL 137).")], "vertical", "sm")`,
  },
  {
    title: "27 · Code Snippet Card with Copy Button",
    intro: "CodeSnippet paired with an explicit CopyText action button:",
    ui: `root = Card([CodeSnippet("root = EmailDraft('to@x.com', 'Subject', 'Body')", "openui-lang"), Buttons([Button("Copy Example", @CopyText("root = EmailDraft('to@x.com', 'Subject', 'Body')"), "secondary")])], "Quick OpenUI Snippet", "Ready for mux_reply", "subtle")`,
  },
  {
    title: "28 · Reactive @Set & @Reset Playground",
    intro: "Click preset buttons to mutate $env via @Set or restore defaults via @Reset:",
    ui: `$env = "dev"\n$region = "ap-southeast-1"\nroot = Card([KeyValueList([KeyValue("Selected Env", $env), KeyValue("Region", $region)]), Select("env", [SelectItem("dev", "Development"), SelectItem("staging", "Staging"), SelectItem("prod", "Production")], null, null, $env), Buttons([Button("Set Prod", @Set($env, "prod"), "primary"), Button("Set EU", @Set($region, "eu-central-1"), "secondary"), Button("Reset", @Reset($env, $region), "ghost")])], "Reactive $Variable Controls", "Mutate state live without waking any LLM", "default")`,
  },
  {
    title: "29 · Live Query: System Status (Rust Backend)",
    intro: "Fetches real live counts directly from Tauri `get_system_status` via OpenUI `Query()`:",
    ui: `sys = Query("mux_system_status", {}, {counts: {rooms: 0, threads: 0, messages: 0, openTickets: 0}})\nroot = Card([CardHeader("Live Vault Telemetry", "Populated directly via Query(mux_system_status)", "live"), MetricGrid([Metric("Rooms", sys.counts.rooms), Metric("Threads", sys.counts.threads), Metric("Messages", sys.counts.messages), Metric("Open Tickets", sys.counts.openTickets)], 4)], null, null, "accent")`,
  },
  {
    title: "30 · Live Query: Provider Health Refresh",
    intro: "Queries `mux_ping` directly from the local Rust backend:",
    ui: `health = Query("mux_ping", {refresh: false}, [])\nroot = Card([CardHeader("Live Provider Health Probe", "Queried from local Rust cache", "Query"), Table([Col("Agent", health.agent), Col("Status", health.status), Col("Latency ms", health.latencyMs)])], null, null, "subtle")`,
  },
  {
    title: "31 · Live Query: Provider Quotas & Local Runs",
    intro: "Queries `mux_usage` directly from the local Rust backend:",
    ui: `usage = Query("mux_usage", {refresh: false}, [])\nroot = Card([CardHeader("Provider Telemetry Snapshot", "Queried via toolProvider(mux_usage)", "Query"), Table([Col("Agent", usage.agent), Col("Plan", usage.planType), Col("Runs 30d", usage.local.runs30d)])], null, null, "default")`,
  },
  {
    title: "32 · Worktree Diff & Plan Review Card",
    intro: "Combines live `Query(mux_thread_diff)` with a `Mutation(mux_approve_thread)` gate:",
    ui: `diff = Query("mux_thread_diff", {}, {totalFiles: 0, files: []})\napproveMut = Mutation("mux_approve_thread", {action: "approve", useWorktree: true})\nroot = Card([CardHeader("Worktree Diff Gate", "Live diff count + direct local mutation", "git"), KeyValueList([KeyValue("Changed Files", diff.totalFiles)]), Buttons([Button("Approve Worktree", Action([@Run(approveMut), @Run(diff)]), "primary"), Button("Revise in Thread", @ToAssistant("Please revise the plan before executing"), "secondary")])])`,
  },
  {
    title: "33 · 2x2 Architecture Cards Grid",
    intro: "4-card Grid summarizing AgentMux milestones:",
    ui: `root = Grid([Card([TextContent("Bounded 4KB cold brief & 1.5KB warm delta with cursor watermarks.", "sm")], "M1 · Context & Delta", null, "subtle"), Card([TextContent("Topic routing + pending choice persistence across restarts.", "sm")], "M2 · Smart Routing", null, "subtle"), Card([TextContent("Typed AGENTMUX-RESULT answers status checks without waking.", "sm")], "M3 · Status Loop", null, "subtle"), Card([TextContent("Native session resume + worktree diff hunk approval.", "sm")], "M4 · Resume & Diff", null, "subtle")], 2, "md")`,
  },
  {
    title: "34 · Mixed Text + Separator + BarChart + Table",
    intro: "Full report layout mixing narrative, divider, chart, and table:",
    ui: `root = Stack([TextContent("End-of-day AgentMux benchmark across local and cloud providers.", "md"), Separator(), BarChart(["Cursor", "Codex", "Gemini", "Grok"], [{name: "Success %", data: [100, 100, 100, 92]}], "Success Rate (%)"), Table([Col("Model", ["composer-2", "gpt-5.4", "gemini-2.5-pro", "grok-4"]), Col("Mode", ["plan/exec", "read-only/write", "policy-ro", "webhook"]), Col("OpenUI Ready", [true, true, true, true])])], "vertical", "md")`,
  },
  {
    title: "35 · Public Tunnel & URL Card (@OpenUrl)",
    intro: "Tunnel summary card with safe @OpenUrl action:",
    ui: `root = Card([CardHeader("Cloudflare Tunnel Endpoint", "Exposes REMOTE_TOOLS over HTTPS", "online"), KeyValueList([KeyValue("Hostname", "mux.agentmux.dev"), KeyValue("Local Port", "127.0.0.1:4317"), KeyValue("Tools", "mux_whoami, mux_inbox, mux_reply, mux_ui_guide")]), Buttons([Button("Copy MCP URL", @OpenUrl("https://mux.agentmux.dev/mcp"), "secondary")])], null, null, "accent")`,
  },
  {
    title: "36 · Release Announcement (Callout + Editable EmailDraft)",
    intro: "Final composite workflow: verification callout paired with an editable release email draft:",
    ui: `root = Stack([Callout("success", "Ready to Announce v1.1.2", "Edit recipients or body below, then click Send Announcement to dispatch via Grok/Gmail."), EmailDraft("team@apito.io", "AgentMux v1.1.2 + OpenUI Generative UI Shipped", "Team,\\n\\nAgentMux now supports interactive OpenUI cards inline inside threads — including editable email drafts, approvals, charts, tables, and live vault queries.\\n\\nCheers,\\nFahim", "fahim@apito.io", "eng@udbhabon.com", null, "Gmail via AgentMux", "Send Announcement", "Discard")], "vertical", "md")`,
  },
];
