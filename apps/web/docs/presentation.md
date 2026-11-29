# Presentation design

`public/logo.svg` is the authoritative graphical brand source embedded into both
the launcher bundle (`/logo.svg`) and the native [Serve gateway](../../serve/README.md)
(`/rsi-brand/logo.svg`).

By default, the workbench replaces `@deepseek-ai/dsh-client-ui-brand-official`
with the `rsi-dsh-plugin-bridge` brand client module, rendering the RSIversi
logo mark and `RSIversi` document title across navigation, welcome surfaces and
favicons while keeping DeepSeek Harness layout, typography, spacing, theme
tokens and responsive breakpoints (`1440x900` / `1440x960` desktop and `390x844`
narrow viewport) unmodified. Passing `?brand=original` restores the upstream
brand registration for direct visual parity inspection.

Inline `@` workspace file completion in the composer queries `fileReferences/list`
against the attached Session's working directory, ranking exact filename and
prefix matches ahead of path substrings while excluding hidden dot-segments (unless
explicitly queried) and build/dependency directories (`node_modules`, `.git`,
`target`).
