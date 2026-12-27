# Read two files in one TypeScript call

Use a separate tutorial workspace. In a writable Host Profile, set
`program-runtime` to `{"node":"/absolute/path/to/node"}` with your
[Node executable](../../../crates/rsi-node/core/README.md). Enable the runtime,
save the Profile and restart the Host. Select the `ptc` Agent preset and
the read-only sandbox before creating the Session.

Save `{"n":19}` in `left.json` and `{"n":23}` in `right.json` in the tutorial
workspace. Copy [ptc-collect](skills/ptc-collect/SKILL.md) into
`.agents/skills/ptc-collect/SKILL.md` there. Ask the Agent to use
`$ptc-collect`. Review the proposed `run_code` call and the two reads
if prompted. Expand the tool result to check the total of 42.
The [program contract](../../../crates/rsi-agent/program/README.md)
explains the SDK, permissions and cancellation.

For a keyless browser check, use the [paired Web fixture](../../../fixtures/rsi/web-product/README.md)
and run `RSI_TEST_NODE=/absolute/node RSI_WEB_REPORT=/new/report node fixtures/rsi/web-product/ptc-verify.mjs`.
