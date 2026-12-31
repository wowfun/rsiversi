# rsi-approval

This ordinary plugin owns one ordered answerer registry and the corresponding
approval resolver. Both services are installed together. If either slot
cannot be reserved, activation rolls back both services.
Registrations borrow an exact Meta RegistrationContext;
Loading rollback, lease disposal and generation retirement share the same undo.
The registry uses stable composition order and caches immutable sorted snapshots
until membership or order changes. It snapshots answerer `Arc`s before await, short-circuits on
the first valid answer, and fails closed to a stable default deny when all
answerers abstain.

Cancellation stops before invoking the next answerer. An already-running
trusted answerer owns its cooperative cancellation behavior. Answerer failures
remain errors and can never become an allow decision; the effect site owns any
wall-clock deadline because the core cannot detach a non-cooperative answerer
while claiming quiescence.
