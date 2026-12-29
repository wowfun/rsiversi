# rsi-api-uds-client

This ordinary native connection plugin supplies ApiClient over a same-user local
transport. The factory binds a typed endpoint path, EndpointId, HostEpoch and
opaque LocalCompatibilityKey. The Profile entry accepts only null configuration.
A native Unix path retains its original bytes, including non-UTF-8 names.
Socket paths must also pass the host standard
library Unix address constructor, including its native length and NUL checks. The product owns their selection and build/launch
policy. This package imports no Service Host process owner or domain implementation.

Each exchange verifies the actual peer UID before HTTP transmission and sends
one HTTP/1 request with the local compatibility fence. It reuses shared connection
[negotiation and admission](../client/README.md), finite/binary/SSE decoding and
uncertain mutation semantics. The shared connection owns the negotiation deadline.
The response source directly owns and polls the Hyper connection; there is no
detached socket driver. Dropping a read or retiring the connection releases that
socket, while a mutation already admitted at the server retains its server owner.
Local client shutdown never stops the independent deployment.
The response owner closes its socket by dropping the connection after HTTP
completion. It does not issue a redundant write shutdown after the peer has
closed; that system call can report NotConnected on Unix even after a complete
valid response. HTTP framing and body failures still fail the exchange.

A launcher can perform the initial connection handshake before the local
plugin activates. The returned factory binds that immutable description to
the exact transport configuration it verified. Each activation owns its own
admission and cancellation state. No socket or business catalog is retained.
A separately configured factory negotiates with the listener on activation.

The local listener closes HTTP/1 after one exchange. Pipelined extra requests
cannot dispatch a second operation and do not roll back an admitted first
mutation. They are no longer interpreted as private-protocol trailing frames.

On Windows the endpoint is a typed pipe name admitted at selection. Configuration also
requires server PID and process creation time. Every exchange uses the
[local transport](../local-transport/README.md) to verify actual server identity
and the current user's SID before transmitting HTTP. Browser closures exclude it.
Tests exercise isolated native listeners, malformed responses, generation and
credential fences, cancellation and ordinary plugin retirement.

The opt-in `test-support` feature records bounded per-exchange setup, response-head
and complete finite-response times. The ignored report benchmark holds an SSE
subscription during finite JSON/binary traffic, reports actual accepted socket
counts and timing distributions, and sets no performance gate. Response-head
latency is the first HTTP response observation, not a body-byte timestamp. It
preserves one socket per exchange, peer-UID checks and mutation uncertainty.
