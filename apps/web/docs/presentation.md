# Presentation design

`public/logo.svg` is the authoritative graphical brand source embedded into both
the launcher bundle (`/logo.svg`) and the `/document/` workbench bundle.

The owned workbench implements responsive three-pane layout (`leftAside` primary
navigation, `main` conversation/trajectory surface, and `rightAside` workspace
inspector dock) across `1440x900` desktop and `390x844` narrow viewports with
accessible contrast tokens in both light and dark themes, keyed transcript DOM
reconciliation during streaming model updates, and sanitized GFM Markdown /
code-block rendering.

Inline `@` workspace file completion in the composer queries
`files/complete-reference/1/read` (`rsi-session-files` v7) against the attached
Session's authorized workspace, ranking exact filename and prefix matches ahead
of path substrings while excluding hidden dot-segments (unless explicitly
queried) and ignored build/dependency directories (`node_modules`, `.git`,
`target`).

The Settings dialog (`Models & Access`, `Appearance`, and `Plugins & Host Profile`)
drives revision-fenced [Configuration](../../../crates/rsi/configuration-api/README.md),
[Settings](../../../crates/rsi-settings/api/README.md), and paginated `models/list/1`
operations: credential writes wipe password inputs immediately before awaiting
the Host and keep receipts distinct from provider convergence diagnostics and
default model selection. The composer distinguishes persistent Session model
selection (`session/select-model/1`) from single-Turn overrides (`session/submit/7`),
populating reasoning-effort choices from `models/describe/1`.
