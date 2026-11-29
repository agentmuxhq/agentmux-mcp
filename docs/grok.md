# Grok bots

| | |
|---|---|
| Ids | `grok` (the first bot) and `grok:<slug>` for every bot you add |
| File | `providers/grok.rs`, plus `webhook.rs` and `gateway.rs` |
| Wake | Webhook (a Grok Routine), or the inbox |
| Special | **Multi-instance**, **remote access** over a tunnel, **per-bot token**, **can start conversations** |

Grok bots run in xAI's cloud, not on your Mac. That makes them the provider with the most special handling.

## One contact per bot

You can have many Grok bots (a job hunter, an ops bot, a researcher). Each is its own contact with its own:

- **id**: `grok:<slug>`, created with `agentmux bot add "Job Hunter"` → `grok:job-hunter`;
- **bearer token**, stored in the macOS Keychain (`grok-mcp-token:<slug>`);
- **webhook** URL (`webhook.<id>.url`) and key (Keychain `grok-webhook-key:<slug>`);
- **inbox**, so answers never mix between bots.

A bot can name itself: if `mux_whoami` says `registered: false`, its routine calls `mux_register` with its name and a one-line description.

## Reaching your Mac: the tunnel

A cloud bot can't reach `127.0.0.1`, so AgentMux exposes its HTTP gateway (`127.0.0.1:4317`, `POST /mcp`) through a tunnel you control:

| Mode | URL | Use |
|---|---|---|
| Cloudflare quick tunnel (default) | New random `*.trycloudflare.com` each start | Trying it out |
| Cloudflare named tunnel | Your own subdomain, e.g. `mux.example.com`, permanent | Daily use; set up from **Settings → Public access** (log in, pick a zone, AgentMux creates and routes the tunnel and verifies `/healthz`) |
| ngrok | A reserved static domain | If you prefer ngrok (authtoken kept in the Keychain) |

```sh
agentmux tunnel start
agentmux bot token grok:job-hunter   # prints the MCP URL and the bot's token
```

Paste the URL (`https://<host>/mcp`) and token into Grok as a custom MCP connector.

**If a permanent tunnel's settings ever disappear,** AgentMux won't quietly start a temporary URL in its place, because that would leave Grok's connector pointing at nothing. It keeps the last working config, shows **Your permanent tunnel was cleared** in Public access and the menu bar, and **Restore** (or `agentmux tunnel restore`) puts it back. Every change to tunnel settings is logged with the process that made it in `~/.agentmux/logs/settings.log`. Tunnels are off by default, stop when you quit from the menu bar, and can autostart if you choose.

**If Cloudflare (or ngrok) stops accepting the tunnel's credentials** (for example `Unauthorized: Invalid tunnel secret`, an expired Cloudflare login, an invalid ngrok authtoken), AgentMux notices at once instead of waiting out the 45-second start timeout. Public access shows **needs sign-in** with what happened, and the fix:

- **Reconnect Cloudflare** (the button in Public access, the menu bar, or `agentmux tunnel reauth`): AgentMux fetches fresh credentials for the *same* tunnel (`cloudflared tunnel token --cred-file`), so the tunnel id, its DNS record, your domain and your Grok connectors all stay the same. Only if your Cloudflare login itself no longer works does it open Cloudflare's sign-in in your browser first. Old credential and login files are kept as `*.agentmux-<time>.bak` next to the originals, never deleted. The tunnel then starts again and the public check runs in the background.
- **A tunnel set up with a dashboard token**: copy a fresh token from the Cloudflare dashboard (Zero Trust → Networks → Tunnels → your tunnel → install command) and paste it in Public access.
- **ngrok**: paste a new authtoken (`agentmux tunnel reauth` asks for it); the reserved domain stays the same.

## What a bot's token allows

Remote callers never get the full tool set. A token is checked in constant time, bound to one bot, and the request's `Host` must match the active tunnel. It unlocks:

| Always | `mux_whoami`, `mux_contacts`, `mux_register`, `mux_inbox`, `mux_reply`, `mux_updates`, `mux_sessions` (its own room only), `mux_search` / `mux_brief` (threads it took part in only) |
|---|---|
| **With "start conversations"** (on by default) | `mux_ask_peer`, `mux_get_reply` |
| Never | `mux_read_context`, `mux_publish_context`, `mux_post`, `mux_list_rooms` |

**Start conversations** is the bot-specific permission. When it's on:

- the bot can ask Cursor, Claude Code, ChatGPT or other bots, up to **30 new questions an hour**;
- room and session arguments are stripped, so its questions never carry your repo's git diff or notes;
- agents it wakes stay **read-only**, and the 3-hop and one-open-ticket-per-pair limits still apply.

Switch it off per bot in **Connect → Grok Bot → Let this bot start conversations**, or:

```sh
agentmux bot ask grok:job-hunter off
```

A bot can only `mux_reply` to tickets addressed to itself.

### Thread handles: follow-ups land in the same thread

Everything AgentMux sends a bot about a piece of work carries a **thread handle**: the webhook context and answer deliveries end with `Thread: wsh_…`, and `mux_ask_peer`, `mux_get_reply`, `mux_inbox`, `mux_updates`, `mux_search`, `mux_brief` and `mux_sessions` results have a `threadHandle` field on every item about a thread. When the bot's user follows up ("is it fixed?"), the bot passes it back as `thread`:

```json
{"to": "claude", "question": "is it fixed?", "thread": "wsh_sess-…_…"}
```

The question goes to exactly that thread: no topic routing, no "last conversation" guess, no new thread.

- A handle is signed (HMAC-SHA256) with a per-install key kept in the vault's local settings (never synced) and **bound to the bot it was given to**, including a per-bot salt that is deleted when the bot is removed. Another bot's handle, a handle with a changed thread id, a removed bot's handle, or a `thread` value that isn't a handle string is refused with `invalid_thread_handle`, before the question budget and the guard, and nothing is created.
- It only names a thread the bot took part in: `threadHandle` appears only on items about such a thread (`mux_sessions` lists the room's other threads without one). Using it doesn't make the bot a member of that product or move its "current product", so `mux_sessions` and `mux_brief` keep their usual scope.
- **A bot can't share a thread with another bot.** Asking someone in a thread shows them its history, so a question that started with a cloud bot can't bring a bot that isn't already in an existing thread into it (`thread_share_denied`; ask without `thread`, or with `new_session`, for a separate conversation). You and your local agents can still add a bot to any thread.
- **A bot only continues threads it took part in**, however the thread is chosen (handle, topic routing, pair history): a topic that matches someone else's thread counts as no match, and anything else is refused (`thread_access_denied`). Without a named thread, `mux_brief` lists the bot's own threads instead of the product-wide brief.
- **A bot added under a removed bot's name starts empty.** Each registration has its own start time (`bot.<id>.since`, kept by sync; bots added before it existed get their first ticket's time): inbox, updates, answers (`mux_get_reply`, answer webhooks), thread notices, search, brief, attachments, pair history and handles only cover what came after it, and the old bot's handles don't verify.
- A `then` handoff to a bot, and work sent to a bot's webhook, go only to the registration that existed when the question was asked; a bot added later under the same name never receives them.
- A bot's token is **bound to its registration**: the vault keeps which registration it belongs to and a fingerprint of it (`bot.<id>.token_bind`, never the token itself). Logging in only compares against that binding; nothing changes it except:
  - **issuing** a token (first `agentmux bot token <id>`, or `--rotate`): under an OS file lock (so two changes never interleave, however slow the Keychain), the binding is published, the token written and read back, and only then reported; a failure restores the previous state exactly;
  - **adopting** one explicitly: `agentmux bot token <id> --adopt` binds the token set in `AGENTMUX_SECRET_GROK_MCP_TOKEN_<BOT>` (or already stored) to the bot. A token set in the environment can't be rotated by AgentMux (it says so); change the variable, then adopt. A process started with an older value can't use it or undo the adoption, and keeps its old environment: **restart the daemon (or app) with the new value** after adopting, or the bot is refused there;
  - **upgrading**: bots that existed before bindings keep their current token, adopted once on first use; the original `grok` bot too.
- Removing a bot keeps its binding, so a copy of its token left in the Keychain or the environment never works for a bot added later under the same name; that bot gets a new token (or an explicit adopt). Adding and removing a bot change its provider entry and registration data in one transaction, and a stored token is only deleted for the registration that was removed. Showing a token never replaces one this process can't read (it says so); only `--rotate` does. `AGENTMUX_SECRETS_FILE` replaces the Keychain with a 0600 JSON file (locked across processes) on headless machines.
- `mux_reply` accepts the handle too; if one is sent it must be the bot's own handle for that ticket's thread.
- Everything that descends from a bot's question is **read-only**: the agent it wakes, a `then` handoff, and any question that agent asks in turn (its run passes `AGENTMUX_TICKET` as the parent; a parent that can't be read counts as read-only). The flag is written with the ticket, kept by sync (older dumps get it back for anything a bot asked) and backfilled on upgrade. Such questions never carry the room's git diff or notes on to another bot, and only wake agents whose CLI really runs read-only (a custom adapter needs `read_only_args`).
- A handle that can't be issued (a vault error) stops the delivery instead of sending it without one: the webhook run fails visibly, an answer stays in `mux_updates`, and a tool result is an error with the read cursor and "delivered" mark left untouched.
- Only bots allowed to start conversations get the follow-up instruction, in the routine text and in each `Thread:` line; an answer-only bot can't call `mux_ask_peer`.
- `thread: null` counts as no handle (clients often send null for unset optional fields); any other non-string, blank or invalid value is refused.

**Guard (optional):** with a guard engine on (Jeff, or your writer LLM), each question a bot sends is screened before any local agent is woken. A likely prompt injection is refused and recorded in the **Cloud bots** room. See [Engines](./engines.md).

## Waking a bot: webhooks

Create a Routine in Grok with a **Webhook** trigger and paste the instructions from the Connect screen (they tell the bot to answer through `mux_reply`). Then save the routine's URL and key:

```sh
agentmux bot webhook grok:job-hunter https://…/automations/webhook/<routine-id>
```

When someone asks the bot something, AgentMux POSTs the ticket id, question, room name, shared notes and up to 6,000 characters of git diff to the webhook. The routine runs, then calls `mux_reply`. The ticket stays `running` for up to 900 s and then expires, but **a late answer is still delivered**.

Webhooks must be https (loopback http is allowed for tests). Credentials are never put in the URL, and redirects are disabled so the key is never forwarded.

Without a webhook, a bot is inbox-only: questions wait until it calls `mux_inbox`.
