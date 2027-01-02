# rsi-ui-api

Authenticated UI operations bind a semantic export scope through an explicitly
injected `UiTargetBinder`. Only trusted `ApiContext.origin` enters that binder;
request JSON cannot supply a Context, Local contract key or caller authority.
The binder receives the logical bundle and surface names to select observation
sources. These names grant no access. Each binding owns a real Meta target
and its domain dependencies. One owner is transferred with the binding.
After admitted actions have drained, closing the binding retires the target
once and awaits its cleanup. Dropping an unclosed binding also retires the
target synchronously. Its owner must finish cleanup if that waiter disappears.
The generic adapter imports no Session or application implementation.

The binder authorizes catalog reads for the requested origin and scope. A
catalog read runs inside the registry's read invocation. Its cancellation on
retirement, credential revocation or caller drop also ends the lookup. The
lookup releases its temporary access without creating a target. The registry returns logical bundle/surface names
in pages of at most 64 entries. Continuations carry no authority. Observe
independently authorizes and binds fresh targets and multiplexes up to 16 presentations in one subscription
per authenticated origin and application nonce. There are at most 16 such
applications per adapter, also subject to registry and UI admission. A nonce
is a lifetime/replay fence, not an authentication credential. Disconnect,
revocation and registration retirement close presentations, drain admitted UI
actions, then release target owners. Failed initial binding releases all earlier
bindings. Observation holds no domain read lease between snapshots. Each selection owns
one presentation for the subscription lifetime. The initial sequence follows
request order. After that, a model change or action settlement wakes only its
own selection. A slow reader observes the latest state when a slot is available.

Each item carries a full validated model and one optional current input ticket.
Tickets use the existing native/Worker 128-bit entropy source, so receiving an
earlier item cannot predict an input ticket for a model not yet delivered.
The ticket is bound to trusted origin, application, presentation epoch and displayed
revision. The server atomically consumes it before UI action admission, including
capacity failure. Each presentation owns its current ticket or busy state.
Duplicate or stale tickets return unknown outcome without executing again. No mutation is
automatically replayed. API dispatch admission and authentication precede body
reception; failures there cannot consume a ticket which has not been received.
After settlement, a new item may issue a fresh ticket for the current model.
Diagnostic-only status changes preserve an unconsumed ticket and do not resend
an identical model/ticket pair. Revision changes and consumed-ticket settlement
still publish the current input state, including the absence of a ticket while busy.

One stream item occupies at most 132 KiB including its envelope; snapshot byte
and count leases remain attached to transmitted JSON until its last reader drops.
The [registry handoff](../../rsi-api/protocol/README.md) reserves its single
slot before polling the observer. UI keeps no second queue. The observer skips
unchanged deliveries and admits just the bytes of the outgoing JSON before
allocating its buffer.
The server frames the immutable validated snapshot directly. It never decodes
a model to forward it. An unchanged status needs no output capacity, even when
other readers hold the whole subscription budget. After decoding and validating
an item, the client releases its encoded input and returns only the typed item. The observer retains the first presentation
identity and latest revision for each selection.

Source reads use a separate binary window of at most 64 KiB, checked against
the exact presentation, revision and exposed source name. Return the source
buffer directly under the [finite delivery rules](../../rsi-api/protocol/README.md).
The length in the JSON reply excludes unused backing capacity.
Bindings and
application slots remain owned through asynchronous retirement, even if the
caller drops the response waiter. A producer error waits for that cleanup.
Dropping the source fences input immediately and leaves cleanup with the
adapter, which joins it on close.

Run `cargo test -p rsi-ui-api` for public dispatch, replay, retirement and retention
checks. Product target bindings, native module and browser tests provide separate
integration evidence.

`UiClient` requires all exact operation descriptors from its negotiated API client.
It validates received model identities, monotonic presentation revisions and source
windows. It sends each action once and preserves transport unknown-outcome errors;
automatic reconnect or mutation replay is never hidden in the client adapter.
