# rsi-client-preferences

An ordinary Settings contribution owns the closed `rsi.client` namespace with
`web.submit_key` (`enter` or `mod_enter`, default `enter`),
`web.busy_submit` (`queue` or `steer`, default `queue`), `appearance.theme` (`system`, `light` or
`dark`, default `system`) and `appearance.content_font_size` (integer 10 through
22 CSS pixels, default 14). The same appearance section owns `code_font_size`
(10–16, default 11), `terminal_font_size` (10–20, default 13) and the
`text_font_family`, `code_font_family` and `terminal_font_family` lists.
An empty list selects the built-in fonts on the displaying device.
Optional `desktop_tray` enables a tray icon and close-to-tray on supported
Desktop systems. Absence means off. Restoring the default removes this
field. Desktop applies the current accepted preference, including changes
made in another window. Only the native window can hide or quit.
The optional switches `coding_tools` and `action_cards_enabled` default to
on. The first controls coding views. Optional `chat_enabled` controls Chat
mode visibility. Only an absent value can be enabled automatically on first
Chat use or opening an imported conversation without a preset. The second
controls Personalized recommendations in Display. Turning it off ignores
proposals and leaves the original answer intact. The optional
`custom_plugin_indexes` and `connectors_enabled` switches default to off.
They show Discover and the Connectors rail in Plugins respectively.
These presentation choices confer no installation or process authority.
Optional `link_opening` selects `sidebar` (default) or `new-tab` for Web
links in Chat. The [workbench](../../../apps/web/docs/presentation.md)
applies the choices on every connected device. Choosing a default resets
just that override. No connection status enters Settings.

An explicit `locale` (`en` or `zh-CN`) selects the workbench language on
every device. With no selection, each device uses its first supported language.
Automatic language detection never writes the Profile.
The accepted Profile, including its defaults, supplies appearance to every
window. Existing browser-local choices do not overwrite the Profile. The standard
Host registers `rsi.client.preferences`; persistence uses Settings version CAS.
Missing registration uses defaults; malformed values and read failures remain
errors. TUI input behavior is fixed by its [owner](../../../apps/terminal/README.md).
Workbench edits persist only the changed fields in their owning object. Other
values continue to inherit the Profile defaults. Saves run in edit order and use the latest accepted
snapshot of the registration where the user made the edit. Connected workbenches
observe the registered namespace, release the subscription on disconnect and
preserve their last valid preferences with a visible diagnostic on failure. Presentation-only
panel layout belongs to the document's separate device store, not this namespace.
Web always supports Ctrl/Command+Enter and Shift+Enter, and suppresses submission
during composition. Questions and forms retain their own input semantics.

The Profile owns four independent `display` fields. With no explicit
`transcript_view`, Web uses `detailed` and Desktop uses `standard`. Choosing
`compact`, `standard`, `detailed` or `verbose` sets the same view on all
devices. `collapse_timing` defaults to `completion` and also accepts
`next-input`. `folded_replies` defaults to `all` and also accepts `final`.
`performance_usage` defaults to `detailed` and also accepts `compact`.
[Settings registration](../../rsi-settings/protocol/README.md) rejects unknown
fields, including `web.enter_submit`, without changing the document.

Enter submits by default, with Shift+Enter inserting a newline. While busy the
primary action uses the chosen delivery; Ctrl/Command+Enter chooses its opposite.
With `mod_enter`, plain Enter inserts a newline and Ctrl/Command+Enter always
chooses the primary action. The alternate delivery is also a touchable action.
