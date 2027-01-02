# Renderer hosting

The `/document/` shell boots and hot-swaps client modules through
[`WebModuleGraph`](../../../crates/rsi/web-assets/README.md) (`rsi-web-assets-api`
v5) using the non-executing JSON manifest injected into
`<script id="rsi-web-boot" type="application/json">` on initial load and live
leased `web-assets/observe-modules/1` / `web-assets/commit-modules/1` offers
over `/api/v2/mux` thereafter.
The root workbench uses the same graph from its
[authenticated bootstrap](runtime.md), including the device login response.

Only `HostProfileDocument`-enabled `web_module` exports enter the leased module
graph under immutable `/document/modules/<module_digest>/<package>/<file>` URLs
(`abi: "rsi-esm-v1"`). Module IDs must be unique
within a boot or replacement manifest. The loader checks every ID and module
digest before loading a stylesheet or activating a candidate module.
`GovernedModuleLoader` serializes `applyBootManifest` transitions in a FIFO queue, preserves already
mounted modules whose `abi` and content `module_digest` are unchanged across
generation revisions, and tags each candidate module activation with a fresh
`pluginGenerationId` and converged typed `ScopedPluginClientContext` facade
(`pluginId`, `pluginGenerationId`, `signal`, `slots`, `sessions`, `panels`,
`hostRpc` over `/api/v2/mux`, with automatic subscription and RPC cancellation
on generation disposal) so any `register-then-throw` failure rolls back partial
`SlotRegistry` contributions (`slots.discardGeneration`) and candidate
`<link rel="stylesheet">` tags before sending `commit-modules(accept: false)`.
Trusted workbench modules can navigate without changing the active Session.
`settingsNavigation.open({section})` opens a [Settings section](presentation.md).
`pluginNavigation.openList()`, `openItem(id)`, `openSection(sectionId, entryId)`
and `openBundle(packageName)` open the installed list, a built-in, a contributed
page or a selected package's settings. A missing destination leaves the
corresponding list available. Navigation reuses the panel and its catalog.
An unloaded editor or package cannot apply a retired request.
`deviceInfo.getClientInfo()` reads the browser's platform, browser name and
version, OS version and form factor on demand where available. These
descriptions have no identity or authority. The service makes no request
and keeps no record.

`schemaForm.mount(host, {schema, value, onChange})` renders a labelled
`SchemaForm` fieldset and returns its disposer. The root is an object with
nested object properties, strings, string choices, booleans, numbers or
integers. Paths have at most four components. A schema can describe at most
64 controls. Unsupported types, deeper paths, excess controls and references
are rejected before placement. There is no external schema resolution.
Titles, descriptions and choices are text. Each committed valid change calls
`onChange(path, value)` with a property path and a scalar, or `undefined` for
an empty optional number. Required fields, bounds and string lengths use
the control's validity feedback. An integer field accepts only whole
numbers within the bounds, including when a bound is fractional.
A form has no storage or RPC authority. Its owner saves through the
applicable Host contract. Disposal removes the form and deactivates its
callbacks. Aborting a generation also stops changes immediately, including
those dispatched by a module's abort listeners before disposal finishes.

Retiring a module invalidates all four services and releases its mounted
forms. None of them is available to a `sandbox_esm` frame.
Overriding `rightbar` or `rightbar.session` never intercepts native turn
execution or approval cards; if an overlay unmounts or crashes mid-turn, its
mount `AbortSignal` aborts immediately, keyboard focus recovers to a valid
workbench control (even after plugin DOM detachment), and the native right
inspector remounts losslessly from live controller state.
`SlotRegistry` keys contributions by `(pluginGenerationId, contributionId)`.
Registering the same key replaces its previous contribution. Each disposer
owns only its registration or mount. Calling it again leaves a replacement
intact. The registry tracks `activeSessionId` from the workbench store across
initial load, session creation, workspace switches, forks, and manual selection
so stale action callbacks become inert immediately on unmount or session change.
Visible outlets under one declaration share registration notifications and,
for Session controls, Session changes. Their mounts and actions are distinct.
A disposed slot or factory mount leaves no host, props or callbacks in
the shared subscription. Hiding the last outlet releases its subscriptions.
Retiring a peer during notification cannot clear a host another owner
has already reused. A hidden control has already released its host.
Later disposal leaves that host alone.

Mounted factories follow the current definition and its Session scope.
A replacement or unload retires its controls and callbacks immediately.
The workbench provides defaults for names without an active plugin definition.
For live inputs the factory props callback can reject a failing override at
that occurrence. The default reads the latest value. Peer occurrences stay
mounted and a new registration can take over. An expired reject is inert.
An occurrence with a stable owner can provide `focusOnRemoval` alongside
`localSlots` and `instanceId` in the mount options. When the new
presentation retains the original focused control, focus stays there.
If it removes that control the owner chooses the fallback. Replacing a
focused reasoning renderer returns focus to the disclosure summary.
The caller owns the visibility of the factory host, including across replacement.
Installing defaults does not overwrite an active definition. On unload the
default renders again if available. Cleanup runs before the next mount,
including when a renderer changes its own definition. When an owner
supplies `releaseContent`, it releases the child it placed even if the
factory did not return a disposer. An owner can also supply
`requiredContent` to keep a mandatory child in the factory host. If a
renderer omits that child, the owner appends the same node before focus
recovery. Occurrences of the
same factory share change notifications. The last removal releases them.

Each slot exposes an ordered snapshot and notifies its subscribers when its
entries change. Registration looks up the current entry by generation and
ID. Entries append in order or use binary search for earlier positions. A
move publishes both affected snapshots before notifying either outlet.
Discarding a generation releases its identities before subscribers run.
A separate ID table is needed only once a generation contributes multiple
items. Until then removal touches just its own slot. A composer contribution keeps its mounted controls,
draft and focus while peers change within the same Session.

## Reactive kernel, slot semantics, and reusable component factories

`apps/web/src/kernel/store.ts` provides a flat, zero-React reactive kernel
alongside `Store<S>`:
- `Signal<T>` (`createSignal`): mutable atomic value deduplicated with
  `Object.is` and tagged with a monotonic `version`.
- `Computed<T>` (`createComputed`): pull-memoized derived value recomputed only
  when an upstream signal version advances and notifying subscribers only on
  value change.
- `selectStore`: selector-scoped `ReadableStore<V>` view over a `Store<S>` so
  fine-grained DOM bindings update only when their selected slice changes.
- `MountScope` (`createMountScope`): flat LIFO disposer bag supporting child
  scopes, `bind()` store-slice subscriptions, and error-isolated idempotent
  disposal.

`apps/web/src/kernel/slot-catalog.ts` and `apps/web/src/kernel/slots.ts` define
and enforce the complete client composition contract:
- The catalog declares the supported slots, their scope and inline placement, and
  reusable component factories. Within a plugin generation the registration
  ID identifies one contribution. Registering it in a different slot moves
  it. Use distinct IDs for simultaneous contributions.
- Native contributions mount in the Session composer toolbar, the
  Session inspector tabs or the root Settings navigation. Each native
  catalog entry must have a workbench outlet.
- The Session panel's keyed activity-item outlets
  use the activity identity as their key. Status and actions render inline.
  Both receive the item identity and current status. Actions also receive
  `dismissOverlay` for closing a floating panel after navigation. Details
  and content receive the item identity during expansion. All four share
  the active Session's contribution lifetime.
- Brand marks and names in the sidebar and welcome text, the Settings
  heading and its close caption use inline hosts inside their text
  containers. Sidebar panel-list and session-row trailing actions also
  render inline.
- The `sidebar.panel.icon` and `sidebar.panel.trailing` factories select
  non-interactive inline contributions for the matching launcher `id`
  (`plugins`, `tasks` or a plugin panel ID). `sidebar.panellist` receives `size` (16 in rows,
  18 on the rail) and `active`. The launcher supplies its reusable icon
  as the factory’s `fallback` node.
  `sidebar.panellist.trailing` receives `wide` and `active` and describes
  the launcher. Both default panel factories restore the host's original
  visibility on release, including after an empty trailing list.
  Unpinned rows mount only while More is open.
- `sidebar.toggle.badge` describes the expand button on the collapsed
  rail. Keep it short and non-interactive. `sidebar.session.action`
  wraps the live New Session button in the sidebar, receives `wide` and
  releases its layers when the drawer closes. A desktop title bar then
  reuses the native action without sidebar layers.
- The single root slot `sidebar.workspaces` owns the directory area or its
  rail entry. It receives `wide` and `expandSidebar()`. Only a mounted
  entry can expand the rail. A replacement suspends native directory
  updates, row providers and header actions. Search suspends either
  renderer. Closing search or unloading a replacement restores the latest
  directory in one pass. If the search opener was replaced, focus moves
  to the restored directory's first available control. A hidden drawer
  holds neither renderer. The flat list saves its visible anchor and
  releases its virtual rows and observers when hidden.
- `sidebar.session.row.leading` and `sidebar.session.row.trailing` render
  inline marks for published Sessions. Both receive only `sessionId`.
  Rows needing attention and archived rows omit the leading mark.
  `sidebar.workspaces.session.row.action` renders independent controls
  beside the Session button and also receives the saved `displayTitle`
  or an empty string. Removing a focused control restores row focus.
  These root contributions never select or bind the Session. Removal,
  hiding or folding the directory, switching lists and recycling a
  virtual row retire the affected actions.
  A visible directory reads each position once per registration change.
  All rows, including newly visible or recycled rows, use that snapshot.
  Empty positions have no per-row hosts. Hiding the directory releases
  its registry subscriptions. If a mount hides the directory or retires
  its provider, later rows skip that work.
- Right-click, the context menu key and Shift+F10 on a published Session
  act on that row without selecting it. Pin and Archive stay directly
  available where supported. The menu offers Rename, Copy Session ID,
  Fork for registered workspaces, Open in for local apps and Unarchive on
  archived rows. `contextMenu.icon` uses the action ID prefixed by
  `workspace.` (for example `workspace.fork` or `workspace.archive`). It receives
  `icon: {key}` and falls back to the corresponding native glyph.
- `contextMenu.content` with key `session` receives
  `target: {kind:"session", value:{sessionId, displayTitle}}` and
  `dismiss()`. The default provider renders `sidebar.workspaces.session.menu.item`
  in order, passing the value fields and `dismiss()` to each contribution.
  Use named, focusable menu item buttons. Only a live contribution can
  dismiss its menu. Hiding or recycling its row, changing its title or
  pin state, or changing Archive availability closes the menu.
  Each saved row has a `contextMenu.button` beside the title. This
  root factory receives `target`, an accessible `label`, `size:"row"` and
  `toggle(button)`. The button announces a menu and its expanded state.
- The right sidebar Start tab uses the `sidebar.right.tab.guide` chain. Its
  default contains the workspace tool cards and `sidebar.right.tab.guide.actions`.
  Both guide and actions receive `entries` (tab ID, full title and selection as
  `tabId`, `title`, `selected`), `open(tabId)` and `dismiss()`. `open` accepts
  a listed ID and invokes its tab choice. Each `sidebar.right.tab.guide.entry`
  uses the tab title slot's key, gets the three fields and has an `open()`
  bound to that tab. Closing or leaving Start retires its guide contributions.
- Right-click, Shift+F10 and the context menu key on an inspector tab
  target that tab in the current Session. `contextMenu.content` with
  key `tab` gets `target: {kind:"tab", value:{sessionId, tab}}` and
  `dismiss()`. The tab is a snapshot of `tabId`, full `title` and
  `selected`. The default content presents
  `sidebar.right.tab.menu.item` in order, with `tab` and `dismiss()`.
  Use named menu item buttons. No Browser URL or tab control object is
  supplied. A title change, tab removal, pane replacement or Session
  change closes the affected menu and retires its callbacks.
- The root slot `workspace.toast` uses `archived` and
  `stoppedAndArchived` for the two successful Session archive paths.
  Both pass `kind`, `sessionId`, a localized `message`, `undo()` and
  `dismissToast()`. The default entry hands the presentation to the
  `workspace.toast.content` root factory. Its buttons let the user undo
  or dismiss the notice. Undo returns a promise and reports a failure
  for display in the notice. It targets the original Session once per
  attempt. Search, dismissal, replacement or shutdown releases the
  occurrence. A retired renderer cannot act and a late restore cannot
  dismiss a later notice. Closing the notice does not cancel a submitted
  restore.
- `sidebar.session.row.hover` receives only `sessionId` for the published
  row being previewed. When this root list has providers, one tooltip
  combines the displayed title, available directory and their noninteractive
  details. Open after 800 ms of pointer dwell or on keyboard focus. Ignore
  touch, drags and drafts. Escape, activation, leaving the row and card,
  scrolling, recycling, hiding the list or unloading the provider ends
  the preview. Opening it never reads or selects a conversation.
- `conversation.chat.aside` supplies the open Chat panel in its current
  `presentation` (docked or overlay). Its `dismissOverlay` only dismisses
  the occurrence that supplied it. The toggle and width reservation remain
  with the workbench. A replacement retires the built-in body, including
  its details controls, probes and extension rows. A failed renderer falls
  back to the built-in body. Closing, switching views and switching Sessions
  release the outgoing body. A focused control returns to the panel toggle
  when its renderer is removed. Keep the keyboard focus outline visible
  even at the bottom of the scrollable panel.
- In each long sibling list `conversation.session.panel.fold` renders
  the contents of its Show all or Show fewer button from `label` and
  `expanded`. The owner keeps the button, accessible name, expansion state
  and keyboard action. The contents can be replaced independently without
  recreating the rows. Leave the button free of nested controls.
- An open subagent disclosure mounts the root
  `conversation.session.panel.details` factory with its Session identity
  as `title`. The built-in view displays that ID as code.
  `conversation.session.panel.activity.item.details` and
  `conversation.session.panel.activity.item.content` are keyed by
  `subagents` and receive the row's `itemId`. All three release on collapse.
  Replacement of focused details returns focus to the summary.
- The closed Chat panel toggle can show the inline
  `conversation.session.panel.activity.icon` keyed by `subagents` while
  the last observed subtree has running or waiting Agents. Keep the
  native glyph when no renderer succeeds. The activity count has a
  localized description on the button. Closing the panel keeps this
  indicator without initiating activity reads. Keep the count inside the
  viewport on touch screens. Removing the icon leaves
  keyboard focus on the toggle. Idle Agents and a different Session do
  not keep the old indicator.
- An open inspector first offers its content to `rightbar` at root
  scope, then to `rightbar.session` for the active Session. Each
  receives `tabId`, the current `width` and `viewportWidth` as getters,
  `close()` and `unavailable()`. The last yields to the next presenter
  for this opening. The shell retains the close button and layout.
  An active presenter replaces both panes and the strip. It releases
  their UI subscriptions without stopping an existing job. Native
  shortcuts reach their controls directly. Changing Session or closing
  the inspector releases both choices.
- `sidebar.right.pane.tab` may present the selected inspector body under
  the same key as its title. Props supply the occurrence `tabId` and
  `showNative()` to release this presentation for the current opening.
  Replacement removes the native body and its subscriptions. A covered
  terminal does not start a shell. Files, running job and comparison
  shortcuts that target native controls open the native view directly.
  Switching to a native view releases only the destination pane's
  presenter. Keyboard activation of `showNative()` returns focus to the
  selected tab of that pane.
  A comparison hidden by a presenter starts no reads before the user
  reveals it. The header and secondary pane stay independent. A failed
  contribution yields to the next renderer or the built-in body.
- `sidebar.right.pane.tab.title` presents inline, noninteractive content
  inside an inspector tab. Its key is the built-in tab name, `browser`
  or the full plugin dock key. The renderer receives `tabId` (including
  the occurrence for Browser), `title` and `selected`. The native button
  owns focus, keyboard activation, the tooltip and the accessible name.
  A title change updates just that occurrence. Selection refreshes
  the previous and next titles in the same tab strip. Closing the pane,
  changing Session or removing the tab releases its renderer.
- `deliverables.file.actions` attaches to each visible file in the
  current Session's Chat reply. `deliverables.review.file.actions`
  attaches to the selected file of a ready comparison. Each receives the
  display `name`, workspace-relative `path` (null for non-UTF-8) and
  `preview()`. Preview opens the current workspace file through Files,
  using the original byte path for a delivery. A removed file can be
  absent in the workspace. Neither action accepts a replacement path.
  Empty command lists occupy no row. Late registration or withdrawal
  keeps the native cards, expansion and comparison intact. Removing a
  focused command returns focus to its card or the selected tab.
  Folding, leaving Chat, recycling a row, changing comparison or closing
  the corresponding pane retires the affected actions.
- After a successful child history read, `sidebar.chat.conversation`
  presents the read-only list. Its fallback uses `conversation.content`.
  Both receive `childSessionId` and `placeHistory(element)` to place the
  one native list within the presentation. Authorization, paging, status
  and Refresh stay with the target view. The renderer has no write or paging
  capability. Replacement reuses the same list and conceals revealed
  ranges. Failed refresh and closure retire the presentation.
- The Session panel owns two Session lists, `conversation.session.panel.environment.row`
  and `conversation.session.panel.section`. Both receive `presentation`
  (`docked` or `overlay`) and `dismissOverlay`, which only closes the overlay
  that supplied it. Sections use the registration title and render
  `conversation.session.panel.section.actions` keyed by section ID. Keep
  siblings mounted across list edits and panel reordering. The native owner
  supplies the move controls. Closing the panel, changing its
  presentation or switching Sessions retires the current mounts.
- `conversation.header` supplies the conversation header even in a private
  draft. While it is selected, `conversation.session.header` has no mount.
  Otherwise a published Session can replace the native title, actions and
  view controls. Its `hideChrome` prop follows the blank home. Both headers
  leave the compact drawer opener available. The Session replacement
  also keeps the resident leading controls. Keep the keyboard focus ring
  inside the visible scroll area. A failed render falls back to
  the next header. Retiring a focused header restores keyboard access.
- `conversation.header.leading` precedes the conversation title and
  remains available to private drafts. A Session can supply
  `conversation.session.header.utilities` after its panel toggle and a
  single `conversation.session.header.corner` at the far end.
  Use compact actions with 44 pixel touch targets here and on the input card.
  On narrow surfaces these actions may wrap to keep the Session title visible.
  On removal, focused actions return focus to More conversation actions.
- The Session factory `conversation.approval.card` wraps an outstanding
  request with `requestKey`, `callId`, `ownerSessionId` and
  `placeContent(host)`. It may position the owner's live card. Without
  placement the original card stays in the interaction list. The Host
  review, exact request identity and decision controls stay together and
  cannot be replaced by a second decision callback. A changed request
  retires the previous placement, even with the same call ID.
- `conversation.approval.detail` supplies supplemental detail for a
  prepared tool call. Its `callId` is the Host approval request ID and
  `ownerSessionId` identifies the Session that owns the request. A child
  Session can own a request answered from the current conversation.
- `conversation.plan-review.actions` follows the plan and precedes the
  feedback field. Props supply the same opaque `requestKey` as the current
  interaction and a `review` containing the question ID (`id`) and displayed
  plan text (`plan`). Supplemental controls have no approval, denial or
  reply callbacks. They release their actions on replacement or removal.
  A focused supplemental control returns focus to the card when removed.
- `conversation.composer` selects a temporary Session replacement for the
  input dock and bar. Its props include `sessionId`, a `session` snapshot
  with `sessionId`, `running` and `blank`, and the first pending interaction
  when present. This descriptor supplies `key`, `sessionId` and `kind`
  (`approval`, `plan-review` or `question`) in the order shown by the native
  cards. The opaque key changes when the first card is replaced, including
  a revision under the same request ID. Neither the review binding nor the
  arguments enter these props. The Session is the one showing the card.
  The cards and their decision controls remain outside the replacement.
- `conversation.composer.bar` replaces the input bar below the dock in
  the main conversation, including private drafts. It receives
  `occurrence: "main"` and `variant` (`hero` or `composer`). A `hero` without a
  registered workspace also receives `disabled`, a localized `placeholder`
  and `onRequestWorkspace()`. Only the current visible bar can open the
  same choices as the workspace button. Removing a workspace registration
  leaves the bar enabled in an existing, nonempty Session.
  A private draft in an existing workspace is editable before publication.
  Each replacement should offer a labeled keyboard target. Buttons have a
  minimum 44 pixel target on coarse pointers. Taking over
  preserves the native editor and its selection, closes floating controls
  and suspends native submission, file picking, paste and drop. Focus
  follows the active editor if it was inside the replaced controls.
- `conversation.input.placeholder` selects inline guidance by `sessionId`
  for an empty, connected Session editor. The contenteditable textbox
  uses the selected synchronous text as its accessible placeholder and
  description, keeping the [field name](presentation.md) stable.
  Return short noninteractive text. Declining, throwing or leaving it
  empty restores the localized default. A nonempty draft, a command
  claim, an attached file or native composition retires this contribution.
  A private draft keeps its own guidance.
- `conversation.input.activity` places a compact Session control after
  the model picker. Call `onActiveChange(true)` to use the available
  toolbar width and `onActiveChange(false)` to collapse. Provide an
  accessible way to collapse the control. Expansion closes the launcher,
  picker menus and any open breakdown from the composer readings. It
  hides both groups of tools and the context meter. If the breakdown held
  focus, return focus to the editor. The draft, Send and Stop remain
  available. A change of Session, connection state (`locked`) or winning
  control retires its callbacks and resets the width.
- `conversation.input.model` and `conversation.input.permission` replace
  the corresponding Session picker. Both receive `locked` while the Host
  is disconnected. A missing model leaves the model selector available.
  The extension supplies its own action. Rendering a control grants no
  authority to change models or permissions. During replacement the
  original popover, nested contributions, confirmation and built-in
  launcher entry retire together. A pending permission save still settles.
  Returning to a private draft restores the built-in pickers.
- `conversation.input.reference.icon` provides a decorative inline icon
  keyed by `file`, `directory`, `skill` or `session`. Its props identify the
  source and visible label. The owner keeps text, removal, focus and
  submission. A missing renderer leaves the native icon in place.
- `conversation.input.attachments` owns the attachment row for a draft
  with or without a Session. Its read-only `attachments` are ordered
  upload receipts with `id`, `name` and `bytes`. Call
  `onRemoveAttachment(index)` for one occurrence, since two files can
  share an ID and a name. `onAddFiles(files)` takes browser files through
  the existing upload flow. The `uploading` count is the number of uploads
  still in flight. Draft and media changes replace the action set. The
  owner keeps Send disabled until all uploads succeed or are removed and
  releases built-in image controls during a takeover. The draft retains its
  files. During a takeover, the replacement and the native failure controls
  occupy separate rows. The extension never needs the source File to retry.
  A receipt updates its own card without changing the layout mode of the row.
- `conversation.input.left` and `conversation.input.right` add compact
  Session controls after permissions and before model selection respectively.
  `conversation.input.overlay` anchors Session content to the top of the
  input card without occupying a row. Removing a focused action returns
  focus to the prompt. Contributed controls, including those in
  `conversation.composer.toolbar`, are independent of draft submission.
- `conversation.session.header.lineage` can put a control beside the
  current Session title. It receives `lineageSessionId` and `displayTitle`.
  Keep the title available for rename. There is no ancestor callback
  for the current Session. An updated title retires the old rendering.
- `main.conversation` owns the reading area even for a private draft.
  Its fallback offers `conversation.session` to the active Session, with
  no forced view in the main pane. Both precede the Session view tabs.
  The workbench keeps navigation, errors, pending decisions and the
  current input available outside that area. Only the selected extension
  mounts. The native list keeps the visible rows and scroll position for
  the same Session and skips hidden updates. On return it reconciles the
  current history. Switching panels, changing Sessions and
  retiring a generation release the affected renderers. When a focused
  surface retires, move focus into its replacement. Use 44 pixel touch
  targets for its buttons.
- Opening a reasoning disclosure in native Chat mounts
  `conversation.chat.reasoning.body` for that Session. The outer disclosure
  owns the localized summary and expanded state. Its default body mounts
  the root `conversation.chat.reasoning.content` factory, which also works
  with just `text` outside a Session. The body provides `rawText`. Both
  renderers read `text` and `running` and may subscribe to corrections and
  settlement with `subscribe(listener)`. Read the properties again when
  notified. They expire on replacement, collapse, row eviction or leaving
  Chat. The default content renders safe Markdown with code copy. Standard
  buttons in the body retain a minimum 44 px touch target.
- `conversation.chat.turnTail` adds controls to the end of a finished
  Session turn. Its `turn` gives the stable `id` and the one-based
  `number` used by the Turn outline, including earlier pages.
  `seq` identifies the final recorded answer or, when no answer was
  produced, the last displayed fact. `openFile(path)` accepts workspace
  relative text paths and opens the Files reader while the turn is mounted.
  Actions share the closing reply or use one standalone row after the turn.
  Both layouts keep the 44 px minimum touch target for standard buttons.
  Inherited history, imports and a running turn do not expose this site.
- For a current Session user message, native Chat offers
  `conversation.chat.user.content` with original `text` and `interactive`.
  The default separates leading quotes and body and uses
  `conversation.user.text` once per part with the same props. These trusted
  in-document factories must preserve credential masking. Each
  `conversation.user.text.node` renderer receives only its own `kind` and
  display `text`. Key `text` paints a plain run and key `secret` paints
  the masked value. Native reveal controls manage the original independently.
  Copy and attachments stay with the row. Leaving native Chat or evicting
  a row retires its renderers and conceals revealed values. Imports,
  inherited messages and Trajectory use the native text renderer.
- A confirmed composer command in native Chat can mount
  `conversation.chat.commandview` under its name without the slash.
  `node` contains only the command `id`, `name` and Host `outcome`
  (`draft_changed` with `revision` or `committed` with `control_seq`).
  The `team` and `plan` keys can replace the corresponding native mode
  confirmation at the end of the Chat transcript. The renderer never needs
  the submitted task or plan contents.
  `dismiss()` releases that presentation. Only a matching receipt can
  recover a lost response. Arguments, request IDs and digests stay private.
- In the current native Chat, `conversation.chat.node` may present the
  primary body at key `user` or `assistant-step`. A trusted renderer reads
  `kind`, the current `entry` and display `text`, with
  `subscribe(listener)` for streamed changes. The same masking and safe
  Markdown rules apply as for the whole flow. The workbench retains
  reasoning, images attached by the user, outcome and row actions. While
  the renderer owns a body, native text rendering and inline extensions
  are suspended. Removal or a failed update resumes the latest source.
  When the removed control had focus, return to Copy message for that
  message, including a final answer whose actions follow a tool or card.
  Without that action in view, focus the transcript without scrolling.
  Standard action buttons retain the 44 px minimum touch size.
  Leaving Chat or unmounting the row revokes reads and subscriptions.
  Imported, inherited and abbreviated records retain native presentation.
- `conversation.chat.text-interaction` handles a current native Chat
  selection (key `selection`) or an explicitly claimed context menu
  (key `contextmenu`) over message content. The renderer reads
  `trigger`, calls `readText()` for the still selected text or null, and
  may `clearSelection()` or `dismiss()`. A stale action cannot read or
  clear a newer selection. Esc, scrolling, outside activation, leaving
  Chat or changing Sessions closes the action. Quote text is the native
  selection fallback. Unclaimed context menus stay with the browser.
- In native Chat, `conversation.chat.markdown.fence` wraps the source of
  each nonempty assistant code block, including blocks in quotes and
  lists. Empty blocks keep the native controls while the language header
  can still change. The key is the lower-case language token (default
  `text`). Layers can call `renderChildren` to retain the literal block.
  They read `lang`, current `code` and `streaming`, and return the cleanup
  from `subscribe(listener)` for changes during an unfinished reply.
  Only a growing final block is streaming. Leaving a quote or list ends
  its block. Appending text to an apparent closing marker can make it code
  again, which updates the same layer. A settled reply takes no new
  subscriptions. A listener failure restores that block's native code
  through further appends. The native bar always copies the original code
  and remains available when a layer replaces the body. Fences remain
  eligible on the first formatted reply, including one that settles before
  the Markdown parser loads. Emptying a block, correcting a reply,
  unmounting or changing views revokes the old source. Copy and standard
  layer buttons are at least 44 px on touch. Tabbing into a layer keeps
  its focused control and focus ring visible below the sticky code bar.
- `permission.confirmation.content` is a root slot keyed by the selected
  preset. It receives `preset` and `scope` for additional explanatory
  content. The dialog owner retains acknowledgment,
  dismissal and the decision. Opening model settings retires the confirmation.
- `tool.call.annotation` is an inline Session list beside the built-in review
  shield in a mounted atomic or program header. It receives the owning
  `turnId`, `effectId` and Tool `name`. The seat is outside the disclosure
  button and retires with the row. A Program annotation stays mounted
  across label and result changes for the same call. A decoration never
  grants approval.
- An open, mounted Tool result in the native transcript offers
  `tool.call.toolview` keyed by the recorded Tool name. Its default
  presents `tool.call.images` for image content with `images` in
  recorded order and `align: "start"`. The renderer receives Media
  references, with no authority to resolve an ID to bytes. The recorded
  dimensions, MIME type and byte count remain visible with any gallery.
  Nested calls use the same keyed outlet. The running disclosure and its
  live command preview are native. Only a result can mount a result outlet.
  Tool summaries mount synchronously with their rows in Chat and Trajectory
  and have a minimum 44 px touch target. Opening a mounted row adds its output
  container. Closing the result or hiding the native transcript releases the
  output and its children. Replacing a Tool view releases its children.
  Removing the override restores the default.
- For a successfully loaded, standalone Markdown image in an assistant
  reply, `conversation.chat.message.images` receives one inline group
  at its source position with `align: "start"`, `images` and a scoped
  `openImage(0)` action. Its `name` is the alt text and `src` is the
  resolved image URL. A renderer may use the native action without
  reloading the thumbnail. Its standard buttons have a 44 px touch target.
  Removing it restores the original image and focus. Native lazy loading, URL filtering, no-referrer policy, linked
  images and failure labels stay with Markdown. A replaced token,
  unmounted row, view or Session change retires the action.
- Sent image previews in native Chat use `conversation.chat.user.images`
  above the bubble. An expanded Trajectory record uses
  `conversation.trajectory.images`. Each gallery receives the available
  browser-local `images` in submission order with their `name` and `src`,
  `align` and a scoped `openImage(index)` action. Equal files keep
  separate positions. Both sites use the root factory
  `conversation.images.content` by default. The parent owns its lifetime
  and passes the same presentation props. Publication IDs without a local preview remain
  text. The gallery is independent of text presentation and does not read
  files or publish bytes. Collapse, unmount, replacement or a Session
  change releases the current renderer and revokes its action. Losing a
  [local preview](persistence.md) releases its gallery. Any remaining
  images get a new renderer and action with their updated indices.
- Native Chat appends `conversation.chat.user-actions` and
  `conversation.chat.assistant-actions` to the respective action rows,
  alongside copy. Their `messageId` is the stable entry ID in the current
  Session. Only recorded user messages and the last recorded assistant
  response of a finished turn offer actions. `conversation.chat.user.before`
  elects one decoration above a user bubble with `kind: "user"` and
  `source: "human"`. None of these sites reads message text as a prop.
  Inherited, imported and temporary rows have no such action authority.
  Leaving native Chat or the mounted list window revokes row contributions
  even when the DOM row is cached. Standard buttons in these sites keep
  the native 44 px minimum touch target.
- `conversation.chat.flow` supplies the message list for a nonblank
  native Chat view. The workbench keeps earlier history, the panel and
  decision controls. A mounted renderer reads `flow.getSnapshot()` and
  subscribes with `flow.subscribe(listener)`. Its read-only borrowed
  `entries`, `inheritedEntries`, `liveEntries`, `pendingInputs` and `cwd`
  follow the current Session. Updating a segment keeps its siblings and
  renderer in place. A renderer handles user text with the same credential
  masking and tool output with the same plain text rules as native Chat.
  The stream is private to the in-document renderer. Leaving Chat or its
  Session or removing the renderer stops updates and makes reads return
  null. A subscriber that throws retires that renderer. Returning to
  the native list restores its scroll position in the same Session.
  Retiring a focused flow restores access to the transcript.
- `conversation.view` contributes a Session tab using the registration
  ID and title. The first registration for an ID supplies that view.
  `chat` and `trajectory` have native fallbacks. Only the selected view
  mounts. `openView(id)` selects another available view in this Session.
  Unrelated registrations keep the selected view, its focus and its
  pending edits intact. A view can redirect during mount. Leaving the
  Session or switching away from its view retires its controls before
  the new view is interactive. Hiding the conversation releases the active
  view. Returning to that Session mounts its selected view again.
- `conversation.session.header.views.actions` extends More views. The built-in
  entry menu renders folded views, Browse and Create. This root list
  receives the folded `entries` in view order, with
  `id`, `label`, `pinned` and `active`, plus `onOpen(id)`,
  `onPinnedChange(id, pinned)` and `onDismiss()`. These callbacks expire
  on close or replacement of their menu. Chat remains pinned. Pin choices
  apply across Sessions in this workbench and stay in memory. The row
  observes its width only when both contributed views and menu providers
  exist.
- `conversation.session.header.actions` is the Session list between the
  title and Jobs. The built-in Session mode label occupies order −10.
  Removing a focused contribution returns focus to More conversation actions.
  Session changes retire the outgoing mounts. Private drafts have no list.
- `conversation.hero.workspace.mark` is an inline Session list inside the
  workspace button of an empty Session. A mark supplies noninteractive text
  about this Session. The list mounts only while the button names that
  Session's workspace and the conversation is visible. Switching Sessions,
  hiding the conversation or showing a private draft retires those mounts.
- `conversation.hero.agentPreset` is a single outlet between the workspace
  button and additional actions. It follows the visible empty conversation,
  including a private draft without a Session. Retire the outgoing choices
  before changing the slot Session. Only a [confirmed empty view](presentation.md)
  mounts the incoming controls or reads a preset through the built-in picker.
- `conversation.hero.options` is a Session list for actions after the workspace
  and preset controls in an empty conversation. It mounts only while a
  Session owns that row. Replacing or retiring a contribution releases its
  actions without remounting peers. Removing the focused action returns
  focus to the workspace button while the row remains visible.
- The model menu appends `conversation.input.model.options` to the shared
  catalog, effort and teamwork controls for a Session. An option can call
  `openPane({key, title})` to present `conversation.input.model.pane` for
  that key. Set `data-model-menu-pane` on its button for focus return.
  Both receive `dismiss` and `reportFailure(message)`. `locked` follows
  the availability of the owner's model controls. Closing the menu or
  changing composers retires these actions. Leaving a pane retires its
  actions and removes its controls while preserving the search, options
  and focus in the parent.
- `conversation.input.model.label` replaces only the inline name on the
  selected Session trigger, menu value or visible catalog option.
  `placement` is `trigger`, `menu` or `option`. The renderer receives
  `selected`, `provider` and `model`. Their IDs and display names use
  the route's deployment and model.
  Keep the label noninteractive. Selection, effort, accessible name and
  the exact deployment and model pair stay with the owner. Removing the
  renderer restores visible route names once. An open list installs label
  outlets on first use and releases them when the rows leave the list
  or the list closes. Option buttons have 44 pixel touch targets.
- `conversation.input.model.teamIcon` supplies the decorative glyph on the
  model button for a Session with teamwork enabled. The owner supplies its
  square size in CSS pixels and the accessible state. The icon has no action.
  The button keeps its label, focus and popover when the glyph changes.
- The root `connector.account` factory is mounted only inside an expanded
  account. It receives the account key (`exa`, `deepseek` or `mcp:<server>`),
  `presentation: "section"` and `placeContent(host)`. Calling the latter
  mounts the owner controls once and starts the status request. A
  replacement can show its own presentation without any default request.
  The owner keeps credential entry, disconnect confirmation and OAuth
  operations. Replacement retires pending work, clears the old password
  input and restores focus to the summary when needed. Closing the
  disclosure or leaving its page also releases the renderer.
- `plugins.add.actions` adds ordered actions inside the open source
  disclosure of Discover. Its `onDismiss()` closes the disclosure and
  restores focus. It receives no source data or Host mutation authority.
  Leaving Discover or closing the disclosure retires the actions.
  The source form expires with the market view.
- Each `plugins.tab` entry adds a manually activated tab to Plugins.
  Its title or ID names the tab. It renders only while selected and
  receives `page` (initially undefined), `openPage(key)` and `closePage()`.
  A page names its return tab on Back. Only its current renderer can navigate.
  Leaving the tab releases the page and its local state. Removing the
  selected entry returns to Installed. The tab has no installation
  authority. [Discover](presentation.md) owns that confirmation.
- Installed uses `plugins.item` for named entries. An entry renders a short
  `summary` and its own `page` unless the plugin supplies a shared
  `plugins.section.detail` renderer keyed by plugin ID. Its `entryId` identifies
  the selected item. The shared renderer can arrive or leave while
  the page is open. It replaces only the current item's page. Its removal
  or failure restores that page without remounting the directory. If focus
  was in the replaced view, it follows the new heading or detail region.
  `selectEntry` targets a sibling of the same plugin and
  `clearSelection` returns to the list. Both expire with the rendering.
  The selected item also owns `plugins.detail.actions` and
  `plugins.detail.badge` beside Back and `plugins.detail.section` after the
  page. Each ordered list receives `subject: {kind: "item", pluginId, id}`.
  The optional keyed `plugins.item.preview` outlet follows the item heading
  for native and contributed items. It uses the item ID. Its lifetime is
  the selected item, independent of its editor's placement. The keyed
  `plugins.item.control` receives `view: "detail"` on a built-in page.
  A contribution can decline by rendering nothing. A focused removal
  returns to Back. Replacing only the page keeps these lists in place.
  In the expanded Host inventory, `plugins.row.config` is keyed by
  `module#instance`. The desired plugin names the module, falling back
  to the observed plugin. Only a matching row offers configuration.
  Selecting it passes `view: "page"` to the renderer. The three detail
  lists receive `subject: {kind: "row", row: {rowId, moduleName, enabled}}`.
  Configuration stays with the renderer's existing settings API. The
  directory supplies no mutation callback or raw configuration.
  In Discover, only an installed package with a matching
  `plugins.bundle.config` entry has a configuration action. Its key is the
  package name. It receives `view: "page"`. Detail lists get
  `subject: {kind: "bundle", pkg: {name, installed: true}}`.
  The ordered list `plugins.bundle.settings` follows the installed bundle's
  configuration and receives the same subject. Replacing a settings
  contribution preserves the configuration draft.
  They receive no listing, key, digest or install handle. The row and bundle
  configurations both use `plugins.detail.shell`. Back preserves the list
  and search. If an open configuration disappears, the directory regains
  focus without making another request.

  After a confirmed Install or Replace succeeds, a visible Discover
  view may show one `plugins.bundle.activation` keyed by the selected
  package name. It supplies `packageName`, `onDismiss()` and
  `onOpenDetails()` for opening that package's configuration or finding
  its installed row. This is guidance for the selection made for future
  launches. It grants no code execution and asserts no running generation.
  Leaving the page, dismissing, removing the renderer or starting another
  request releases the guidance. Refresh never replays it.

  The root factory `plugins.detail.shell` renders a title, optional status,
  description, notice, action, local artwork, preview and labelled facts.
  Artwork uses same-origin resources or object URLs owned by the caller.
  Actions belong to the mounted view. Installation stays in
  [Discover](presentation.md).
- **Five slot kinds**:
  - `single` tries contributions in priority order (`order`, `pluginId`, `id`,
    `pluginGenerationId`). A renderer receives its host inside the outlet.
    If it throws, the next candidate gets a fresh host. If none succeeds,
    the owner supplies the fallback. Root outlets use the same election.
    An owner observing a failed live update can call `rejectCurrent()`
    while the failing mount is current. The same election then excludes
    that registration for this occurrence, as for an initial failure.
    For a non-overlay `single`, `keyed` or `chain`, an owner that needs
    resources only while its fallback is visible can supply
    `mountFallback(host)` in place of a fallback node. It receives an
    empty host and returns cleanup for replacement, hiding and disposal.
    A rejected registration follows the same focus recovery as removal.
    These outlet kinds can project a selection into a native control
    with `onSelection`. It receives the outlet after a successful mount,
    or `null` for fallback or hiding. Its second argument reports whether
    the previous content held focus. The callback is synchronous. A
    retained winner does not republish its content when peers change.
    Disposal tears down mounts without publishing into a retiring owner.
  - `list`: mounts all matching entries in deterministic order (`only` filter
    matches an exact ID when supplied), preserving unchanged sibling DOM,
    focus and state across peer changes. Lists reuse the registry's order
    when reconciling mounts. Retired entries release their controls before
    replacements mount. An empty outlet watches for matching registrations
    without keeping per-entry state. Without a fallback it
    stays hidden until a match, avoiding repeated writes to the empty host.
    Replacing owner props retires the old renderings and their
    actions. A Session list also retires them on Session change. Owner
    fallback content is present only while the filtered list is empty.
    A list with `focusOnRemoval` returns focus when the focused contribution
    is removed. Adding or removing another item preserves the current focus.
    This applies both to declared outlets and to lists with custom hosts.
  - `keyed`: dispatches by `entryKey` with priority ordering and crash
    abdication to lower-priority entries for that key or `fallback`.
    Single, keyed and chain outlets preserve the current control and focus on
    unrelated registration changes, including after a higher priority
    entry failed. An owner can supply `focusOnRemoval` to move focus
    out of a control when registration changes replace it.
    The outlet retries failed entries on replacement,
    explicit owner update, reopening or a change of Session scope.
    Showing a visible outlet with the same props preserves the mount.
    Hidden outlets hold no subscriptions or mounted contributions.
    Owner callbacks that change the workbench use each mount's
    `isActionValid`. Replacement, failed rendering and teardown retire
    them even if the container still displays fallback content. This
    includes closing a panel or dialog and starting a workspace request.
  - `chain` evaluates entries in priority order. A pure `select(context)`
    may decline based on the owner props. A throwing selector declines.
    With no selector the entry accepts. Selection has no action authority.
    A props builder supplies values for selection with an inactive action
    guard. Only a mounted renderer receives live owner actions.
    An accepted entry keeps its selection for the current owner props and
    scope. Owners publish changes to routing data with `update` or new props.
    The first accepting renderer that succeeds wins. If none succeed,
    the outlet shows `fallback`.
    A `single` or `chain` with `overlay: true` keeps its fallback node
    mounted for the lifetime of the visible outlet, including Session
    switches and private drafts. A successful contribution hides the
    fallback until release. Use `onSelection` to transfer focus to the
    newly visible control.
  - `hoc`: composes wrapper layers around owner `children`, merging wildcard
    layers (no `key`) with exact-`entryKey` layers (exact `key` overrides
    wildcard within the same contribution `id`) and rendering `children`
    unchanged when no layers apply. A node provided as `children` then
    sits directly in the outlet and stays in place on updates. Moving that
    node between live wrappers preserves editor focus and both endpoints of
    a selection inside the focused editable, including direction.
    During a layer's render,
    `renderChildren(host)` designates the placement for its inner content.
    The next layer mounts there once the wrapper returns. A wrapper that
    throws is skipped. It cannot start a second copy of the inner controls
    or retain a callback that mounts them after teardown.
- **Three scopes**:
  - `root`: receives `sessionId: null` and survives Session switches.
  - `session`: mounts only while `activeSessionId !== null`, remounts on
    Session switch, and immediately invalidates prior `isActionValid()` tokens.
    A visible owner may use `mountFallback` or an overlay to keep its
    native controls available even without a Session. No Session contribution
    mounts or takes focus then.
  - `session-maybe`: mounts with `sessionId: string | null`, updates across
    Session transitions, and invalidates prior epoch action tokens.
- **`children` ownership and `slots.inject`**: declaring child slots claims
  exclusive render authorization (`SlotOwnershipError` on duplicate active claim
  or unauthorized render; `StaleAuthorizationError` on render after owner
  disposal). A renderer that throws loses its actions and child outlets
  immediately. This applies to both factories and slot contributions.
  The error placeholder identifies the plugin with a localized status.
  A thrown value stays out of text and DOM attributes and requires no
  string conversion.
  An owner can retire during a render. Its descendants, actions
  and subscriptions must be released before the mount returns.
  `slots.inject(name, setup)` runs immediately when `name` is
  already declared or waits until declaration, automatically disposing created
  registrations and cleanups when either the target declaration or contributor
  generation ends, and re-running if `name` is re-declared while the contributor
  remains live.
- **Credential scanning** in [user text](../src/features/secret-mask/user-message.ts)
  returns the first masked range starting at or after the requested offset.
  A request inside a range can reveal a different overlapping match and must
  preserve that offset's result. A scanner reuses up to 8,192 short messages
  of at most 256 UTF-16 code units each. The conversation and its user text
  factories share one scanner per workbench Session. Concealing an individual
  row preserves scan reuse. Concealing the whole view, switching Session or
  retiring the composition releases the scanner and its input. A History
  search owns its scanner until the results are cleared. Longer messages
  bypass the map and use only the active text and its run offsets. Reading their
  collapsed prefix must not enumerate the remaining credentials. Walking
  consecutive matches must not rescan the full suffix at each continuation.
  The turn rail reads the original user message to recognize complete
  credentials before shortening a prompt. It normalizes at most twice
  the preview length (50 prompt or 120 reply UTF-16 units), on demand.
  A clipped preview ends in an ellipsis without splitting a surrogate pair.
  Passive Session labels use the same masks before highlighting or rendering.
  This includes the sidebar and hover card, search results, headings, tab
  titles, automation task destinations, drag labels and names announced
  by assistive technology. Labels
  have no reveal action and do not populate the short-message cache.
  Explicit rename edits the original title and compares the original value
  when saving. A masked display string never replaces stored metadata.
- **Dynamic-height list virtualization & bounded dock preview pool**:
  - `createVirtualList` (`apps/web/src/primitives/virtual-list.ts`) activates
    above `threshold = 160` items (keeping `<= 160` items unvirtualized),
    supports per-mode overscan (`220 px` for compact Trajectory rows, `600 px`
    for Chat), and accounts for flex-column gaps via `sum(heights) + (k - 1) * gap`
    with `spacer.hidden = k <= 0` so zero-item spacers add zero extra gap.
    It reconciles synchronously on `scroll` with an unchanged-window fast-path,
    compares pinned row positions directly, and releases a replaced row when
    the renderer changes its element even below the virtualization threshold.
    Scrolling reuses the host offset read during layout. Uniform lists supply
    one positive row height per update. They derive positions and spacer
    heights from that height and the gap, with no per-row measurements or
    observer. When no rows are pinned, a window shift can rebind connected
    elements in place. The [flat Session list](presentation.md) keeps two
    rows of overscan on each side and pools up to 96 detached rows. It uses
    the original directory array when all entries already match the display
    order and visibility rules. Grouped rows retain directory order.
    Trajectory passes durable messages directly to the virtual list, keeping
    the original array when unfiltered and only references to matching
    entries when filtered. Chat folds and the mutable live tail stay
    separate. Collapsed Trajectory rows render lightweight summary toggles (preserving
    unmasked user prefixes and rendered Markdown previews) and hydrate full
    message bodies and action bars lazily when expanded or switched to Chat. It
    keeps per-mode measured height maps updated in batched `ResizeObserver`
    callbacks with tail-pinning and above-viewport
    scroll compensation, supports synchronous `anchorToEnd` tail mounting and
    middle-of-list `anchorKey` preservation across `Chat <-> Trajectory` and
    prepended pages. Mount the destination window and spacers before positioning
    its anchor, so the previous layout cannot limit the new scroll range.
    The list pins rows containing `activeElement`, active pointer drags,
    or non-collapsed `Selection` endpoints, and supports `ArrowUp`/`ArrowDown`
    focus traversal.
  - `dockkit.ts` owns the multi-tab, split (up to two panes, ratio 0.2–0.8),
    independent per-tab floats and fullscreen layouts. A foreground open
    selects a target. Background opens either defer rendering until selected
    or eagerly mount without moving focus. The grid positions existing tab
    hosts in place across layout changes. Keep at most six hidden mounts in
    recency order. Superseded contributions, closed tabs and invalidated
    targets release their resources immediately. Geometry history refers
    only to live tabs and never reopens a closed target. The kernel owns
    preview cancellation. A document tab owns a single displayed file,
    including while hidden. The [Session Files reader](../../../crates/rsi/session-files/README.md)
    bounds file bytes before transfer. The pane can reuse up to 16 MiB
    from a watched read for drag, clipboard copy or a retry before first
    display. For watched images within this limit, the preview, outbound
    drag and copy source share one immutable Blob. The display and drag
    own separate object URLs so either can retire independently.
    An empty buffer denotes a real empty file. Transferring a whole buffer
    to a worker or isolated viewer relinquishes ownership. Never reuse
    detached bytes or send a file to the frame by reference.
  - `sidebar.files.navigator`, `sidebar.files.tree` and
    `sidebar.files.navigator.toggle` each receive the localized `label`
    and `placeContent(element)` to position the native controls, rows
    or toggle glyph. Keep the controls within that factory's host. The
    navigator owns search, prompts, selection, directory observations and
    mutations. The standalone Files pane always shows its navigator. Only a
    document mounts the file toolbar and its toggle factory. It mounts its
    navigator body on first reveal. Open navigators for the same Session
    and byte path share the current directory pages, invalidation stream and
    any pending read. Closing the navigator releases subscriptions and keeps
    its scroll position, rows and expanded folders. The last consumer cancels the
    stream and aborts any pending read. Reopening joins an active listing
    or revalidates the rows in place. A replacement can wrap the same nodes
    without fetching or rebuilding a directory. Mount
    `sidebar.right.tab.files.actions` only while the navigator is visible.
    Its `absolutePath` is the current local workspace root or null.
    `focusSearch()` moves focus into file search. Both lapse on removal.
  - Each file has `sidebar.right.tab.document.actions` for general
    actions. Once the preview opens, `sidebar.right.tab.document.action`
    selects by viewer kind (`code` for plain text and source, `markdown`, `html`, `image`,
    `pdf` or `office`). DOCX, XLSX and PPTX also have
    `sidebar.right.tab.document.office.native.action`. A failed read or
    viewer startup offers `sidebar.right.tab.document.unpreviewable`
    alongside Retry. Parser notices inside the sandbox stay there.
    Each action gets the display `name`, relative `path` or null for
    non-UTF-8, `kind`, lower-case file `extension` and `showNavigator()`.
    Only failure actions receive `retry()`. Replacing or closing the
    file retires the controls. The viewer owns its bytes and decoded
    content. No preview data or file API is supplied by an action.
  - `sidebar.right.tab.document` selects a presentation by viewer kind
    before opening a file. Office files fall through to
    `sidebar.right.tab.document.office.native` for DOCX, XLSX and PPTX,
    then to `sidebar.right.tab.document.office.spreadsheet` for workbook
    and delimited data or `sidebar.right.tab.document.office.pdf` for
    paged documents. Both latter slots use the key `office`. These are
    presentation choices. The workbench does not convert a file to PDF.
    A presenter gets the same metadata and navigator operation as the
    actions, plus `unavailable()` to yield to the next choice for this
    file. Changing presenter preserves the selected file. The built-in
    reader runs only when no presenter handles it. A takeover releases
    the current read, watch and retained bytes. Closing a covered file
    never opens the underlying reader.
  - The Files pane renders built-in text, code, diff, image, Markdown, CSV,
    TSV, XLSX, PDF, DOCX and PPTX previews directly inside the in-document
    `.rsi-file-viewer` host. HTML and legacy XLS use an opaque
    `sandbox="allow-scripts"` iframe, overlapping the read with loading
    `/preview-local.html`. The frame exposes render, reset, theme and line
    reveal operations. When the browser leaves the last parent control active
    without focus during a reset, the pane requests a focus report on
    the existing authenticated frame channel. Only this case requires a
    reset reply. The pane may restore toolbar focus only while that renderer
    is hidden and no other control has taken focus. No keyboard event,
    file reference or navigation target crosses this boundary on reset.
    Bundle only labels and controls used on each side.
    File menu actions, saved scroll position, image gestures and Markdown
    styles belong to the inline viewer.
    The Files tab owns navigation. Each document tab owns its viewer and
    lazily reveals a resizable navigator. Session Files reads carry the
    target's location and byte-exact path. Use the authenticated Session
    file URL for a browser download and the native file reference for
    Desktop staging. Never persist a file body, title or path in the dock.
    A file opens on activation. A pointer press alone starts neither a
    preview read nor a watch. Start the workspace read, including for an
    image, alongside the entry watch. Compare the opened file version with
    the initial observation. If they differ, read again until the version
    matches the observation or repeats on successive reads. After two
    retries display a still-changing result without retaining it for reuse.
    The navigator, Chat and comparison actions
    share the pending read and the displayed, watched preview for the
    same byte path. A watcher invalidation reloads a visible file at once.
    An ordinary tab switch preserves the loaded viewer and its reading
    position. Capture a source reader's offsets before hiding its pane.
    A watch replacement preserves them even if it starts or finishes in the
    background. When a watched read finishes in a hidden tab, wait for
    activation to prepare the document, deliver bytes to the frame or
    render the inline preview. Discard this pending result on invalidation,
    observation loss or close. A hidden reader never reclaims keyboard focus.
    Refreshing a visible HTML or XLS file reuses the trusted renderer shell.
    A hidden invalidation or presentation takeover releases the read,
    watch and renderer frame together. Reactivation
    starts a fresh read and waits for the new frame's readiness notice.
    Unwatched results cannot satisfy a later open.
    Each open has one 15 s deadline for the watch, file read and
    initial viewer load together. Pending HTML and XLS frames occupy
    the viewer's width and height while hidden outside the normal flow,
    including beside an open [navigator](presentation.md).
    A reset inline reader has no layout box.
    The deadline and owner cancellation apply even if a viewer import
    cannot itself be interrupted. Mount the
    inline renderer only after both its module and the file arrive for
    the current request. A timeout releases an unready watch, discards a
    stalled frame and offers a retry. While the preview opens, the cache
    holds only the raw watched read. Retry can reuse those bytes
    after the last navigator has released the XLS parser. Resolve parser
    and renderer data separately for each use. An invalidation still
    forces a new read. Showing an already loaded,
    watched tab needs no deadline. Loading feedback is deferred by 80 ms.
    A file selection carries its exact path byte key for reads and one
    workspace-relative UTF-8 spelling for display, linked assets, watches
    and local handoff. Non-UTF-8 keys keep the supplied display name and
    have no text-path actions. The local launcher resolves the native
    absolute target against the current workspace and rechecks it when the
    user invokes a menu choice. No file paths enter dock geometry checkpoints.
    Follow the [file toolbar focus rules](presentation.md). Closing or
    evicting a tab releases its frame, listeners, observers, workers,
    highlights and Blob URLs.
    Preview controls and text follow the workbench color scheme while open,
    including explicit overrides of the system preference. The text canvas
    matches the conversation background. The [preview style boundary](runtime.md)
    keeps appearance edits independent of file reads and document replacement.
    Preview messages flow from the pane to the frame. Rendering, loading
    and error feedback belong to the viewer. The parent keeps no parallel
    copy of the viewer's rendering state.
    Authored HTML and paper surfaces keep their own content colors.
    The pane removes the viewer on
    dispose or session switch, supports [file drag](runtime.md)
    and renders zero-WASM previews directly in the document. A shared
    layout worker receives ownership of PDF and XLSX input bytes from
    mounted preview tabs. It loads PDF pages on demand from xref offsets
    and returns rasterized ImageBitmaps plus selectable text. Quarter-turn
    changes preserve the reading point. For browsers without an offscreen
    2D context the worker supplies the display list for local painting.
    Limit the raster backing store to 16 megapixels per visible page while
    preserving CSS scale. A damaged page retires its own raster and offers a
    notice. Workbook parsing returns the layout of every visible sheet.
    Dispose pages and sheets on document retirement. The first PDF or
    XLSX opens the worker. Open Files navigators, including the tree in a
    document tab, keep it available across file changes. When the last
    navigator closes, only an open PDF or a pending
    XLSX parse keeps it running. A parsed sheet can display its cells
    independently. Delimited text and paginated OOXML load their local
    parsers on first use. Files navigators share the legacy XLS parser
    Blob until the last navigator closes. Each XLS tab runs that parser
    in its own opaque-origin `/preview-local.html` frame. HTML stays in
    that frame too. The frame supplies the HTML packer. The inline
    document host supplies the workbench icon factory for source controls.
    `local-preview.js` displays virtualized
    spreadsheets that keep the mounted cells while scrolling within the same
    row and column window, paginated OOXML, progressive viewport-first
    `content-visibility: auto` chunked GitHub-flavored Markdown (`32` eager blocks),
    sandboxed HTML, zoomed/panned `<img>` Blob URLs, and
    syntax-highlighted source. Keep the original text selectable, with
    one text node per distant chunk. Keep expanded rows and syntax only near
    the viewport, for a revealed line or the ends of a Find match, and
    wherever native selection endpoints need a stable node. Release each
    chunk's highlights as it leaves that set. Scrolling horizontally along
    an unwrapped line keeps its syntax visible even when the gutter is
    offscreen. On mode or document changes
    retire pending visibility notifications with the observer and release
    the remaining highlights. No deferred expansion can repopulate a
    retired page or its highlight layer. The viewer also
    uses the shared Markdown grammar with inline HTML represented as text.
    The YAML syntax tree supplies frontmatter fields. Collections and aliases
    keep their original spelling without resolving references. Invalid mappings
    stay visible as verbatim YAML. The source viewer
    uses a shared nine-category tokenizer with line state across chunks
    and CSS Custom Highlight ranges scoped to each expanded chunk.
    Markdown source distinguishes headings and fence markers. HTML source
    distinguishes tags, quoted attributes and comments. Keep prose in
    both formats free of programming keyword colors. Linked scripts and
    stylesheets use their own source languages. Inline source actions
    use the workbench icons. Keep the HTML frame's own Find control
    independent of those assets. The
    built-in inline source reader passes its displayed source string to the
    window clipboard only on an explicit copy request. This requires no
    file read or serialization from the DOM. The opaque HTML and XLS
    viewer has no clipboard bridge. A visible source attaches with the
    requested chunk expanded for a line link and the first chunk otherwise.
    Reveal the start of the requested line and its gutter once, without
    moving keyboard focus. Preserve selectable text in offscreen chunks.
    With unwrapped monospace text, defer layout only where the line height
    and horizontal extent are known. Keep the widest line reachable.
    Group more lines per chunk in very large sources so neither the
    observer count nor the visible row count grows linearly. Compress
    offscreen heights before reaching the browser's scroll limit. Keep
    the visible text or the end of the file stationary as chunks change
    size. Save a line and its relative offset in the pane when restoring
    a compressed view. An ordinary saved scroll offset waits for the
    visible chunks. Build rows and highlights from the decoded source.
    File suffixes and code fences share one lookup of declared languages.
    Unknown suffixes use plain text, without a syntax
    label or tokenization. A source link skips
    construction of a rendered article or child frame. Load the Markdown
    renderer only in rendered mode. Reserve an unruled gutter wide
    enough for the last line number before and after expansion, so
    wrapped rows stay anchored as their syntax becomes visible. Source
    uses the chosen code font and size with a monospace fallback. Code,
    Markdown and isolated HTML share the same block inset. Each line has
    8 px of leading, including the final blank line. A font or theme change
    keeps the current document, selection and search in place. Direct jumps
    scan skipped chunks only for multiline delimiter state. The [long
    line rule](presentation.md) also applies to visible source, Markdown
    and review rows. Delimiter state agrees across jumps and ordinary
    scrolling. Visible code emits ranges directly without building a
    separate token list. Only the source pane containing the key event
    handles Find. Leave the navigator, editable shortcut bindings and
    composition alone. File menu commands target the active source at
    invocation so an intervening watch update cannot direct them to
    discarded text. Each isolated HTML document owns its own Find key.
    Source controls disappear when the reader changes mode. Keep size
    containment stable when Find opens or closes so the browser can reuse
    the layout of distant lines.
    Find handles case-sensitive, whole-word and regex options. Search
    committed input once, including when an input method finishes without
    a trailing input event. Preedit and cancellation keep the current match.
    When the user moves to a result, include its line number and a short
    excerpt from the starting line in the existing polite count status.
    Keep focus on the search control and show just the count. Editing the
    query or its options clears this context until the next navigation.
    A Uint32Array holds
    at most 10,001 UTF-16 offset pairs, never more pairs than the file has
    code units. Scan up to that prefix and label larger sets 10,000+.
    Keep the first match available for wraparound. Beyond the prefix,
    reuse the remaining slots for recently scanned matches so Previous
    and Next can revisit them without a scan per step. Once the scan
    reaches the end, wrap directly between the first and last matches.
    Rewind the scan only to recover a match outside those slots.
    Standalone .diff and .patch files keep
    preambles and inter-file headers. They share the Review parser,
    paged line layout, inner-line comparison, and synchronized columns.
    Code fences, source chunks and review panes own their highlight ranges.
    Rendered Markdown documents and Chat share the same code fence.
    Its text is selectable immediately. A supported fence activates
    its colors on first intersection with the viewport and keeps them
    until it disconnects. Inline code has no fence palette.
    Resolve syntax colors on the text that can carry those ranges, using
    its local color scheme. Each source line enables only the syntax
    colors used on that line. The Find background applies only to
    source lines, including plain text. Only review lines carry
    inner-change backgrounds. Ordinary controls and the surrounding
    shell have no syntax palette.
    Release a retired owner's ranges together, keeping other owners' ranges
    in each shared layer. When a fence grows, retire the unfinished line's
    ranges together, preserving completed lines. The current Find match
    takes precedence over syntax colors. Only documents that use media
    allocate image URLs. Reuse
    a local image across references and mode changes within its document.
    Revoke all `Blob` URLs on reset, document retirement and `pagehide`.
    A sheet owns its copy handler for exactly as long as its grid is mounted.
    The viewer passes the exact image byte view directly to the Blob constructor.
    Image zoom uses intrinsic width and a scrollable, non-shrinking surface.
    A fixed-width percentage keeps the zoom buttons in place across steps.
    The stage captures a single drag pointer until release or cancellation.
    Observe image fit after load so the first layout and subsequent resizes
    use the same sizing path. Reset retires the image and its resize observer.
    Touch uses native scrolling.
  - Child frames have no native bridge authority. The parent verifies
    the source window and allows only UI navigation chords.
    The opaque local HTML and XLS renderer announces readiness after
    installing its message listener. The pane accepts that notice only
    from the pending frame window with an opaque origin. The browser's
    load event alone can signal an error page. Withhold file bytes until
    startup succeeds. A missing notice uses the preview deadline and retry.
    HTML defaults to Static Safe. Inside the opaque preview frame a fresh
    child iframe uses an empty sandbox, a no-script CSP and DOMPurify.
    Each new static or scripted child marks itself busy until its load
    event. The state describes the child document loading only. The
    parent still requires the separate renderer readiness notice.
    Only the opaque frame entry point loads the HTML sanitizer. Keep the
    original text for Source. While Static Safe is open, the iframe owns
    the sanitized document. On leaving, retain the renderer's static
    `srcdoc` value until the next return or revision. Never reuse live
    child state or scripted content to construct a static preview.
    Release sanitizer diagnostics after each pass so removed attributes
    cannot keep an extra document tree alive. Inline document viewers
    run in the workbench without the frame message listener.
    Styles and data images may render. Preview is an explicit choice which
    replaces that child with an opaque `sandbox="allow-scripts"` document.
    It can run inline code and classic scripts collected alongside local
    stylesheets by the [owning pane](runtime.md). Match the stylesheet
    relation without regard to case. Only classic script elements can
    consume a linked script, even when a module names the same path.
    Build the file picker only on demand in Source. The outer renderer
    decodes each received file once as strict UTF-8. Skip an unreadable
    file and all its aliases. Use the first reference as the picker
    value and keep every alias to the same decoded asset for Preview.
    Neither child receives native bindings, network, form, worker, popup
    or navigation permissions.
    Changing mode discards the previous child. Source shows the original text
    and directly referenced scripts and stylesheets.
    Only Preview and Source use the finite linked bundle. The renderer
    cannot name a file to read. Static Safe stays available while the
    bundle loads. Markdown images use local Blob URLs released
    with that document. No viewer follows nested CSS or module imports.
  - `apps/web/src/features/sidebar-browser/` implements the platform-conditioned
    right-dock `Browser` controller (`parseBrowserAddress`, `BrowserNavigation`
    `empty | loading | known | unknown` state machine, temporary per-tab
    sandbox toggle, and explicit post-restart Restore checkpoints).
    Parse raw addresses at input, Chat link, saved checkpoint or guest
    event ingress. A native popup can request a tab only after the visible
    guest and destination have passed their checks. Carry the checked
    result through lazy pane creation to keep the same destination or
    rejection all the way to the address bar.
    Only Web iframe tabs mount the sandbox switch, warning and unknown-address
    indicators. The requested iframe's first load ends its busy state without
    replacing an address edit. A later navigation inside that frame marks the
    address unknown and disables history and external opening. Desktop tabs
    instead use the native guest's reported address and history. A new
    native destination, including a redirect, replaces the old address
    and clears any rejection. A progress update for the current URL leaves
    edits alone. Back, Forward and Reload use the committed destination.
    The active local document and plugin frame can forward physical key chords
    only from the mounted frame window. The parent applies the same
    [command allowlist](../../../crates/rsi/desktop-bridge/README.md) as a native guest.
- **Zero-dependency VT100 terminal screen renderer (`apps/web/src/features/terminal/vt100.ts`)**:
  - Parses streaming UTF-8 and ANSI/VT100 byte/text output directly into a
    typed-array unified circular primary+scrollback row ring (`Uint32Array`
    codepoints + packed style attributes, `1..=500` cols × `1..=200` rows,
    `<= 1,000` scrollback + visible rows for O(1) full-screen scroll, alternate
    screen buffer, East Asian double-width CJK glyphs, CSI/SGR/DECSTBM, and
    constant-space control string discard). The ring leaves unused history
    pages untouched. Empty cells project as spaces in the DOM, selection and
    copied transcript. Visible panes project dirty rows once per animation
    frame. Hidden panes retain the screen but skip paint.
    Wheel and Shift+Page navigation address the same ring without copying
    history. Fresh input returns to the live cursor. Font changes remeasure
    the same line box and cell width used for rendering and pointer hits.
  - Changing a pane's height keeps the prompt and newest output in view,
    moving older primary rows through scrollback. Changing width reflows
    completed primary lines, joining only automatic wraps. Hard breaks, cell
    styles, wide glyphs and combining marks survive a split and restore.
    The active cursor line and alternate screen are addressed by cell and
    clip to their new grid. A one-column grid cannot display wide glyphs.
  - Ignore application strings (OSC, DCS, APC, PM and SOS) through their
    terminator or cancellation even when split across writes. No string
    content becomes visible text or terminal input. The [Host output
    filter](../../../crates/rsi-pty/README.md) owns the byte limit and
    publishes only typed title and RGB overrides. Reset colors return
    to the current theme. Each terminal has independent overrides.
  - For a standard cursor position query (CSI 6 n), the parser reports the
    one-based row and column at that byte, before subsequent output moves
    the cursor. Replies contain only the generated position report. The
    [terminal controller](runtime.md) owns transmission.
  - The renderer resolves extended indices to the 216-color cube or grayscale
    ramp. It projects RGB values through fixed CSS classes, with no inline
    styles or growing stylesheet. The cursor takes its contrast from the
    rendered cell background without reading layout on repaint. An explicit
    OSC cursor fill retains a contrasting perimeter.
  - DECCKM changes arrow and Home/End input to SS3. SGR mouse mode 1006
    with tracking 1000, 1002 or 1003 reports button presses, releases,
    wheel and requested movement at one-based cells, once per changed cell.
    Shift preserves native selection. Read-only panes send no mouse input.
  - The viewport makes visible HTTP(S) text clickable with isolated,
    referrer-free links. Control strings cannot supply destinations. Find
    reads the active ring only on demand, so ongoing output does not
    regenerate a history document. Closing Find discards its snapshot.
    Native selection, IME input and bracketed paste share one input owner.
    The editable terminal uses its native text field as the keyboard entry
    point. A read-only viewer focuses the output instead. Tab traverses until
    the user clicks or types in the terminal, then completes shell input.
    Shift+Tab leaves input mode. Closing Find restores this focus target.
    The IME handles confirmation and cancellation in both fields.
    The native IME preedit stays visible at the terminal cursor, inset as
    needed near the right edge. Canceling composition sends no input. A
    commit goes once to the active writer.
The single root slot `sidebar.settings` shows the winning settings
launcher below the footer actions. It receives `{wide}` and remounts when the
sidebar switches between expanded and rail width. The drawer keeps its native frame mounted and
releases plugin launchers and subscriptions while closed. The Settings keyboard command remains available.
The default sidebar content hosts the single root `settings.launcher`.
It receives `wide`, live `settingsOpen`, the current `settingsShortcut`
when bound, and `openSettings(sectionId?)`. The built-in tab IDs take
precedence over matching plugin IDs. Other IDs open the first matching
section, falling back to General. Closing returns focus to the opener.
If resizing remounted the launcher, use the current launcher control
before falling back to the footer or workspace.

The wide launcher has one optional `settings.notice` above it. Its
`openSettings(sectionId?)` follows the same navigation rules. A notice
can declare `settings.launcher.notifications` as its own single root
child. The account renderer owns notification eligibility and the
account action. The workbench does not claim that child in advance,
infer account state or poll for notifications. Entering the rail,
closing the drawer, replacing the sidebar content or removing the
notice releases its child and any scoped injection.

In Models, each saved deployment can add one
`settings.models.provider-card` contribution, keyed by provider owner ID.
Its props are `provider: {id, kind}` (deployment name and adapter kind),
`configured: true` and `keyConfigured` from the existing credential status.
Only confirmed configuration sets that flag. Unsaved fields, raw
definitions and credentials stay out of this join. Adding or removing a
model row leaves the saved cards mounted. The ordered
`settings.models.footer` receives no model data and lives for one visit to
the section. If a focused extension leaves, focus returns to the card's
Edit action when available or the selected tab.

The ordered `settings.onboarding` list supplies one step at a time.
While the connected workbench shows an empty conversation it selects the
first incomplete ID. `complete()` advances within that visit. Completion
is in memory and resets when leaving the empty conversation. A launcher's
`openOnboarding(id)` can request a registered step explicitly even from a
populated conversation. An unknown or removed request does not block
other steps. Each step receives `stepId`, `explicit`, `complete()` and
`openSection(id)`. The step owns any dialog, focus and its dismissal.
Rendering nothing never creates a modal surface.

The single root child `settings.models.sign-in` can be declared by the
active onboarding step. Its account flow and credential alternatives
belong to that renderer. Removing or completing a step releases its
child and pending injections. A stale action cannot advance another step
or open Settings. The Web `model-setup` step offers the sign-in renderer
`complete()` and `useApiKey()`. The latter opens Models. The built-in
[welcome](presentation.md) is the fallback when that renderer is absent.

With no launcher override, `settings.trigger` can replace the decorative
inline content of the Settings button for its current width. The built-in
button opens Settings directly from the footer. Notices and
custom launchers keep their own visible position. The native
button owns its accessible name, dialog state and keyboard hint. A
replacement higher in this hierarchy retires the lower controls and their
callbacks until it leaves. Settings launchers on a touch rail or in
the drawer provide targets at least 44 CSS pixels in both directions.

General Settings renders the ordered root list `settings.general.group`.
Each group supplies its visible heading and body. The Preferences group hosts
`settings.general.item`, with language at order 0, appearance at 10 and font
sizes at 11. The following groups accept rows at
`settings.general.group.<group>.item`. Chat experience (`display`, 20)
precedes Interaction and shortcuts (`interaction`, 30), Notifications
(`notifications`, 40), Data management (`data`, 50) and Version and updates
(`updates`, 60). Keyboard shortcuts use row order 20. Packaged clients show
their embedded Web release version at row order 101. Builds without a
version omit that row. Built-in headings and cards appear when a row
renders content and disappear when their last row becomes empty. The
first nonempty row can arrive after mounting, at any position. Text and
element content both count. Check the group's own item wrappers for
content. A nested control or a neighboring group cannot supply a row.
Contributions mount while General is visible. Adding or removing a peer
preserves the other controls, focus and unsaved input. When the removed
row or group owned focus, it returns to the selected Settings tab.
Leaving General releases its groups and rows. Focus recovery belongs to
the visible list. Removing an unrelated contribution or closing the list
does not redirect focus.

While Settings is open, `settings.header` supplies the content of its heading
and `settings.close` supplies the accessible label of its close icon. Each uses the
same root election. The heading names both the dialog and its
tab list. The button owns dismissal and keyboard focus. Contributions supply
accessible, non-interactive content. The localized defaults return when the
contributions leave, and closing Settings releases both mounts.

The root factory `settings.section.view` receives the selected section
`id`, a mount-scoped `close()` action and `placeContent(host)`. The default
places that section directly in the tab panel. A wrapper can place it once.
The section owner releases that content on factory teardown, including
when the wrapper returns no cleanup or fails after placement. Selecting
another section or replacing the factory retires the previous actions.
General, Models and contributed sections share this lifetime. Models reads
providers only when its content is placed. Data refreshes leave its outer
factory mounted. The factory receives no provider draft or credential data.

The standard `settings.section` entries use `general`, `models`, `agent-presets`
and `remote-connection`. Every entry participates in the same [navigation and
focus lifecycle](presentation.md). An optional `icon` and localized `titleKey`
resolve on the tab. `title` supplies literal text. Entry identity includes its
owner, so two sections with the same ID keep separate controls, drafts and
lifetimes. Unmounting invalidates the placement before any lazy editor may
render or fetch its settings. While Remote connections is selected, `settings.remoteConnection.content`
can replace device pairing. Only the native body observes devices.
The ordered list `settings.remoteConnection.extensions` follows either
body. Changing the list leaves a live invitation and its subscription
alone. Both slots receive only `close()` for this mount. Withdrawing focused
content returns focus to the selected Settings tab. The extension rows
use the same spacing as Settings sections. Touch controls in either
remote slot are at least 44 CSS pixels tall.

On the vertical Settings rail, each tab accepts inline
`settings.section.icon` contributions with the same ID. They receive
`{size: 16, active}`. These decorative marks do not change the tab name
or add stops to the keyboard sequence. Removing the last matching mark
restores the built-in icon, if any. A horizontal tab list releases marks
and uses labels alone. Changing marks preserves the active panel.

The ordered root list `settings.action` holds header controls before Close.
`settings.navigation.action` holds controls after the settings tabs for
navigating to other workbench pages. Both sets of actions stay mounted
across section changes. Each contribution owns its
accessible name and operation. Removing a focused action returns focus to
Close. Closing Settings releases the actions.

The single root outlet `conversation.hero.workspace` opens from the workspace
button on an empty conversation. It provides `open`, `anchorRef.current`,
`selectedId`, `onPick(id)` and `onClose()`. The workbench mounts the winning
renderer inside the open popover. An empty outlet uses the searchable
workspace list. Losing a focused renderer returns focus to the trigger.
The trigger opens directory selection directly when there are no workspaces.

When creating a scheduled task the root factory `workspace.picker` presents
the destination. Its live `selectedId` identifies the selected workspace or
is absent for a Session. `placeContent(host)` places the original destination
control and Add workspace action. They remain available when a renderer is
replaced or omits them. The caller owns selection and the directory flow
for the editor lifetime.

Directory selection uses the single root `conversation.hero.workspace.directoryFlow`
in the empty conversation, `sidebar.workspaces.directoryFlow` in the sidebar
and New Session action, and `workspace.picker.directoryFlow` for a caller
choosing a workspace in Schedule. Each request mounts its picker in the
Select directory dialog. It supplies `open`, the live `busy` flag,
`onPicked(path)` for a local directory, `onError(message)` and `onCancel()`.
The dialog keeps a dialog-level heading, Cancel button and alert region available
whenever a contributed renderer replaces the built-in directory view, and disables
picker controls while the Host is registering the directory. Dismissal and
replacement invalidate the previous request's actions.
An unoccupied flow mounts the root factory `directory.browser`. It shares
the same callbacks and can call `placeContent(host)` to show the built-in
column-based directory browser, inline path editor, hidden-files toggle, new-folder
dialog and native desktop chooser. A caller-specific renderer takes
precedence over this shared factory. The dialog releases the previous
view and cancels any pending listing before handing over.
The picker opens with its heading and Cancel action immediately. Only a
request for built-in content loads the directory browser. While it loads,
show a status and keep cancellation available. A load failure offers a
recovery message in the same dialog. A dismissed or replaced request cannot
start a listing or move focus when the module arrives. The browser takes
focus from the temporary Cancel button, keeping keyboard navigation inside
the picker. Each replacement starts without the previous provider’s error.
Align the loading and recovery messages with the heading, using the
available width for the message.

The built-in directory browser offers one directory source at a time (`Local` or
`SSH`). Local uses `directory.browser.web` (opening immediately at the Host home
directory); SSH uses `directory.browser.dialog`. Both root factories receive the
dialog `title`, current `path` and registration state `busy` through getters.
`placeContent(host)` places the default two-column directory view. A renderer can
instead request `listDirectory(path)` and call `onPicked(path)` to navigate to a
path without registering it. A null listing path means the source's home. Each new
listing, path edit, source change or replacement cancels the preceding read. A
superseded listing resolves without a value. An extension read that cancels
built-in navigation releases its loading state and keeps the last displayed
directory. Until a connected SSH target is selected the dialog issues no directory requests. Choosing a different target
releases the old renderer and its pending reads, just like a source switch.
The dialog owns location switching, target choice, path editing,
error presentation and final confirmation through the footer Open action.

Only the default Host controls on Desktop mount `directory.browser.native`
in the Choose folder button. The factory can render the localized `label`
and bind `choose()` to activation. The owner supplies the accessible name
and holds the button disabled until the chooser settles. The factory has
no bridge object. Multiple activations share one pending choice. Replacing
the renderer, editing the form or leaving this source withdraws the result
without relaunching the chooser.

The root list `sidebar.workspaces.header.action` follows Add workspace in the
expanded sidebar and open drawer. Each entry supplies one named icon button
and owns any separate chooser it opens. The owner disables the group for
the lifetime of its directory picker and during registration. The group
is busy before a directory renderer mounts and enabled before focus
returns to Add workspace. The live `busy` property reflects that state
without remounting controls.
`addWorkspace(path)` accepts an absolute local Host directory through the
same registration operation as the picker. It resolves to true once a new
Session has been requested. A busy group, a retired action and a rejected
registration return false. If the action retires during registration, the
Host can still register the folder, but the result cannot open a Session
or display an error. The callback belongs to the in-process renderer.
Sandboxed documents receive no directory access through it.

The root list slot `sidebar.footer.action` shows plugin actions above Settings.
Contributions receive `wide: true` in the expanded sidebar or mobile drawer
and `wide: false` in the rail. Switching between rail and expanded layouts
remounts the actions with the new props. Closing the drawer unmounts them.
Changing Sessions leaves visible root actions mounted. Each contribution owns
the accessible label and keyboard behavior of its control.

A titled `sidebar.panellist` entry outside the built-in IDs is a launcher
when the same plugin generation also contributes `main.panel` keyed by
that ID. The first matching launcher in registration order wins. A selected
panel mounts with a localized title, a return control and a generation-bound
`close()` callback. Withdrawing either contribution while open releases
its body and restores the conversation. Icons alone never create empty pages.
The built-in `rsi.action-cards` owner publishes a launcher only for a
[personal page](presentation.md) approved in the selected Session.
See [launcher visibility](persistence.md) for pin lifetime.

The root list slot `sidebar.panellist.actions` adds ordered actions to the
sidebar More menu after its built-in actions. It is mounted only while the
menu is open. Each contribution renders a named, focusable `role="menuitem"`
control. The menu provides arrow-key navigation. When a plugin removes a
focused action, focus moves to the first built-in menu action. Owner props expose the
customizable panel `entries` (`id`, localized `label`, `pinned`, `active`) and
`onOpen(id)`, `onPinnedChange(id, pinned)`, and `onDismiss()`. The scheduled
reminders panel has ID `tasks`. Opening a panel preserves its pin state.
A contribution can call `onDismiss()` followed immediately by `onOpen`
or `onPinnedChange` in the same gesture. When a focused contribution
dismisses the menu, focus moves to More immediately so a modal opened
by the same gesture can return there. The menu closes at the end of
the synchronous action if the mount is still current.
Retired actions cannot close a reopened menu or change a launcher.

The root list slot `shell.overlay` spans the workbench. Its contributions stay
mounted across Session, panel and viewport changes. Only their rendered
elements receive pointer input. Contributions own their dialog labels, focus
and dismissal, and their disposers run when the generation or workbench closes.
A newly observed failed or partially failed turn with code
`provider.quota` opens one frame-wide `shell.quota-notice` chain. Its
props are `code`, the localized `message` and `dismiss()`. It stays
open across panel and Session changes. A second quota failure while open
does not interrupt the current control. Dismissal retires its callbacks.
Changing the locale refreshes the label. Reopening or paging through
history never raises a notice.

The single root slot `shell.leading` holds the navigation opener in a
compact drawer layout without a Desktop caption menu. It moves between
the conversation, Automations and Plugins headers without remounting the
contribution. Provide a labeled button that controls the sidebar identified
by `controls` and calls `toggleSidebar()`. The control becomes inert while
the drawer is open. Dismissing the drawer returns focus to that button.
The compact slot releases the contribution and its action on leaving the
drawer layout. A Desktop caption keeps its own navigation control.

The single root slot `shell.bottom` displays the winning contribution in
a full-width row below the panes. Its content determines the row height. An
empty slot occupies no space. Changing Sessions or viewport size preserves the
mounted control. An open compact drawer makes the row inert until it closes.
Declarative cards keep their controls and focus through appearance changes.
Their published Session revision or approved workspace content digest identifies
the view and its action bindings. Color changes apply through the stylesheet.
Reconnecting observers send their `displayed_revision` and
`displayed_core_sha256`. Unretained revisions, `core_sha256` transitions
(`trusted_inline_styles` or core workbench changes) and incompatible observer
protocols stop live replacement before importing or acknowledging an
incompatible candidate. The [release prompt](presentation.md#host-release-changes)
lets the user choose when to reload.

## Opaque-origin `/plugin-sandbox.html` execution frames

An approved workspace plugin mounts under its Host-supplied content digest. A new
approval replaces its dock or transcript instance even when only its stylesheet
changed. The workbench compares the digest without scanning the module source.
For a live Session surface, an unchanged published revision keeps its frame.
A new revision with the same module, title and capabilities can update the
existing frame's properties and style. A theme change also updates the frame.
Only the current card can invoke an action, confirm an overwrite or dismiss
the surface. Removing or replacing a card retires its controls even if its
Session or workspace remains selected. The [runtime](runtime.md) retires
live cards when their stream ends. A plugin payload must belong to the
approved entry and workspace to mount. Historical summaries remain read-only.

Ephemeral `sandbox_esm` [`SessionSurfaces`](../../../crates/rsi/session-surfaces/README.md)
mount `<iframe sandbox="allow-scripts" referrerpolicy="no-referrer" src="/plugin-sandbox.html#instance=<id>&nonce=<128bit_hex>">`
under `DocumentPolicy::SandboxLocal` (`Origin === "null"`, `connect-src 'none'`,
`img-src data: blob:`). Because `window.parent.postMessage(..., exactOrigin)` into an
opaque-origin frame fails target-origin matching unless `"*"` is used, bootstrap uses
a child-first single-use `(instanceId, nonce)` handshake:
1. `/plugin-sandbox.html` derives `servedOrigin = new URL(window.location.href).origin`
   (`http:` or `https:`) and posts `rsi.sandbox.hello { version: 1, instanceId, nonce }`
   to `window.parent` with `targetOrigin = servedOrigin`.
2. The parent verifies `event.source === iframe.contentWindow`, exact `(instanceId, nonce)`,
   and single-use state before transferring `[port2]` via `rsi.sandbox.init`.
3. Each tab admits at most `4` active `sandbox_esm` frames (synchronous infinite
   loops share the renderer thread; frames enforce authority isolation rather than
   CPU-thread availability), enforces a `15 s` async initialization deadline
   (`Surface did not initialize` with manual `Retry Mount` / `Close`), destroys the
   frame immediately on any post-bootstrap `iframe` `load` navigation or `> 64 KiB`
   pre-`JSON.parse` / `> 32 msg/s` `MessagePort` violation, runs identically on
   Web and Desktop under opaque-origin `/plugin-sandbox.html` isolation, checks
   incoming/outgoing `MessagePort` byte bounds with a zero-allocation UTF-8 byte
   counter (zero `TextEncoder.encode` ceremony in parent or child frame), restores
   keyboard focus to the active dock tab or prompt composer when an active surface
   closes or unmounts and never resurrects frames from historical Session facts
   on reload.
4. On a Session frame, the first `workspace_read_text` requests permission for
   workspace text reads for that mount. Concurrent reads share one choice.
   Denial leaves the next request unapproved. Removing or retrying the frame
   cancels the prompt and ends the permission. Controls from a previous prompt
   or diagnostic have no effect on its replacement. Workspace plugins use
   their existing approval for this capability.
   Long paths wrap in the prompt. Its buttons have a minimum touch target
   of 44 px on coarse pointers. When the focused choice disappears, focus
   stays on the named surface in the parent document.

## Source editing and conversation images

The native textarea owns selection and IME. Save stays disabled during
composition so provisional text cannot be submitted. The code preview uses
the text decoded for edit eligibility. Its syntax overlay shares the
preview highlighter. The application model owns edits across view eviction.
It anchors a UTF-16 splice to the pre-edit selection and keeps per-break
LF, CRLF and CR plus the original BOM. Inserted breaks use CRLF when it
outnumbers LF and LF otherwise. Undo and redo include the removed separators.

A chat image resolves using the row's own Session and execution location.
Disposal cancels outstanding reads and releases object URLs. Images on
their own line may occupy up to 640 by 360 pixels with a separate caption.
Collapsed Tool results may show local Media thumbnails.

Recorded web_search v2 results show image metadata in direct and Program calls.
A click on Load preview authorizes one external image with no referrer. No
remote thumbnail is mounted on replay, expansion, or scroll.
