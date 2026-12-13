# Reviewed Profile product evidence

`profile-leaf-probe` is a fixture-only Local API client. It reads the explicitly
selected isolated Service Host metadata, verifies the process, and negotiates
that exact deployment over the public Unix client. It derives the deployment
gate through the Service Host owner's `local_compatibility_key`; same-UID transport authentication
remains enforced by the owner. It never opens the grant database or source editor.
Its stdin accepts one bounded catalog or grant operation and stdout returns the
typed result. Browser tests read the authenticated Device from the connection caller
projection and use the probe to grant that exact shared browser owner. Bearer
credentials keep their independent Device identity; configuration authority alone
does not grant source changes.
The probe's Unix transport is unavailable on other platforms; its executable
rejects before reading stdin or consulting Service metadata there.

Build with `cargo build -p rsi-cli --example profile-leaf-probe`. Run `browser.mjs`
with the [shared paired-publication supervisor](../web-product/README.md).
Set `RSI_PROFILE_PROBE` to reuse an explicit paired fixture-build probe; otherwise
it uses the ordinary debug example. Supply
`RSI_PAIRED_BUNDLE` pointing to a complete product publication and an explicit
report directory. It exercises Chromium and Firefox, reviewed publication, local review dismissal, consumed reviews, current-source
refresh after reconnect, stale source, grant revocation, and a narrow viewport.
Completed results are client-local observations, not reconnect recovery evidence.
The browser fixture enters Profile management through the shared Settings window
and reconnects through the document's Disconnect command.
The [Linux Desktop fixture](../desktop-product/README.md) uses the same Local probe to grant and revoke
one exact source operation for its managed Device in the Plugins workspace.
All default evidence uses isolated user state and a deterministic provider.
