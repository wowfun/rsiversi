# rsi-session-surfaces-api

Wire contract (`rsi-session-surfaces-api` v2) for observing and reading live,
non-durable Session surfaces owned by [`rsi-session-surfaces`](../session-surfaces/README.md).

`session-surfaces/get/1` (`Data` / `Read`) and `session-surfaces/observe/1`
(`Subscription` / `Read`) require an authenticated caller and validate
access to the named Session through `SessionReadContract` on initial call, active
stream delivery, device revocation, and Session retirement.

The mount validator returns the encoded byte count of the accepted request.
The Host uses this count for the reservation. Shared in-process publications
encode as the same ordered array of surface objects on the wire.

Declarative surfaces carry a validated [`rsi_ui_protocol::UiView`](../ui-protocol/README.md)
(`<= 128 KiB` complete surface envelope, `<= 32` named actions, `<= 64 KiB`
encoded action bindings) paired with closed Host-mediated actions
(`prefill_prompt`, `open_diff`, `copy_text`) and placement (`right_dock_tab` or
`transcript_card`). Each snapshot carries a monotonic per-Session `sequence` and
a strictly monotonic Host-scoped surface `revision` (never reused after unmount
or idle pruning). `session-surfaces/read-workspace-text/1` accepts an optional
`expected_workspace_id` fence. The Host rejects a mismatched registration
and returns `Unavailable` if it cannot resolve a supplied identity. The 8 KiB
request envelope accommodates a 1024-byte path even when every byte needs
a JSON escape. The reply
carries at most 64 KiB of UTF-8 text, ending at a character boundary. Its
encoded bound allows six JSON bytes per text byte plus 8 KiB for the escaped
relative path and envelope. Cold history reads and Host restarts never
synthesize live surfaces on this API.
