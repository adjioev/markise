# ADR 0029: plugins

Status: **accepted, with the spike gate** (owner, 2026-12-24, issue #171). The owner's decisions are in
§16. Nothing here is built. The runtime choice (§3) holds only as far as the spike of §14 says; its
result is recorded there.

## Context

The owner's direction of 2026-11-04 (issue #171): a plugin is a folder with a manifest, HTML and JS.
Markise shows it as a side panel in an isolated web view and gives it a small bridge: read the text and
the selection, apply patches as one undo step, listen to a few events. Each plugin has permissions, and
the user consents to them. This is the model of item views in note apps and of task panes in office
add-ins. The earlier Rhai/WASM idea is dropped.

Running the plugins of another app is out of scope: their APIs are large and tied to that app's own
runtime. A popular plugin idea is built natively in Markise instead.

What exists and is reused:

| Piece | Where | Used for |
|---|---|---|
| Package format, archive checks, limits, store, consent card | ADR 0019, `markise-package` | the plugin package and its consent |
| A locked-down system web view with no network | ADR 0023, `markise-web-helper` (macOS) | the same lockdown for a panel's page |
| Patches, transactions, revisions, deferred effects | ADR 0006 §2.1, §4, `markise-doc`, `markise-engine` | `applyEdits`, events |
| One menu model that feeds the palette | PR #293 | plugin commands |
| CriticMarkup marks, natively parsed | ADR 0012, `markise_doc::review` | the reference plugin |
| `ureq` with rustls | update check | network on a plugin's behalf |

What does not exist: a visible, interactive web view. ADR 0023's helper draws pictures in a window that
is never shown, and it has **no bridge**, on purpose. No web view is built for Windows or Linux yet
(issue #178, phase 7).

## Decision

### 1. Goals and non-goals

Goals:

- A plugin is a **panel**: HTML, CSS and JS in a side panel, with a small, versioned bridge to the editor.
- A plugin can never slow typing, break rendering, lose text or corrupt the undo history.
- No plugin installed means no cost: no web engine loaded, no thread, no work per frame.
- A plugin gets nothing by default: no network, no files, no document. Each grant is named in the
  manifest, shown at install, and can be taken back.
- The bridge is small. Every method is a compatibility promise, so v1 holds only what the reference
  plugin (§15) and issue #171's example need.

Non-goals for v1:

- Drawing inside the document, changing input behaviour, key handling, new syntax, new block types
  (blocks are ADR 0019's business), export hooks, themes.
- Plugins of other apps, a Node runtime, native code in a plugin, running local commands.
- Background plugins: nothing runs while no panel of the plugin is open.
- A registry, automatic updates, signatures (§11 says what is reserved for them).
- A document choosing, installing or enabling a plugin. Only the user does that, in the app.

### 2. The plugin package

A package is a set of files with paths relative to its root. The format name is the only version check
and it is exact, as in ADR 0019.

```text
plugin.json            the manifest
panels/…               HTML, JS, CSS of the panels (opaque)
assets/…               icons, fonts, images (opaque)
```

```json
{ "format": "markise-plugin/1",
  "id": "review-with-ai",
  "version": "0.1.0",
  "name": { "en": "Review with AI", "ru": "…" },
  "description": "Sends your comments to a local agent and brings its replies back.",
  "api": 1,
  "permissions": {
    "document": "write",
    "network": ["loopback"],
    "storage": true,
    "files": false
  },
  "panels":   [ { "id": "main", "title": "Review", "entry": "panels/main.html", "icon": "assets/review.svg" } ],
  "commands": [ { "id": "send", "title": "Review with AI: Send Comments", "panel": "main" } ],
  "activation": ["panel", "command"]
}
```

| Key | Rule |
|---|---|
| `format` | exactly `markise-plugin/1`; anything else refuses cleanly before any other key is read |
| `id` | ASCII name by ADR 0019's `library` rule, at most 64 bytes; the plugin's identity, its origin and its storage folder |
| `version` | as ADR 0019: compared for equality only |
| `name`, `description`, titles | text: a string, or strings per language, looked up as in ADR 0019 |
| `api` | the bridge's major number the plugin was written for (§4) |
| `permissions` | a closed list (§5). An unknown permission **refuses** the package: it must never be granted by accident |
| `panels` | 1 to 8. `entry` is a clean relative path of a file in the package. A panel is the only thing a plugin shows |
| `commands` | 0 to 64. Each names the panel that handles it. Declared here so that the palette can list them with no plugin code run |
| `activation` | a closed list: `panel` (the user opens a panel) and `command` (the user runs a command). v1 has no other |

Unknown keys elsewhere are ignored and noted, as in ADR 0019. Validation is all or nothing. The limits
are ADR 0019's for an archive, a file, a path and a name.

**Hash binding.** A package is identified by `files_digest`, the digest of its paths and contents
(ADR 0019, "Store"). Consent is recorded against `id`, `version`, `files_digest`, the archive's `sha256`
when it came as one, and the permissions granted.

- **From an archive** (`.tar.gz`): read into memory under the limits, validated, hashed from one read.
  No links, devices or unsafe paths.
- **From a folder:** the same checks on the tree, read once into memory. The bytes that were checked are
  the bytes that are installed, so a swap in between gains nothing.
- **On every load** the installed files are hashed and compared with the record. A difference is damage:
  the plugin does not start, and the manager says so.
- A changed digest asks again, whatever the version says, and shows what changed in the permissions.

**No signatures in v1.** A hash is not a publisher (ADR 0019). Consent is about trusting where the folder
came from. The keys `publisher` and `signature` are reserved and refuse a package that has them, so a
later format can give them a meaning without being ignored by this one.

**Where it is installed.** Per user, in the config folder, next to the block packages:

```text
<config>/markise/plugins/
  plugins.json                    what is installed, enabled and granted
  packages/<files_digest>/files/  the unpacked files, staged and renamed into place
  data/<id>/storage.json          the plugin's storage (§4); survives an update
```

A project or document folder is never read for plugins. There is no binding file.

**Developer mode** (`plugins.developerMode`, off by default): "Load Plugin Folder…" runs a plugin from
its folder without copying. It is re-read when its panel opens. Consent is for that folder and that set
of permissions, and a changed permission asks again. The panel's header says "Development".

### 3. The runtime

#### What was compared

| | A. Web view inside the editor's window | B. Web view in a helper process, own window | C. Web view in a helper process, shown inside the editor's window |
|---|---|---|---|
| A docked side panel | yes | no: a separate window next to the editor | yes |
| macOS | `WKWebView` as a subview or in a child window of the same process | works; it floats, and Spaces, full screen and app activation fight it | **no public API** puts another process's view in our window |
| Windows | WebView2 as a child window | works | a child window across processes works, but it joins the two input queues: a stuck helper freezes the editor |
| Linux | X11 only. A GTK widget cannot go into a winit window on Wayland | works on X11 and Wayland | X11 only |
| Where the page's code runs | in the engine's own content process, sandboxed by the engine | the same, plus the helper's own sandbox (ADR 0023) | the same as B |
| What enters the editor's process | the engine's client library and our bridge handler | nothing | nothing |
| Text input, IME, screen readers | the engine's own, native | the engine's own | the engine's own |
| The bridge | a call in the same process | frames over a pipe | frames over a pipe |

A fourth idea, streaming pictures of the page from the helper and sending input back, is rejected
outright. It would lose IME and accessibility, and a snapshot per frame is far too slow.

All three system engines already run a page in a process of their own. So with A, untrusted code still
never runs in the editor's process. What A adds to that process is the engine's client side: its
memory, its work on the main thread, and its bugs.

#### The choice

**A where the platform allows it, behind one bridge that does not care.**

| OS | Panel | Engine binding |
|---|---|---|
| macOS | in the editor's window: `WKWebView` in a borderless child window over the panel's place, or as a subview. The spike picks one (§14) | `objc2-web-kit`, already in the tree |
| Windows | in the editor's window: a WebView2 child window | `webview2-com`; the Evergreen runtime of the system |
| Linux | a window of the helper process (WebKitGTK), kept above the editor's window. Not docked in v1 | the helper of issue #178 phase 7, so GTK never enters the editor |

Reasons:

1. **The owner asked for a side panel.** Only A docks one on macOS, the first platform. B gives a
   floating window of another app there, and C does not exist.
2. **Isolation of the page is the engine's, in every option.** The lockdown of ADR 0023 (content rules,
   CSP, navigation policy, feature switches, the check in the page) is configuration of the web view. It
   moves to a panel unchanged, and so does its test page.
3. **The bridge is frames of JSON with no shared memory** (§4). The dispatcher does not know whether the
   page is in a view of this process or behind a pipe. Linux uses the pipe from the start. If the spike
   says no to A on macOS, the fallback is B with the same dispatcher, and nothing above the panel changes.
4. **Native bindings, not `wry`.** The lockdown needs content rule lists, content worlds, per-view data
   stores, a navigation policy and feature switches, which `wry` does not expose. The tree already holds
   and tests that code for WebKit. `wry` would also bring GTK into the editor on Linux, where its child
   view works on X11 only. `wry` stays a fine tool for the throwaway spike on Windows.

**This narrows a line of ADR 0023.** Its alternatives say "A web view in the editor's process. Its
window, its run loop, its crash. The owner's decision excludes it." That was decided for drawing blocks,
which needs no window. A panel must be seen and typed into. This ADR proposes the exception for panels
only, and only if the spike's numbers hold. Blocks stay in the helper, with no bridge. The owner
accepted this on 2026-12-24 (§16, decision 1); ADR 0023 carries a note.

**Requirements.** macOS 14, as for ADR 0023's helper (the feature switches and the proxy). Windows 10
with the WebView2 runtime; where it is missing, plugins are unavailable and the manager says how to get
it. Linux: WebKitGTK 4.1 or 6.0 from the system or the Flatpak runtime; the same wording when missing.
A platform with no engine has no Plugins menu. Nothing else in Markise depends on any of this.

#### Fitting a native view into egui

- **Place.** The panel is `egui::Panel::right`, with a header drawn by egui: title, Reload, a menu,
  Close. The native view covers the body. Its frame is set only when the rect, the scale or the zoom
  changed, never per frame.
- **Overlays.** egui cannot draw over a native view. While a menu, the palette, a tooltip, a dialog or a
  drag preview overlaps the panel, the view is hidden and its last snapshot is drawn as an image in its
  place. The same during a splitter drag if the view lags.
- **Focus.** The app keeps one fact: the document has the keyboard, or a panel has. A click decides.
  `F6` and `Shift+F6` move between the document, the sidebar and the panel. "Focus Document" always
  works, so a page cannot trap the keyboard.
- **Shortcuts with focus in a panel.** App chords still reach the app: through the native menu on macOS,
  through the engine's accelerator hook on Windows, forwarded by the helper on Linux. Undo, Cut, Copy,
  Paste and Select All go to the panel's own text field, not to the document.
- **IME.** The engine's own, inside the panel. The editor's composition (ADR 0006 §6.3) ends when focus
  leaves the document, as it does for any focus loss.
- **Accessibility.** The page is real web content, so the platform's screen reader reads it through the
  engine. The header is egui and goes through AccessKit. The spike checks that both trees are reachable
  from each other; that is why a child window is the first candidate on macOS.
- **Theme and DPI.** §9. The view's scale is the window's, and the page zoom follows the app's zoom.
- **Renderers.** Checked with wgpu and with the glow fallback.

### 4. Bridge API v1

**Shape.** JSON messages. A request has `id`, `method`, `params`; an answer has `id` and `result`, or
`error` with a `code` from a closed list and a `message` in words. An event has `event` and `data`.
The page never sees the raw channel: a small script injected before the page's own defines a frozen
`window.markise` with promises and listeners. Only the main frame of the plugin's own origin can reach
the channel.

**Untrusted on arrival.** Every message is decoded against its shape with a bound on every value, as in
ADR 0023. An unknown method is `unknown_method`. A malformed message is counted against the plugin.
From host to page, data travels as a JSON argument and is never spliced into script text.

**Versions.** `api` is a major number. The page's first call, `hello`, answers
`{ api, minor, features, granted }`. Inside a major, changes only add. A feature is detected by name
(`markise.has("review.getMarks")`), not by number. A package asking for a major this build does not have
is refused at install with a clear message. Markise keeps the previous major for one deprecation period.

**Offsets are UTF-16 code units**, the units of a JS string, so `text.slice(from, to)` is what the host
means. The host converts to its byte offsets, off the UI thread, and refuses an offset inside a
surrogate pair or outside the text.

| Method | Needs | Does |
|---|---|---|
| `hello` | | versions, features, granted permissions, the panel's id, the theme |
| `document.get` | document: read | `{ id, revision, length, title, language, dirty }`. No text, no path |
| `document.getText` | document: read | `{ revision, from, to, text }` for a range, at most 1 MiB a call; with a `revision` given, `stale_revision` if the document moved on |
| `document.getSelection` | document: read | `{ revision, ranges: [{ anchor, head }], text }`; the text is capped |
| `document.applyEdits` | document: write | `{ revision, edits: [{ from, to, insert }], selectionAfter? }` → `{ revision }`. See below |
| `commands.register` | | binds a handler to a command **declared in the manifest**. Others are refused |
| `commands.setEnabled` | | greys a declared command out, with a reason shown in the palette |
| `ui.showPanel` | | shows one of the plugin's own panels |
| `events.subscribe` | as the event | turns events on. An event nobody asked for is never built |
| `storage.get`, `set`, `delete`, `keys` | storage | JSON values by key: 1 MiB a value, 5 MiB a plugin |
| `net.fetch` | network | an HTTP request made **by the host** to an allowed origin (§5), answered in chunks; can be cancelled |
| `files.pickOpen`, `files.pickSave` | files | the system's dialog. The page gets the file's name and bytes, never a path |

| Event | Needs | Carries |
|---|---|---|
| `document.changed` | document: read | `{ revision, changes: [{ from, to, inserted }] }` in units, no text. Coalesced; over 256 changes it is `{ revision, reset: true }` |
| `selection.changed` | document: read | `{ revision, ranges }`, at most 10 a second |
| `document.saved` | document: read | `{ revision }` |
| `document.opened`, `document.closed` | document: read | the active document changed: a new `id` |
| `command.invoked` | | `{ id }` of a declared command |
| `panel.visibility` | | shown or about to be hidden; the moment to store state |
| `theme.changed` | | the values of §9 |

**`applyEdits`** is the only way a plugin changes text.

- The edits are in the coordinates of `revision`, sorted, not overlapping. They become one `PatchSet`
  (ADR 0006 §2.1) and one `Bulk` transaction, **one undo step**, labelled with the plugin's name. It
  never joins another transaction. It goes through the session as any edit does, so the view, live marks,
  autosave and the dirty state follow by themselves.
- `revision` must be the document's current one, else `stale_revision` with the current number, and
  nothing is applied. The plugin reads again and decides. v1 is strict on purpose: a wrong merge would
  be silent. A `rebase: "transform"` mode, which maps the edits through the patches made since and fails
  where they touch, is reserved and is decided with the reference plugin (§15).
- All or nothing. `invalid_edits` names the first bad edit. `too_large` over 8 MiB of inserted text.
  `busy` while an IME composition or a transaction is open. `read_only` when the document cannot be edited.
- An edit is text, not a command: it cannot run a command, save, close or open anything.

**The document is the active one.** A plugin never names a file. With several windows it is the
document of the window its panel is in.

**Commands.** A declared command is listed under a **Plugins** menu as `plugin.<id>.<command>`. The
palette shows it by itself, since it flattens the menu model (PR #293). Running it opens its panel if
needed and sends `command.invoked`. A plugin sets no key binding; the user's `keyBinding` can.

**Storage** is the host's file, written off the UI thread, atomically. The web view's own storage
(cookies, local storage, databases) is not persistent and must not be relied on.

### 5. Permissions, consent and taking them back

| Permission | Values | What the consent card says |
|---|---|---|
| `document` | absent, `read`, `write` | "Read the document you have open" / "Read and change the document you have open" |
| `network` | a list of origins: `https://host[:port]`, or `loopback` | "Send and receive data: api.example.com" / "Talk to programs on this computer" |
| `storage` | `true` | "Keep its own settings on this computer" |
| `files` | `"pick"` | "Open or save a file you choose in a dialog" |
| `document.path` | `true` | "See where the document is stored on this computer" (adds `path` to `document.get`) |

- **Network origins** are exact: scheme, host and port. No wildcard host. Plain `http` is for loopback
  only. `loopback` is `127.0.0.1`, `::1` and `localhost`, any port. A redirect to an origin not on the
  list fails. A name that resolves to a loopback or private address fails unless `loopback` is granted.
- **Read plus network is the dangerous pair**: such a plugin can send a document away. The card says so
  in one extra line, in the warning colour.
- **The card** is ADR 0019's: not modal, no default button, Return accepts nothing. It names the plugin,
  its version, where it came from, its digest, its panels and commands, and each permission in words.
  An update shows what was added.
- **All at install.** v1 asks no questions later: a prompt in the middle of work teaches people to
  click yes.
- **Settings → Plugins** lists what is installed: enable or disable, a switch per granted permission,
  Remove (which asks whether to keep the plugin's data). A permission switched off makes its methods
  answer `permission_denied`; the page is told at `hello` and reloaded on a change.
- **A panel that is live shows it:** the status bar names the plugin while one of its panels is open.
- **Off switches:** the setting `plugins.enabled`, `--no-plugins` on the command line, and a plugin
  that failed three times in a session is disabled until the user turns it on again.

### 6. Security

| Threat | Answer |
|---|---|
| The page reaches the network on its own | It cannot. The view is ADR 0023's: a content rule list for everything but `markise-plugin://`, a CSP, a navigation policy, no new windows, the engine's network features off, the check in the page. Network exists only as `net.fetch`, checked in Rust against the granted list |
| The page reads files | No `file:` access at all. A scheme handler serves the plugin's own files from its installed tree by clean relative paths. User files only through a dialog |
| One plugin reaches another | Each has its own origin (`markise-plugin://<id>`), its own view, its own non-persistent data store. The handler serves a view only its own plugin's files |
| A document attacks a plugin | Document text reaches a page only as a JSON string. The host never evaluates it and never builds script from it. What the page does with it is the page's business, so the default CSP also forbids `eval`, inline script and remote script in the plugin's own pages |
| A page attacks the editor | The only way in is the bridge. Every message is bounded and decoded by hand. Edits are validated patches. No method runs a command, a shell or a path |
| A hostile package | Archive and path checks of ADR 0019. No executable bits, no links, files hashed on every load |
| Remote code | There is none: no network in the page, so no CDN script. What was consented to is what runs |
| Flooding | At most 32 requests in flight and 200 messages a second per plugin, 1 MiB a message from the page. Over that the requests fail; kept up, the plugin is stopped |
| A hung or greedy page | It runs in the engine's process, so the editor's UI thread does not wait for it: the host never makes a blocking call into a page. A page that does not answer a ping in 5 s gets a "not responding" card with Reload and Stop |
| A crashed page | The engine reports its process gone. The panel shows a card with Reload. The editor goes on |

**Unsaved edits.** A plugin holds no document state. `applyEdits` is applied whole inside one
transaction of the engine, or not at all, so a crash at any moment leaves the text, the undo history,
autosave and recovery exactly as the engine has them. What is lost is only what the user typed into the
page's own fields and the page did not store. A plugin cannot veto closing a document or quitting.

**Limits.** At most 3 live panels. A hidden panel's view is released after 2 minutes; `panel.visibility`
comes first. Memory of a page is bounded by the engine's own limit on such a process, as accepted in
ADR 0023; WebView2 can also be told to trim a hidden view.

**Accepted.** The engine's client code is in the editor's process on macOS and Windows: a bug there is
a bug in Markise's process. Code the user accepted can draw anything in its own panel, misleading
included; it is shown only there, under a header Markise draws.

### 7. Performance

- **Start-up is untouched.** No engine is loaded or linked eagerly. The spike measures start with and
  without the binding; if linking alone costs time, the engine is loaded at first use.
- **Per frame with no panel:** one comparison. Manifests are read once, off the UI thread.
- **The UI thread never waits for a page.** It only queues. Decoding, validation, the conversion of
  offsets and the encoding of answers run on a worker. A validated `PatchSet` comes back to the UI
  thread and is applied at the start of a frame, at the cost of any edit of that size.
- **Events** come from the session's deferred effects (ADR 0006 §4.4), so they are sent after a commit,
  never inside a transaction. They carry ranges, not text, and are coalesced.
- **Large documents.** `document.get` has no text. Text is read in slices of at most 1 MiB against one
  snapshot of a revision, which the host keeps while a read is going on and drops after. A plugin that
  mirrors the text keeps it current from `document.changed`. Handing a slice to the engine is a copy on
  the main thread; the spike measures it against the keystroke budget (NFR-4) at the cap.
- **Idle.** A page at rest costs the editor nothing. A hidden panel is released.

### 8. Testing

- **The dispatcher is headless.** It is a function from a message and a session to an answer, with no
  web engine and no GUI. Tests feed it JSON: every method, every refusal, permissions, stale revisions,
  one undo step, byte-exact undo and redo, mixed line endings, offsets around surrogate pairs (property
  test), a fuzz of the decoder.
- **A mock panel.** The panel is a trait: load, set frame, post, receive, crashed. `MockPanel` records
  what is posted and lets a test speak as the page. kittest drives the app with it: consent card,
  manager, palette entries, a command opening a panel, the focus rules, the crash card.
- **One smoke per engine.** A fixture plugin runs a script of bridge calls and reports through the
  bridge. ADR 0023's forbidden page runs in the panel's configuration against a listener, to show a
  visible, interactive view is as closed as the hidden one. macOS and Windows runners, and Linux under
  a virtual display, with the `full-ci` label only.
- **By hand, per release:** IME in a panel, a screen reader across document and panel, full screen, two
  displays of different scale.

### 9. Theming and accessibility of panels

- The page gets ADR 0023's values on `<html>`: `data-theme`, `color-scheme`, `lang`, the
  `--markise-*` colours and font size. Panels add `--markise-panel-background`, `--markise-border`,
  `--markise-ui-font` and `--markise-ui-font-size`.
- An optional style sheet served by the host, `markise-plugin://<id>/@markise/base.css`, gives buttons,
  fields and lists the app's look in both themes. A plugin may ignore it.
- `theme.changed` follows a switch at once, with no reload.
- The panel's title and its header's buttons are Markise's, named for a screen reader. Inside, the
  author guide asks for semantic HTML, visible focus, and no information by colour alone. A first-party
  plugin is held to it in review.

### 10. Crates

| Crate | Layer | Job |
|---|---|---|
| `markise-package` | L2 | gains a format-neutral `bundle` module: archive, paths, limits, staging, digest. The block format keeps using it |
| `markise-plugin` | L2 | manifest, validation, permissions, store records, the protocol's types and decoder |
| `markise-plugin-host` | L5 | the dispatcher: protocol to engine session, storage, `net.fetch`. No GUI, no web engine |
| `markise-webpanel` | L6 | a native web view as a panel: the trait, macOS and Windows bindings, the mock. Knows nothing of plugins |
| `markise-ui-egui` | L6 | the panel's place, focus, the Plugins menu, consent and manager |

The WebKit lockdown moves out of the helper app into a small crate that the helper and
`markise-webpanel` both use. `markise-plugin-host` sits where `markise-mcp` is planned: both are ways to
drive the engine from outside, and a method written for one should serve the other.

### 11. Distribution

1. **v1: local.** "Install Plugin…" takes a folder or a `.tar.gz`. `markise-cli plugin check` validates
   one and prints what the consent card would say; `plugin pack` makes the archive and prints its hash.
2. **First-party plugins** live in this repository under `plugins/`, go through the same install and
   consent, and are not enabled by default.
3. **Later: a registry.** A static index with id, versions, `sha256` and permissions, signed by the
   project. An update is offered, never applied silently, and one that widens permissions asks again.
   This needs its own ADR: signatures, the reserved keys of §2, review of submissions.

### 12. Block packages and plugins

They share machinery and nothing else.

| | Block package (ADR 0019) | Plugin |
|---|---|---|
| Who brings it | a document's folder, by a binding file | the user, in the app |
| What it does | says what blocks are and draws them | shows a panel and talks to the editor |
| Its code runs | in the helper, unseen, as a picture | in a panel's web view |
| Bridge | **none, and this stays so** (ADR 0023) | the bridge of §4 |
| Consent | for bytes a folder names | for bytes and permissions the user installs |
| Format | `markise-block-package/2` | `markise-plugin/1` |

Shared: the bundle code, the consent card's layout, the store's rules, the web lockdown. Separate: the
formats, the trust records and the folders. A block package cannot carry a plugin, and a plugin cannot
define a block. A document must never be able to hand code a bridge.

## 13. Plan

Each phase is one stack of small pull requests, merged bottom-up after the owner accepts a build of the
top. Estimates are agent-days of implementation with review rounds, not calendar days.

| Phase | What | PRs in the stack | Days |
|---|---|---|---|
| S0 | **Spike** (§14). Throwaway, under `spikes/adr-0029/`. Its numbers go into this ADR | 1 | 2 |
| P1 | **Package, store, consent.** Nothing runs. Bundle module out of `markise-package`; manifest and validation; `markise-cli plugin check` and `pack`; store and records; install; consent card and manager | 4 | 4.5 |
| P2 | **Bridge, headless.** Protocol and decoder; dispatcher over a session; `document.*`, `applyEdits`, events, storage; UTF-16 mapping; the mock panel | 4 | 4 |
| P3 | **macOS panel.** `markise-webpanel` with WebKit; lockdown crate shared with the helper; scheme handler; injected script; docking, overlays, focus and shortcuts; crash and not-responding cards; theme | 5 | 6 |
| P4 | **Commands.** Plugins menu, palette entries, `commands.*`, `ui.showPanel`, activation, the status bar item | 2 | 1.5 |
| P5 | **Network and files.** `net.fetch` in the host with the origin check, chunks and cancel; `files.pick*` | 2 | 2.5 |
| P6 | **Reference plugin** (§15), author guide, `markise.d.ts`, user docs, acceptance | 3 | 4 |
| P7 | **Windows.** WebView2 panel, lockdown and smoke | 3 | 5 |
| P8 | **Linux.** Panel window in the WebKitGTK helper; shares the helper with issue #178 phase 7 | 3 | 6 |
| P9 | **Registry.** Own ADR first; index, signatures, updates | 3 | 4 |

macOS, usable with the reference plugin: S0 to P6, about 24.5 days. Windows and Linux add about 11.
The registry adds about 4. P1 and P2 do not depend on the spike's outcome and can run beside it. P7 and
P8 can follow P3 in any order. Whatever a phase puts off goes to the limitations list and a tracked task.

## 14. The first spike

Two days, macOS first. A throwaway eframe window of this repository's versions (eframe 0.37, winit
0.30, wgpu, then glow) with a right panel holding a `WKWebView`, a one-method bridge and a fixture page.
It tries the view both as a child window and as a subview. No product code changes.

Go, if all of these hold on macOS:

1. The view follows the panel's place through window resize, a splitter drag, zoom, full screen and a
   move between displays of different scale, with at worst one frame of lag covered by the snapshot.
2. Focus goes into the panel and back by click and by key. Typing in the panel works with an IME and
   dead keys. The app's chords work from inside the panel; Undo and Paste act on the panel's field.
3. Keystroke p99 in the 10 MB document stays under 16 ms and within the noise of the baseline, with a
   panel open whose page spins and floods the bridge.
4. A 1 MiB slice handed to the page costs under 2 ms on the UI thread.
5. With an idle page the editor asks for no frames and uses no CPU. Closing the panel ends the page's
   process within 2 s.
6. Killing the page's process leaves the editor running, and Reload works.
7. A screen reader reaches the document and the page, in both directions.
8. ADR 0023's forbidden page shows nothing leaving a visible, clickable view.
9. Start-up time moves by less than 5 ms with the binding linked, or the engine can be loaded lazily.
10. All of it on wgpu and on glow.

No-go on 3, 6, 8 or 9 means the fallback: option B, the panel as a window of the helper, with one more
day to try it. A failure of 1, 2 or 7 in one variant (subview or child window) but not the other picks
the variant. A failure in both goes to the owner with the numbers.

On CI, from a manual workflow only: the same fixture builds and runs on a Windows runner (WebView2) and
on Linux under a virtual display (WebKitGTK in a separate process), opens a view, makes one bridge round
trip and exits. That proves the toolchains, the runtimes on the runners and the round trip. It proves
nothing about docking, focus or IME there; those wait for P7 and P8 and a person at the machine.

## 15. The reference plugin: "Review with AI"

The workflow of ADR 0012 in one panel: the user comments on passages, an external agent answers, the
user accepts or rejects.

1. The command "Review with AI: Send Comments" opens the panel. It reads the text and the marks, and
   lists the comments that have no reply yet.
2. It sends the text and those comments to an agent running on this computer, at an address the user
   set in the panel, through `net.fetch` on `loopback`. The answer streams back.
3. The agent's answer is a list: a reply to a comment, and optionally a suggestion for its passage.
4. The plugin turns that into edits: `{>>@ai: reply<<}` after the comment, `{~~old~>new~~}` over the
   passage. It applies them in **one** `applyEdits`, so one Undo removes the whole round.
5. The user accepts or rejects with the native review commands. The panel needs none of its own.
6. On `document.saved`, or on the button, the next round starts.

What it needs from the bridge:

| Need | From |
|---|---|
| The text at a known revision, in slices | `document.get`, `document.getText` |
| The marks exactly as Markise parses them (precedence against code spans, tables, escapes) | **`review.getMarks`**: `[{ kind, from, to, text, old?, new?, attachedTo? }]`, read-only, under `document: read`, answered from `markise_doc::review`. A second parser in JS would disagree with the editor sooner or later. This is the one method v1 adds for this plugin |
| One undo step for a round | `document.applyEdits` |
| The user typing while the agent thinks | `stale_revision`, then read again and find the comments by their text. If that proves too weak in use, `rebase: "transform"` (§4) is built in this phase |
| To know when to go again | `document.changed`, `document.saved` |
| A local agent, long answers, cancel | `net.fetch` with `loopback`, chunks, a time limit of minutes, cancel |
| The agent's address, the author's name | `storage` |
| A command in the palette, its panel | the manifest, `commands.register`, `ui.showPanel` |
| Optionally, the file's place for an agent that knows the project | `document.path` |

Not needed: files, a remote origin, anything running in the background. The agent side is a small
example server in the plugin's folder, outside the package. Issue #171's example, a search panel talking
to a local tool over HTTP, needs the same set minus `write`.

## 16. Decisions of the owner (2026-12-24)

The owner answered the open questions as recommended.

1. **A web view in the editor's process, for plugin panels only** (§3): accepted, if the spike (§14)
   passes. The page's code still runs in the engine's own process. This is an exception to ADR 0023,
   which now says so; blocks stay in the helper, with no bridge.
2. **Linux v1: the panel as a separate window** of the helper process, kept above the editor's window.
   Accepted.
3. **No network in the page at all.** Only `net.fetch`, made by the host, to the granted origins
   (§5). No remote scripts, frames or sockets in a page. Accepted.
4. **"Review with AI" talks to a local agent on loopback.** Running local commands stays out of v1.
   Enough for v1. Whether this plugin and the planned MCP server share one set of methods is decided
   when `markise-plugin-host` is built (§10 already places them side by side).
5. **No secrets in v1.** No keychain-backed storage; v1 targets local agents only.
6. **Plugins read only the active document in v1.** Reading a folder waits for a real plugin that
   needs it.
7. **Shipping:** plugins are behind an experimental setting in the first release, and first-party
   plugins live in this repository (`plugins/`, §11).

## Alternatives

- **Rhai or WASM plugins.** Dropped by the owner (2026-11-04): no UI toolkit for authors, and a far
  larger API to promise.
- **Running another app's plugins.** Their API is the app.
- **Pictures of a page with forwarded input.** No IME, no accessibility, too slow.
- **`wry` for everything.** §3, reason 4.
- **Network from the page by a CSP allowlist.** Each engine would need its own proof that nothing else
  gets out, cross-origin rules would break calls to local tools, and ADR 0023's "nothing leaves" test
  could no longer be the test. One checked function in Rust is smaller.
- **Questions at the moment of use.** They teach people to click yes. All at install, with switches after.
- **Commands registered only at run time.** The palette would have to start every plugin to list them.
- **Byte offsets in the bridge.** Every plugin would convert, and get it wrong around emoji.

## Consequences

- Markise gains a second kind of package and a second trust record, on shared code.
- The bridge is a public promise from its first release. It grows only by named features.
- The editor's process hosts the system web engine's client on macOS and Windows, loaded on first use.
- Plugins need macOS 14, the WebView2 runtime, or WebKitGTK. Without them everything else works.
- `markise-plugin-host` gives the planned MCP server a dispatcher to share.
