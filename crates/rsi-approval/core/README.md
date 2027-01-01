# rsi-approval

This ordinary plugin owns one ordered answerer registry and the corresponding
approval resolver. Both services are installed together. If either slot
cannot be reserved, activation rolls back both services.
Answerers use their [Meta registration identity](../../rsi-meta/docs/subsystems/runtime-lifecycle.md#transactional-effects).
Loading rollback, lease disposal and generation retirement share the same undo.
The registry uses stable composition order and caches immutable sorted snapshots
until membership or order changes. It snapshots answerer `Arc`s before await, short-circuits on
the first valid answer, and fails closed to a stable default deny when all
answerers abstain.

A cancelled request returns `Cancelled` even when the registry is empty.
An in-flight answerer receives the cancellation token and settles its own
work. The resolver checks cancellation at settlement, discards any late
answer and stops before invoking another answerer. Answerer failures cannot
grant permission. The effect site owns any wall-clock deadline. The resolver
does not detach an answerer or claim its work has stopped before it returns.
