# Rusty Teams architecture

How Rusty Teams is built, what each part does for the user, how it talks to the Teams backend, and how it protects data.

Written from the source code only (workspace version 0.9.0). No cache, log or account data was read. Paths are relative to the repository root.

## Contents

1. [Overview](#overview)
2. [Sign-in and transport: `session`, `browser`, `webview`](#1-sign-in-and-transport-session-browser-webview)
3. [Microsoft Graph client: `graph`](#2-microsoft-graph-client-graph)
4. [Teams chat service and realtime: `chatsvc`](#3-teams-chat-service-and-realtime-chatsvc)
5. [Sync engine: `core`](#4-sync-engine-core)
6. [Local cache: `store`](#5-local-cache-store)
7. [State and UI: `app-state`, `app`, `app-ui-kit`, `app-base`](#6-state-and-ui-app-state-app-app-ui-kit-app-base)
8. [Calls: `calling`, `app-call-model`](#7-calls-calling-app-call-model)
9. [AI agents: `mcp`, `agents`](#8-ai-agents-mcp-agents)
10. [Updates and diagnostics](#9-updates-and-diagnostics)
11. [Encryption and data handling](#10-encryption-and-data-handling)
12. [Backend hosts the app calls](#11-backend-hosts-the-app-calls)

---

## Overview

```
┌──────────────────────── UI (GPUI, native window) ──────────────────────────┐
│ app            window, views: sidebar · conversation · composer · calls    │
│ app-ui-kit     shared widgets          app-call-model   call-screen state  │
├────────────────────────────── State ───────────────────────────────────────┤
│ app-state      AppState entity + Backend (background tasks, event bus)     │
│ app-base       platform plumbing: updater, logs, notifications, theme      │
├──────────────────────────── Domain / sync ─────────────────────────────────┤
│ core (teams-core)  sync engine, actions (send/react), draft model          │
│ store          SQLite cache, FTS5 search, image cache, drafts, outbox      │
├──────────────────────────── Teams APIs ────────────────────────────────────┤
│ graph          Microsoft Graph client      chatsvc   Teams chat service,   │
│ calling        signaling + libwebrtc media           Trouter realtime      │
├─────────────────────────── Auth / transport ───────────────────────────────┤
│ session        Transport trait, token fetch, native HTTP (rustls)          │
│ browser        hidden Chrome/Firefox + debug port  webview  WebView2 (Win) │
├──────────────────────────── Extras ────────────────────────────────────────┤
│ mcp            local MCP server for AI agents   agents   runs agent CLIs   │
│ cli            teams-probe, a read-only end-to-end check                   │
└────────────────────────────────────────────────────────────────────────────┘
```

| Crate | Lines | What it does |
|---|---|---|
| `app` | 106k | Binary `teams`. Startup, the window, and every visible screen |
| `app-state` | 53k | The live app state the UI reads. Runs background loops that talk to `core` |
| `app-base` | 23k | Shared plumbing: updater, crash and diagnostics logs, single instance, notifications, theme, demo assets |
| `app-ui-kit` | 10k | Reusable widgets: message rendering, settings controls, charts, spinner |
| `app-call-model` | 14k | View-models for the call screen (tiles, stage layout, roster, transcript, call reports) |
| `core` (`teams-core`) | 32k | Sync engine (chat list, catch-up, history paging), send, react, edit actions, rich-text draft model |
| `store` | 5k | Local SQLite cache: chats, messages, search index, images, drafts, outbox |
| `graph` | 4k | Typed Microsoft Graph client with paging and channel delta queries |
| `chatsvc` | 30k | Teams' internal chat service: send, reactions, pins, folders, read receipts, presence, Trouter realtime socket |
| `calling` | 46k | 1:1 and group calls and meetings: Teams signaling, SDP translation, libwebrtc audio, video and screen share, captions |
| `session` | 4k | Gets tokens from the signed-in Teams web page and makes the API calls |
| `browser` | 8k | Starts and watches the hidden Chrome/Firefox that holds the Teams web sign-in (Linux, macOS) |
| `webview` | 3k | The same job on Windows, using an embedded WebView2 |
| `mcp` | 5k | Optional local MCP server that lets AI agents read and propose messages |
| `agents` | 4.5k | Finds and runs Claude, Copilot or Codex CLIs, or calls LLM APIs directly |
| `cli` | 0.2k | `teams-probe`, a read-only health check |
| `vendor/` | — | Patched forks of GPUI, libwebrtc and the camera library `nokhwa` |

**The core idea:** the app never runs its own OAuth sign-in. It loads Teams web in a hidden browser, borrows that page's Microsoft tokens, and calls the same backend APIs that Teams web uses.

### End-to-end data flow

```
                 ┌──────────── Rusty Teams ────────────┐
 Hidden Teams ◄──┤ session: asks page for a token (CDP) │
 web page        │                                      │
 (MSAL cache)    │ graph / chatsvc / calling ───────────┼──► HTTPS / WSS ──► Microsoft
                 │        │                             │                   (Graph, chatsvc,
                 │        ▼                             │                    Trouter, flightproxy)
                 │ core engine ──► store (SQLite) ──► app-state ──► UI    │
                 └──────────────────────────────────────┘
```

| Step | What happens |
|---|---|
| Start | The UI renders from the SQLite cache right away |
| Sync | `core` fetches the chat list from chatsvc, channel posts from Graph with delta queries, pins and folders from CSA |
| Live | `chatsvc` keeps the Trouter socket open. An event only says "something changed"; the content is then fetched fresh |
| Write | Sends, edits and reactions go out through chatsvc or Graph, then the cache updates |
| Search | Local FTS5 index over cached messages |

---

## 1. Sign-in and transport: `session`, `browser`, `webview`

**What the user sees:** on first start a browser window opens on the normal Microsoft login. After that there's no password prompt; the app just works. Windows usually signs in silently with the Windows account. On Linux an identity broker (Intune or Himmelblau) can provide single sign-on.

### The `Transport` trait

All three sign-in mechanisms sit behind one trait, [crates/session/src/transport.rs:20](crates/session/src/transport.rs#L20):

```rust
/// Where the signed-in Teams web app lives: a debug port or an embedded webview.
pub trait Transport: Send + Sync {
    fn check(&self) -> BoxFuture<'_, Result<()>>;
    /// `None` when the app has no tab. Without `with_events` the tab's protocol events are dropped.
    fn open(&self, app: App, with_events: bool) -> BoxFuture<'_, Result<Option<OpenedTab>>>;
    /// Reloads the app so it fetches tokens again.
    fn wake(&self, app: App) -> BoxFuture<'_, Result<()>>;
    fn diagnose(&self) -> BoxFuture<'_, Result<Diagnosis>>;
    fn supports_cdp(&self) -> bool { true }
    ...
}
```

| Implementation | Platform | How it talks to the page |
|---|---|---|
| `CdpTransport` ([transport.rs:49](crates/session/src/transport.rs#L49)) | Linux and macOS, Chrome-family browsers | Chrome DevTools Protocol over `127.0.0.1:9222` |
| `BidiTransport` ([browser/src/bidi_transport.rs:25](crates/browser/src/bidi_transport.rs#L25)) | Firefox | WebDriver BiDi |
| WebView2 ([webview/src/transport.rs:106](crates/webview/src/transport.rs#L106)) | Windows | Calls into the embedded browser directly, with no network port |

### Hidden browser launch

[crates/browser/src/launch.rs:122](crates/browser/src/launch.rs#L122):

```rust
let mut arguments = vec![
    format!("--remote-debugging-port={}", spec.port),
    format!("--user-data-dir={}", spec.profile),
    "--no-first-run".into(),
    "--no-default-browser-check".into(),
];
if spec.headless {
    arguments.extend([
        "--headless=new".into(),
        format!("--user-agent={}", spec.user_agent),
        "--window-size=1400,1000".into(),
    ]);
```

The browser gets its own profile, `rusty-teams-chrome` or `rusty-teams-firefox` ([browser/src/config.rs:7](crates/browser/src/config.rs#L7)). On macOS that is `~/Library/Application Support/rusty-teams-chrome`. It only shows a window when Teams asks you to sign in.

### Debug-port safety

The app refuses to drive a browser that another user or program opened on that port ([browser/src/browser.rs:1061](crates/browser/src/browser.rs#L1061)). For Chrome it checks that the process listening on the port is the one holding this profile's `SingletonLock` ([process.rs:131](crates/browser/src/process.rs#L131)):

```rust
let pid = match localhost_listener(platform, port).ok()? {
    Listener::Nobody => return None,
    Listener::Hidden => return Some(Owner::Other),
    Listener::Pid(pid) => pid,
};
let own = match engine {
    Engine::Chromium => profile_lock_pid(profile) == Some(pid),
    Engine::Firefox => firefox_runs_profile(platform, pid, profile)?,
};
```

### Token pick-up

A script injected into the Teams page reads Microsoft's sign-in token cache (MSAL) from the page's local storage, [crates/session/assets/fetch.js:53](crates/session/assets/fetch.js#L53):

```js
if (entry.credentialType !== 'AccessToken' || (entry.tokenType && entry.tokenType !== 'Bearer')) continue;
if (nestedApp && entry.clientId !== nestedApp.clientId) continue;
if (!ownAccount(entry) || !inTenant(entry)) continue;
const expires = Number(entry.expiresOn) * 1000;
if (!grants((entry.target || '').split(' ')) || !fresh(expires) || expires <= expiresOn) continue;
token = entry.secret; expiresOn = expires;
```

If no fresh token is found, it renews one from inside the page with a `refresh_token` request to `login.microsoftonline.com` (`fetch.js:82`). A token counts as fresh until 120 s before it expires ([session.rs:48](crates/session/src/session.rs#L48)).

### Two ways requests leave the app

- **Native (the default):** the page hands Rust an access token, and Rust makes the HTTPS call itself with `reqwest` and `rustls`. The token is held **in memory only**, until shortly before its `exp` time. [crates/session/src/native.rs:42](crates/session/src/native.rs#L42):
  ```rust
  /// Sends requests from Rust; the app tab is asked only for an access token,
  /// which stays in memory until shortly before it expires.
  pub(crate) struct NativeHttp {
      client: reqwest::Client,
      tokens: Mutex<HashMap<TokenKey, HeldToken>>,
      max_bytes: u64,
  }
  ```
  A 401 drops the held token (`native.rs:105`).
- **In the page:** set `TEAMS_PAGE_FETCH=1` ([session.rs:63](crates/session/src/session.rs#L63)). The page itself makes every request and the token never reaches Rust. Personal accounts always use this path.
  ```rust
  /// Work path: requests go out from Rust unless TEAMS_PAGE_FETCH is set.
  pub fn for_app() -> Self {
      SessionConfig {
          native_http: std::env::var_os("TEAMS_PAGE_FETCH").is_none(),
  ```

Some requests always stay in the page, even in native mode: websocket exchanges, requests with tokens inside the body, and calls that need the page's cookies ([native.rs:270](crates/session/src/native.rs#L270)).

### Safety rules

- Tokens are only attached to Microsoft hosts over HTTPS. The allowlist is in [trusted_url.rs:23](crates/session/src/trusted_url.rs#L23).
- On a 429 it retries using `Retry-After`, capped at 30 s and 3 retries. A 401 forces one token refresh ([session.rs:233](crates/session/src/session.rs#L233)):
  ```rust
  let throttled = answer.status == 429 || (attempt == 0 && answer.status == 401);
  ```

---

## 2. Microsoft Graph client: `graph`

**What the user sees:** channel posts, team members, files and the people picker.

[crates/graph/src/client.rs:11](crates/graph/src/client.rs#L11):

```rust
pub const CHAT_PAGE_SIZE: usize = 50;
pub const MESSAGE_PAGE_SIZE: usize = 50;
pub const BATCH_SIZE: usize = 20;
pub struct Graph {
    session: Session,
    home_drive: Option<Session>,
    media_session: Session,
}
```

- **Paging** follows `@odata.nextLink`. Every next link must start with the Graph base URL, so a server response can't redirect the token elsewhere ([client.rs:299](crates/graph/src/client.rs#L299)):
  ```rust
  match url.strip_prefix(GRAPH) {
      Some(rest) if rest.starts_with('/') => Ok(()),
      _ => Err(Error::ForeignNextLink),
  ```
- **Delta queries:** channels sync with Graph delta queries, which return only what changed since the last stored `deltaLink` ([graph/src/urls.rs:318](crates/graph/src/urls.rs#L318), used in [core/src/channel_sync.rs:23](crates/core/src/channel_sync.rs#L23)).
- **"Batching"** means sending 20 requests in parallel, not Graph's `$batch` endpoint.

---

## 3. Teams chat service and realtime: `chatsvc`

**What the user sees:** chats, sending messages, reactions, pins, chat folders, read receipts, typing indicators, presence, and new messages appearing instantly.

### Sending a chat message

A POST to `https://teams.cloud.microsoft/api/chatsvc/{region}/v1/users/ME/conversations/{id}/messages`, [chatsvc/src/messages.rs:355](crates/chatsvc/src/messages.rs#L355):

```rust
json!({
    "clientmessageid": new_client_message_id(),
    "content": html,
    "messagetype": "RichText/Html",
    "contenttype": "text",
    "imdisplayname": display_name,
    "amsreferences": [],
    "properties": properties,
})
```

### Reactions

A PUT to `.../properties?name=emotions` with `{"emotions":{"key":"like","value":<ms>}}` ([messages.rs:240](crates/chatsvc/src/messages.rs#L240)). For channels, Graph is the fallback ([core/src/remote.rs:970](crates/core/src/remote.rs#L970)).

### The Trouter realtime socket

Teams' push channel, [chatsvc/src/realtime/native.rs](crates/chatsvc/src/realtime/native.rs):

- **Connect:** `wss://<host>.trouter.teams.microsoft.com/v4/c?...` (`:77`). Only `*.trouter.teams.microsoft.com` hosts are accepted ([host.rs:13](crates/chatsvc/src/realtime/host.rs#L13)).
- **Authenticate:** a `user.authenticate` event carrying `Bearer <token>` (`:620`).
- **Register:** with `teams.cloud.microsoft/registrar/prod/V2/registrations`, renewed every 40 minutes (`:22`, `:573`). Stopping sends a DELETE (`:814`).
- **Keepalive:** a ping every 30 s. The socket is dropped after 100 s of silence and reconnects with a 1→30 s backoff (`:436`).
- **Event types:** `classify` (`:183`) sorts events into new message, typing, read receipt, pins changed, and so on:
  ```rust
  "NewMessage" => {
      if message_type.starts_with("Control/Typing")
      ...
      } else if message_type == "ThreadActivity/MemberConsumptionHorizonUpdate" {
          "read_receipt"
      } else if message_type == "ThreadActivity/PinnedItemsUpdate" {
          "pins_changed"
  ```

### Pins, folders, receipts

- **Folders:** `/api/csa/{region}/api/v1/teams/users/me/conversationFolders` ([pins/folders.rs:259](crates/chatsvc/src/pins/folders.rs#L259)).
- **Pinned channels:** `.../pinnedChannels` ([pins/channels.rs:49](crates/chatsvc/src/pins/channels.rs#L49)).
- **Message pin bar:** `.../chats/{id}/pinbar` ([pins/pinbar.rs:87](crates/chatsvc/src/pins/pinbar.rs#L87)).
- **Read receipts:** GET `.../threads/{conv}/consumptionhorizons` ([receipts.rs:79](crates/chatsvc/src/receipts.rs#L79)). A 403 or 404 means the tenant has receipts turned off.

---

## 4. Sync engine: `core`

**What the user sees:** the app opens instantly from cache, fills in new messages, and scrolling up loads older history.

### Refresh loop

The chat list is refreshed every 120 s, or sooner when a realtime event nudges it ([app-state/src/backend.rs:510](crates/app-state/src/backend.rs#L510)):

```rust
loop {
    tokio::select! {
        _ = interval.tick() => {}
        nudge = nudges.recv() => {
            if nudge.is_none() {
                return;
            }
            tokio::time::sleep(REFRESH_SETTLE).await;
            while nudges.try_recv().is_ok() {}
        }
    }
    match engine.refresh_sidebar().await {
```

The chat list pages through chatsvc and stops early unless something changed ([core/src/sidebar_sync.rs:81](crates/core/src/sidebar_sync.rs#L81)). A full refresh runs every 7 days.

### Catching up a chat

It walks pages from the newest backward until it reaches the newest message already cached ([core/src/engine.rs:526](crates/core/src/engine.rs#L526)):

```rust
for _ in 0..self.config.max_catch_up_pages.max(1) {
    let page = self
        .remote
        .chat_messages(conversation_id, link.as_deref(), self.config.page_size)
        .await?;
    ...
    reached_known = ends || page_covered.is_some_and(|covered| covered <= known);
    if reached_known || link.is_none() {
        break;
    }
```

Results go through `ingest` (store upsert, `engine.rs:804`) and `announce` (sends `CoreEvent::MessagesChanged`, `engine.rs:877`).

### Older history

Scrolling up uses a stored `older_cursor` ([engine.rs:747](crates/core/src/engine.rs#L747)):

```rust
if let Some(link) = state.older_cursor.as_deref() {
    let page = self
        .remote
        .chat_messages(conversation_id, Some(link), self.config.page_size)
        .await?;
    return Ok((Vec::new(), page));
}
```

### Realtime event to fetch

A `NewMessage` push carries only an ID. The engine then fetches the message itself, retrying at 1, 3 and 8 s ([backend.rs:711](crates/app-state/src/backend.rs#L711)):

```rust
EventKind::NewMessage => Some(match event.message_id.clone() {
    Some(message_id) => RefreshPlan::Arrival {
        conversation_id,
        message_id,
    },
    None => RefreshPlan::Newer { conversation_id },
}),
```

### Actions

`send_message` ([core/src/actions.rs:24](crates/core/src/actions.rs#L24)) converts Markdown to HTML. Chats go through chatsvc; channel replies go through Graph. `set_reaction` is at [actions.rs:756](crates/core/src/actions.rs#L756).

### Drafts

[core/src/draft/mod.rs:449](crates/core/src/draft/mod.rs#L449) defines the rich-text model:

```rust
pub struct Draft {
    text: String,
    marks: Vec<Mark>,
    lines: Vec<LineKind>,
    journal: Journal,
}
```

The composer saves it 500 ms after you stop typing ([app/src/views/composer/drafts.rs:14](crates/app/src/views/composer/drafts.rs#L14)), as JSON in the `drafts` table ([store/src/drafts.rs:15](crates/store/src/drafts.rs#L15)), so drafts survive a restart.

---

## 5. Local cache: `store`

**What the user sees:** instant start, offline search, `Ctrl+K` switcher.

- **Location:** `~/Library/Application Support/RustyTeams/cache.sqlite3` on macOS ([store/src/store.rs:12](crates/store/src/store.rs#L12)). A guest tenant gets its own `cache-<tenant>.sqlite3`.
  ```rust
  pub const DATA_DIR_NAME: &str = "RustyTeams";
  const DATABASE_FILE: &str = "cache.sqlite3";
  ```
- **Settings:** WAL mode, `foreign_keys=ON`, `synchronous=NORMAL`. 37 migrations build the schema.
- **Tables:** `chats`, `chat_members`, `teams`, `channels`, `messages` (`body_html`, `sender_name`, `attachments_json`, `reactions_json`, `mentions_json`), `sync_state`, `drafts`, `outbox`, `images` and `attachment_images` (BLOBs).
- **Search** uses SQLite's FTS5 ([migrations/0004_images_and_search.sql:18](crates/store/migrations/0004_images_and_search.sql#L18)):
  ```sql
  CREATE VIRTUAL TABLE message_search USING fts5(
      body, sender,
      tokenize = 'unicode61 remove_diacritics 2',
      prefix = '2 3'
  );
  ```
- **Image cache:** `.../images/`, an LRU capped at 200 MB ([backend.rs:42](crates/app-state/src/backend.rs#L42)).
- **Demo mode** (`--demo`) uses an in-memory database seeded with made-up data.

---

## 6. State and UI: `app-state`, `app`, `app-ui-kit`, `app-base`

### Startup

[crates/app/src/main.rs:261](crates/app/src/main.rs#L261):

1. Parse the arguments (`--demo`, `--endpoint`, `--personal`, `--database`). An unknown flag exits with code 2.
2. Load the update-signing public key and install the crash and diagnostics logs.
3. Claim the single instance. A second launch hands its command to the running app ([main.rs:326](crates/app/src/main.rs#L326)):
   ```rust
   if single_instance::claim(
       &store::account::scoped(SINGLE_INSTANCE_NAME),
       relaunched,
       &command,
   ) == single_instance::Claim::Forwarded
   {
       return;
   }
   ```
4. Open the store.
5. Pick the transport: WebView2 on Windows, a managed browser on Linux and macOS, or `CdpTransport` with `--endpoint`.
6. Start the backend. `supervise` retries until a session exists ([backend.rs:324](crates/app-state/src/backend.rs#L324)):
   ```rust
   let home = loop {
       match Session::with_transport(transport.clone(), SessionConfig::for_app()).await {
           Ok(session) => break session,
   ```
   It then spawns the background loops: `realtime_loop`, `refresh_loop`, `pins_loop`, `calendar_loop`, `presence_resubscribe_loop`, `msal_key_loop` and `forward_core_events`.
7. Create `AppState` as a GPUI entity, start MCP if allowed, and open the window.

### Event flow from server to screen

```
Trouter push ─► realtime_loop ─► engine.fetch_newer ─► store upsert
   ─► CoreEvent::MessagesChanged (broadcast) ─► BackendEvent ─► AppState.apply
   ─► cx.emit(AppEvent::Messages(id)) ─► views re-read the store and repaint
```

Events carry **IDs only**. The views read the content from the store ([app_state.rs:1741](crates/app-state/src/app_state.rs#L1741)):

```rust
BackendEvent::Core(
    CoreEvent::MessagesChanged { conversation_id }
    | CoreEvent::ReceiptsChanged { conversation_id },
) => {
    self.clear_typists_who_sent(&conversation_id, cx);
    self.refresh_language_stamps(&conversation_id, cx);
    cx.emit(AppEvent::Messages(conversation_id));
```

### Views

Views follow GPUI's subscribe-and-render pattern, for example [views/sidebar.rs:460](crates/app/src/views/sidebar.rs#L460):

```rust
let subscription = cx.subscribe(&state, |this, state, event: &AppEvent, cx| {
    if matches!(event, AppEvent::Selection) {
        ...
    if matches!(
        event,
        AppEvent::Sidebar
            | AppEvent::CallHistory
```

| View | What the user sees |
|---|---|
| [sidebar.rs](crates/app/src/views/sidebar.rs) | Chat list, pins, folders, Muted and Meeting chats sections, unread badges |
| [conversation.rs](crates/app/src/views/conversation.rs) | The message list, reactions, quote-reply, save, pin, channel posts as cards |
| [composer.rs](crates/app/src/views/composer.rs) | Rich-text box, mentions, emoji, scheduled send (`Ctrl+Shift+Enter`). Sends go through an outbox so they survive a crash |
| `call_*.rs` | The call window, mini window, roster, captions |

### Support crates

- **`app-base`:** updater, release signatures, diagnostics, crash log, single instance, notifications, locale and theme.
- **`app-ui-kit`:** reusable GPUI widgets and message rendering.
- **`app-call-model`:** call-screen view-models with no GPUI entities, plus call reports and their scrubber.

---

## 7. Calls: `calling`, `app-call-model`

**What the user sees:** ring and toast for incoming calls, 1:1 and group calls, joining meetings from their chat, lobby, video, screen share, background blur, live captions, and organizer controls (admit, mute, pin, spotlight, remove).

### Signaling

A new call is a POST to `epconv` on the Teams flight proxy ([calling/src/signaling.rs:20](crates/calling/src/signaling.rs#L20)):

```rust
pub const EPCONV_URL: &str = "https://api-emea.flightproxy.teams.microsoft.com/api/v2/epconv";
...
const FLIGHTPROXY_EP: &str = "https://api.flightproxy.teams.microsoft.com/api/v2/ep";
```

Meetings use `subscribe_meeting` then `join_meeting` ([call/setup.rs:367](crates/calling/src/call/setup.rs#L367)). Call events come back over Trouter.

### TURN relay

Credentials come from `teams.microsoft.com/trap/tokens`. The Microsoft relay is the **only** ICE server ([relay.rs:77](crates/calling/src/relay.rs#L77)):

```rust
urls: vec![
    format!("turn:{relay_host}:3478?transport=udp"),
    format!("turn:{relay_host}:443?transport=tcp"),
    format!("turns:{relay_host}:443"),
],
```

### SDP translation

libwebrtc and Teams describe media sessions differently:
- `to_teams_offer` ([sdp.rs:337](crates/calling/src/sdp.rs#L337)) rewrites libwebrtc's offer into Teams' format and keeps only H264 and AV1 video.
- `from_teams_offer` (`:1368`) does the reverse for incoming calls.
- `to_browser_answer` (`:742`) and `to_teams_answer` (`:1560`) convert answers.

### The `drive` loop

[call/mod.rs:531](crates/calling/src/call/mod.rs#L531) is a single `tokio::select!` over signaling callbacks, peer events, UI commands, stats ticks and timers:

```rust
let wake = tokio::select! {
    Some(callback) = session.callbacks.recv() => DriveWake::Callback(callback),
    Some(result) = session.echo_add_rx.recv(), if echo_add_pending => DriveWake::EchoAdd(result),
    Some(event) = session.current.events.recv() => DriveWake::Peer(event),
    Some(event) = next_peer_event(&mut session.next) => DriveWake::NextPeer(event),
    command = control.recv() => DriveWake::Command(command),
    _ = session.stats_tick.tick(), if remote_set => DriveWake::Stats,
```

Only one call runs at a time.

### Captions

Captions come from Microsoft's transcription bot over data channel 3 ([captions.rs:35](crates/calling/src/captions.rs#L35)).

---

## 8. AI agents: `mcp`, `agents`

**Off by default.** **What the user sees:** Settings > MCP turns on a local server. Agents can read the chats you allow and propose replies or reactions for you to approve. One-click setup exists for Claude Code, Codex CLI, Copilot CLI, VS Code and Cursor.

- **Local only:** it binds to `127.0.0.1:40615` ([mcp/src/server.rs:45](crates/mcp/src/server.rs#L45)) and checks the Host and Origin headers to block DNS rebinding.
- **Token:** a 32-byte bearer token, compared in constant time ([auth.rs:50](crates/mcp/src/auth.rs#L50)):
  ```rust
  fn token_valid(&self, headers: &HeaderMap) -> bool {
      header_text(headers, AUTHORIZATION)
          .and_then(|value| value.strip_prefix(BEARER_PREFIX))
          .is_some_and(|presented| presented.as_bytes().ct_eq(self.token.as_bytes()).into())
  }
  ```
  Agents get it in a config file written with mode `0o600` on Unix ([agents/src/invocation.rs:103](crates/agents/src/invocation.rs#L103)).
- **Allowlist:** chats and channels are `None`, `Selected` or `All`. Writing is off and review is on by default ([policy.rs:6](crates/mcp/src/policy.rs#L6)):
  ```rust
  AgentPolicy {
      enabled: false,
      port: DEFAULT_PORT,
      chats: Access::None,
      channels: Access::None,
      write: false,
      review: true,
  ```
- **Tools:** `list_chats`, `list_channels`, `read_messages`, `recent_messages`, `get_image`, `search_messages`, `write_message`, `add_reaction`, `wait_for_event`, `find_availability`, `create_meeting`, `list_meetings`, `get_transcript` ([tools.rs](crates/mcp/src/tools.rs)).
- **`agents` crate:** finds `claude`, `copilot` and `codex` CLIs ([catalog.rs:20](crates/agents/src/catalog.rs#L20)), builds prompts from message context, and can also call LLM APIs directly ([profile.rs:35](crates/agents/src/profile.rs#L35)).

---

## 9. Updates and diagnostics

### Updates

Releases come from the GitHub API for `danieldaeschle/rusty-teams` ([release_feed.rs:22](crates/app-base/src/release_feed.rs#L22)). Each download is checked twice:

1. Size, executable header, and the SHA-256 digest from the GitHub release asset ([release_feed.rs:188](crates/app-base/src/release_feed.rs#L188)).
2. An Ed25519 signature (`.sig` file) checked with `ring` ([release_signature.rs:47](crates/app-base/src/release_signature.rs#L47)), checked again before the binary is swapped.

Windows updates in the background, Linux asks, macOS opens the release page.

### Call reports

After each call a pseudonymized report is saved to `call-reports/` (newest 30). Settings > Devices turns it off. The scrubber ([report/scrub.rs:170](crates/app-call-model/src/report/scrub.rs#L170)) replaces:

| Data | Becomes |
|---|---|
| URLs | `host/{id}/...?...` |
| JWTs, cookies, Bearer values, `token=`, `password=` | `[removed]` |
| ICE credentials | `[removed]` |
| DTLS fingerprints | `[fingerprint]` |
| Meeting thread IDs | `meeting-N` |
| User IDs, emails, phone numbers | `person-N` or `self` |
| UUIDs | `id-N` |
| IP addresses | `[ip]` |
| Known display names | their placeholder |

---

## 10. Encryption and data handling

### In transit to Microsoft

| Channel | Protection |
|---|---|
| Graph, chatsvc, presence and other API calls | HTTPS. `rustls` with ring, certificates checked against the OS trust store (`rustls-platform-verifier`), no pinning, no checks skipped |
| Trouter realtime | `wss://` (TLS), using the system's trusted certificates |
| Call media | **DTLS-SRTP** (`UDP/TLS/RTP/SAVPF`, `a=fingerprint`), sent through Microsoft's TURN relay, which can use TLS (`turns:443`) |
| Tokens | Short-lived bearer tokens, attached only to Microsoft hosts, held in memory |
| App ↔ hidden browser | Unencrypted connection on your own machine (`127.0.0.1:9222`) with no password, protected only by the port-owner check |
| Updates | SHA-256 from GitHub plus an Ed25519 signature |

### At rest

| Data | Where (macOS) | Protection |
|---|---|---|
| Messages, search index, drafts, outbox | `~/Library/Application Support/RustyTeams/cache.sqlite3` (+ `-wal`, `-shm`) | **None.** Plain SQLite, no SQLCipher |
| Images | `~/Library/Application Support/RustyTeams/images/` | **None.** Plain files |
| Microsoft refresh and access tokens | Hidden browser profile `rusty-teams-chrome` | The browser's own storage protection |
| Logs | `diagnostics.log`, `crash.log` | **None.** Written unscrubbed |
| Call reports | `call-reports/` | Pseudonymized |

### Gaps for a medical-grade setting

1. **The cache is not encrypted.** Message bodies, the search index, drafts, the outbox and images all sit in readable files, including the SQLite `-wal` files. No file permissions are set beyond the system defaults. Disk encryption (FileVault, BitLocker, LUKS) is the only protection.
2. **Sign-out deletes the cache with an ordinary delete, not a secure wipe** ([sign_out.rs:214](crates/app/src/sign_out.rs#L214)). It writes a marker and deletes on the next start. Logs and crash reports are kept.
3. **The browser profile keeps refresh tokens.** The app also stretches the MSAL cache-key cookie to 90 days ([msal_key.rs](crates/session/src/msal_key.rs)).
4. **Error messages can contain message content.** API errors include the URL and up to 300 characters of the response body ([session/src/error.rs:29](crates/session/src/error.rs#L29)). `diagnostics.log` and `crash.log` are written unscrubbed. The scrubber only runs on call reports and exported support bundles, and it matches patterns, so it can miss free text.
5. **Agents send chat content to outside AI services.** Each agent run builds a prompt from the message, sender and thread ([agents/src/context.rs:49](crates/agents/src/context.rs#L49)). That prompt goes to Claude, Copilot or Codex CLIs, or directly to `api.anthropic.com` or any OpenAI-compatible URL.
6. **"Agents never send" is not absolute.** The README says agents never send, but if review is turned off or a "free writing" window is granted, `write_message` sends right away ([mcp/src/hub.rs:395](crates/mcp/src/hub.rs#L395)):
   ```rust
   pub fn needs_review(&self, conversation_id: &str, agent: Option<&str>) -> bool {
       let granted = self
           .free_writing(conversation_id)
           .is_some_and(|grant| grant.agent.is_none() || grant.agent.as_deref() == agent);
       self.policy().review && !granted
   }
   ```
7. **Updates may not check signatures.** A build without `TEAMS_RELEASE_PUBLIC_KEY` skips the signature check ([release_signature.rs:48](crates/app-base/src/release_signature.rs#L48)). It then trusts only the GitHub SHA-256, which proves the file wasn't corrupted, not who published it.
8. **The debug-port owner check fails open on Windows and WSL**, where the port owner can't be read ([process.rs:124](crates/browser/src/process.rs#L124)).

### PHI guidance

If staff use this app with chats that contain patient data:

- Keep MCP and agents **off**. Turning them on sends PHI to outside AI vendors.
- Require disk encryption on every machine running it.
- Treat `cache.sqlite3`, `images/`, `diagnostics.log`, `crash.log`, `call-reports/` and the browser profile as PHI.
- Never paste any of those files into an AI tool or attach them to bug reports. Use `--demo` for debugging and screenshots.

---

## 11. Backend hosts the app calls

| Host | Used for | Source |
|---|---|---|
| `graph.microsoft.com` | Graph: channels, teams, users, files | [session/src/scope.rs:3](crates/session/src/scope.rs#L3) |
| `teams.cloud.microsoft` | Teams web page, chatsvc, CSA, registrar | [session/src/app.rs:25](crates/session/src/app.rs#L25) |
| `ic3.teams.office.com` | Chat service token audience | [scope.rs](crates/session/src/scope.rs) |
| `*.trouter.teams.microsoft.com` | Realtime push socket | [realtime/host.rs](crates/chatsvc/src/realtime/host.rs) |
| `presence.teams.microsoft.com` | Presence and status | [presence/base.rs:10](crates/chatsvc/src/presence/base.rs#L10) |
| `chatsvcagg.teams.microsoft.com` | Pins and folders | [pins/transport.rs:7](crates/chatsvc/src/pins/transport.rs#L7) |
| `de-prod.asyncgw.teams.microsoft.com` | Images and attachments (AMS) | [ams.rs:13](crates/chatsvc/src/ams.rs#L13) |
| `substrate.office.com` | Search, Copilot | [substrate_search/mod.rs:21](crates/chatsvc/src/substrate_search/mod.rs#L21) |
| `augloop.office.com` | Compose Copilot | [compose_copilot.rs:8](crates/chatsvc/src/compose_copilot.rs#L8) |
| `api.flightproxy.teams.microsoft.com` | Call signaling | [calling/src/signaling.rs:20](crates/calling/src/signaling.rs#L20) |
| `teams.microsoft.com/trap/tokens` | TURN relay credentials | [calling/src/relay.rs:13](crates/calling/src/relay.rs#L13) |
| `login.microsoftonline.com` | Token refresh, realm lookup | [fetch.js](crates/session/assets/fetch.js) |
| `statics.teams.cdn.office.net` | Static assets | [teams_cdn.rs:2](crates/chatsvc/src/teams_cdn.rs#L2) |
| `api.github.com` | Update check | [release_feed.rs:22](crates/app-base/src/release_feed.rs#L22) |
| `api.anthropic.com` and OpenAI-compatible URLs | Agents only, when turned on | [agents/src/chat.rs:8](crates/agents/src/chat.rs#L8) |
