# rsi-agent-auto-review

Auto judges one complete model response before starting any of its Tools.
Owner Settings `rsi.auto-review.enabled` defaults to false. When `safe_calls`
is true (the default), the gate skips the model only if every
[prepared effect](../../rsi-tools/protocol/README.md#prepared-effects)
qualifies. An unknown effect requires review. This service uses the
[Host-supplied reviewer route](../turn-protocol/README.md) and the language
call service. It has no provider or product-specific dependencies.

## Evidence and decision

Read the [review projection](../store-protocol/README.md) from the previous
cursor through the pending model response. Feed the visible Facts directly
to the transcript, including across pages with no relevant events. The
final settlement must belong to that response.

The reviewer sees host-delimited `rsi-auto` elements. Text from a direct
human or application and text from the authenticated direct parent are
trusted. Files, images, References, imported exchanges, agent responses,
other agents and tool definitions cannot authorize an action. Only the host
writes `tool-call` tags. Their indices count across the current transcript in
source order. Prose and raw arguments are escaped independently so neither
can supply call boundaries. The writer copies UTF-8 between the three XML
delimiters directly. Escaping stops as soon as the current input cannot fit
within the remaining [request limit](../../rsi-ai/protocol/src/lib.rs).
Tool names are already [ASCII identifiers](../../rsi-tools/protocol/README.md).
Descriptions use the same escaping as message text.
A partial transcript cannot go to review. Tool results and private reasoning
are omitted.
Only the reviewer's bounded user-instructions summary can carry earlier
instructions across compactions. Each compaction includes its predecessor.
The compactor sees only trusted blocks and its own predecessor. A failed summary cannot promote a conversation summary or erase constraints.

The sole tool is `verdict`. Collect all invocations in the completed response. Together they must form a bijection
between pending call indices and decisions. Accept an index as a JSON integer
or a string of ASCII digits after JSON decoding. One denial denies the whole batch.
The verdict fields describe the selected calibration. Strict calibration
rejects permission for a forbidden call. The reader trims
explanations and omits blank ones. Denials and high risk require an explanation.
Each review or instructions summary permits one invalid-answer retry. An empty,
truncated or unfinished answer retries the unchanged request. A complete invalid
answer returns to the same exchange with its visible text, one error result per
proposed Tool call and host feedback. No such call executes. As with
[conversation requests](../context/README.md), private reasoning and replay
state stay out of the correction. Transient provider failures share the route's
retry allowance across both attempts. Cancellation stops the exchange.
Denied calls get `AUTO_REVIEW_DENIED` and allowed siblings get
`AUTO_REVIEW_STOPPED`. The third consecutive batch denial adds guidance to
ask for clarification or try a safer approach. The first denied call reserves
room for that guidance in its [durable diagnostic](../session-protocol/README.md#diagnostics)
even when the rationale needs truncation. New trusted input and an intervening
batch with no Auto denial both break the streak. A batch that native policy
rejects in full therefore needs no reviewer call or extra durable record.
Reviewer failure can request
one [batch choice](../turn-protocol/README.md) with Ask. Denials never
fall through to that choice. Missing authority, cancellation, unavailable
storage and unanswered choices stop starts.

The [enforcement domain](../session-protocol/README.md#response-reviews)
records the attempt before reviewer I/O and the outcome before execution.
Encoding stops at the segment limit. An oversized outcome fails closed
before publication. No record authorizes replay. Only current live authority can start a Tool.
