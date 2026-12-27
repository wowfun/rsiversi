# rsi-user-questions-protocol

A request contains an opaque Host-generation identity, Session and Turn routing
identities, and one to three questions. Each question has a unique identifier,
prompt, and up to eight suggested answers. Ordinary questions permit free text.
An optional `multi_select` flag lets the user pick several suggestions. It
defaults to false and is omitted when false. Selected values appear in display
order, followed by any additional answer, joined with line breaks in the same
single answer string.
A closed review instead carries exactly one display question without suggestions
or multiple selection, an opaque binding and two to eight stable choice identities/labels. Its answer
contains the exact binding and one registered choice, plus optional feedback of
at most 4 KiB; ordinary answer strings cannot settle it. The broker validates
correspondence but assigns no product meaning to choices or bindings.
Request and answer documents are each bounded to 64 KiB and revalidated at their
owning external boundary. Answers correspond to questions in request order.

The synchronous `UserQuestions` contract waits until a valid answer,
cancellation or [Host expiry](../../rsi/service-host/README.md).
The live envelope pairs a request with its optional Unix millisecond
deadline. Holding a live question suspends expiry. A timeout never
manufactures an answer or receipt. Its read/answer control surface exposes only live pending state
and bounded settled receipts. The first valid answer wins; an identical retry
returns the same receipt and conflicting content fails. Dropping a waiter,
cancellation, or provider shutdown removes its pending request. A reconnect
inside the same Host sees the same request. A new Host never reconstructs a
suspended waiter from historical Tool Facts; the Agent Kernel repairs its Turn
as interrupted. Receipt acceptance is live evidence and does not promise that
the Agent already persisted its Tool result.

Creation and decoding admit immutable documents. Request handles share their
contents and encoded length. A receiver still checks Session selection and
unique identities in its own snapshot. The broker matches answer count or
closed review binding and choice against the exact pending request. A receipt
and its waiter share the accepted answer until their independent releases.

An ordinary answer draft admits each line in order, resolving an explicit
suggestion number to the displayed text. A multiple-selection prompt also
accepts a comma-separated list of valid suggestion numbers. Repeated numbers
select the suggestion once. Other input stays verbatim. The 64 KiB limit counts escaped
JSON content, framing and room for a minimal answer to each remaining prompt.
Invalid input leaves the draft at the same question. Closed review selection
takes an explicit choice number and optional feedback in one step.
Prompt, suggestion, and answer content remains verbatim data; terminal consumers
own control-character filtering. The standard CLI applies its terminal renderer
to all these fields, while JSONL preserves them as escaped JSON strings.

Live control clients may subscribe to coalesced changes for a bounded set of
Session identities. A full question read selects one Session. A multi-Session
activity read takes an ordered selection of Session IDs and returns only live
routing identities in Session and request order. Each result refers to the
corresponding Session by index in that same selection. This local projection also
serves approval indicators. It grants no answer authority.
Subscribe before collecting to avoid a lost update. Notifications carry no
payload history; dropping the subscription releases its registrations.
