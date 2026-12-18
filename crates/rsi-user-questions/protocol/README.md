# rsi-user-questions-protocol

A request contains an opaque Host-generation identity, Session and Turn routing
identities, and one to three questions. Each question has a unique identifier,
prompt, and up to eight suggested answers. Ordinary questions permit free text.
A closed review instead carries exactly one display question without suggestions,
an opaque binding and two to eight stable choice identities/labels. Its answer
contains the exact binding and one registered choice, plus optional feedback of
at most 4 KiB; ordinary answer strings cannot settle it. The broker validates
correspondence but assigns no product meaning to choices or bindings.
Request and answer documents are each bounded to 64 KiB and revalidated at their
owning external boundary. Answers correspond to questions in request order.

The synchronous `UserQuestions` contract waits until a valid answer or
cancellation. Its read/answer control surface exposes only live pending state
and bounded settled receipts. The first valid answer wins; an identical retry
returns the same receipt and conflicting content fails. Dropping a waiter,
cancellation, or provider shutdown removes its pending request. A reconnect
inside the same Host sees the same request. A new Host never reconstructs a
suspended waiter from historical Tool Facts; the Agent Kernel repairs its Turn
as interrupted. Receipt acceptance is live evidence and does not promise that
the Agent already persisted its Tool result.

Creating or decoding a request checks its complete wire shape and size once.
An immutable request shares its body and encoded length across broker,
observation and presentation handles. Session selection and uniqueness in a
particular snapshot remain the receiver's responsibility. Answers are checked
on decoding and admission. The broker checks the answer against the exact
pending request before accepting it.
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
