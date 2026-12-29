# rsi-agent-todo

This Agent-only plugin owns the authoritative `rsi.todo` v1 domain. Its
exclusive `todo_write` Tool replaces the complete list, including an empty
list to clear it. Each item contains a nonempty single-line `content` and a
`pending`, `in_progress` or `completed` status. Several items may be in progress.
The list admits at most 64 items, 512 UTF-8 bytes per content line and 64 KiB
encoded state. State persists across Turns and resets to `[]` on fork.
Construction and decoding admit immutable items and lists. The list measures
compact JSON only when the maximum escaped size could exceed the byte limit.
The schema describes the UTF-8 byte limit. Its character-count keyword is an
additional coarse bound.

The Tool returns its validated list in canonical field order. It can reuse
the owned input when that representation is already canonical. A pure ToolSettlement
contribution selects successful `todo_write` results, verifies each against the
exact intent and proposes the typed replacement. Identical intent and result
values need only one typed decode. When Tool execution has normalized the
representation, settlement compares the two typed lists. Kernel publishes that state
and ToolResult atomically. This plugin
has no Kernel, Session or Store mutation capability. Its context contribution
and read-only projection consume the same typed domain. Projection validates
the selected list and reuses its immutable JSON when it is already in the
Tool's canonical form. Both outputs normalize positional items, reversed
fields and object-form unit statuses to objects with `content` first and a
string `status`. Empty state contributes no model input or terminal task display.
