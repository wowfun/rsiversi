# rsi-acp-application

The native ApplicationFactory owns ACP stdio, signals and application task cleanup.
It consumes an ACP attachment supplied by the product connection plugin.
`rsi acp` selects this plugin; there is no separate ACP executable.

Each forwarding direction reuses one read buffer after the destination
has flushed. An idle read can be cancelled independently of its peer.
Stdio uses nonblocking duplicated descriptors so cancelling an idle pipe read
does not leave a blocking Tokio stdin worker behind. Redirected regular files
use owned file I/O; retirement drains outstanding file work before releasing
descriptors. Stdout carries only NDJSON; bounded categorical diagnostics use
stderr. The Service backend is supplied through a Local contract, and
Application retirement joins protocol cleanup.

Windows duplicates non-inheritable stdio handles without expanding inherited
access rights or changing pipe modes. Each pipe owns one synchronous
worker. One request and its reply hold the pipe until completion. The
worker signals completion directly. Only cancellation retries
`CancelSynchronousIo`, retaining exclusive access until the reply so that
it cannot affect a subsequent operation. A completed read survives caller
cancellation. Cancellation inside `ReadFile` may discard partial input.
A write holds the pipe across all chunks. Cancelling it retires output
because an accepted frame prefix cannot be replayed. Close interrupts
pending work, waits for its receipt and joins the worker. No
uninterruptible Tokio global stdin worker is created.
Redirected disk handles use owned file I/O and drain outstanding work on close.
Console/device stdio is refused; ACP launches use pipes or regular files. Ctrl-C
and Ctrl-Break retire the same protocol owner. The product supplies a private
resident Service on Windows and Linux. Each stdio attachment proxies one
authenticated local stream after checking the Host epoch and ACP wire descriptor.
Its native backend lives inside the shared Host, with its own attached-session
set and cleanup. Stdio EOF closes the local stream and leaves the Host alive.
The resident backend cancels pending preparation and reaps its private processes
on disconnect. The proxy can exit while this cleanup is in progress. An explicit
`session/close` response waits for the Session's private cleanup.
