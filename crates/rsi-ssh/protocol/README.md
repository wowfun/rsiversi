# rsi-ssh-protocol

`FilesReadPath` carries one validated Files `PathRead` to the target and returns
one `PathPage`. Path resolution and reading happen on the target. No remote token,
separate scope request or release request is needed for this finite operation.
The client validates the complete page at the transport boundary.

`FilesPresence` sends the selected absolute workspace and one bounded
[query](../../rsi-files/protocol/README.md) to the target in one finite RPC.
The reply carries ordered presence values and no token.

Connection coordinates contain only a bounded DNS name or IP address, an explicit
nonzero port and a bounded account name. SSH aliases, option syntax, URL syntax,
control characters and arbitrary configuration are not accepted. Parsing performs
no DNS lookup or filesystem access and confers no connection authority.

Pinned host keys retain canonical base64 SSH public-key wire bytes and expose a
SHA-256 fingerprint. Accepted forms are Ed25519, RSA (2048 through 8192 significant
modulus bits) and ECDSA nistp256/nistp384/nistp521. Lengths, SSH strings, matching
algorithm/curve names and complete wire consumption are checked before retention.
OpenSSH verifies the cryptographic signature during connection. RSA host signatures
use SHA-2. Unknown algorithms and certificates are unsupported; there is no trust
on first use or DNS-based trust fallback.

The helper wire uses a fixed 32-byte versioned header and fragments no larger than
16 KiB. Epoch, kind, flags, correlation/channel identity, sequence and body length
are validated before body allocation. A mismatched epoch never admits a body.
Ordinary request/reply messages can be fragmented; each reassembled message has a
2 MiB ceiling. Control request/reply frames are complete and at most 1 KiB.
Heartbeat, heartbeat acknowledgement and close have no body. Stream credit frames
carry one through four frame credits and a nonzero grant sequence; each data frame
consumes one credit independently of its byte length. This bounds tiny-fragment
queues as well as byte queues. Transport owners enforce aggregate budgets, ordered
message/channel sequences and reserved control scheduling; framing alone does not
establish those lifecycle or latency guarantees.

`rsi.ssh.helper` describes this interface independently of any application build.
Its explicit name and version identify the binary header, discriminants, codecs,
framing constants and request/reply models. Frame golden and decoding tests cover
that contract. Published helper packages require this descriptor; the product
checks it again when opening a new connection.

Reserved control payloads admit only terminate, PTY resize and Files
release. They reject unknown operations/fields and validate nonzero identities and
bounded dimensions at the transport boundary. This is transport admission, not
proof that the process or handle belongs to the caller.
Resize uses the Process owner's `PtySize` validation so reserved admission and
native resize cannot diverge on accepted dimensions.

Execution preparation uses normalized POSIX paths and the Sandbox/Process owners'
argument and environment budgets. Environment values and frame/reply payloads
are never included in Debug.
Prepared identities and stream coordinates are connection-local routing data; they
cannot reconstruct an Execution lease. Start options preserve the native 4 MiB
batch stdin bound; those bytes travel over an already reserved credited stream,
not inside a 2 MiB ordinary RPC. Output capture retains native byte coordinates so
a bounded tail that has advanced cannot be presented as complete lossless output.
On receipt, the frame decoder applies the offset and payload together to the
Process tail. The tail checks offset continuity and overflow before any change.
Initialization charges each selector together with the combined bytes returned by
[target program validation](../../rsi-execution/core/README.md). Resolved children
retain their target-selected account environment.
Normal helper children reject notify/watchdog, DBus and SSH-agent environment keys;
the helper lifecycle notifier retains those capabilities separately.
SSH program environments also reject `LD_*`. These variables act on the native
dynamic loader before the Sandbox wrapper establishes confinement; explicit child
environment selection must not become a preload hook on that outer wrapper.

Initialization explicitly selects whether to expose the built-in `apply_patch`
`workspace_context` and `directory_picker` programs. These selectors are reserved and cannot be replaced
by the ordinary program map. Each enabled selector counts against the same
128-program bound and resolves to the leased helper image, with an empty child
environment.

Preparation carries an explicit source-reader choice, valid only for ReadOnly
pipes. This selects the pinned Sandbox view; a program name or marker does not
implicitly change confinement. The reply's enforcement evidence must confirm
read-only Host scratch and isolated networking.
Preparation failures use the existing closed `Failure` categories. A typed
native Sandbox cause maps to Invalid, Capacity, Unsupported or Io; its local
diagnostic does not enter the helper wire.

`CACHE_CONTENTION_EXIT_CODE` is the shared process-exit contract for refused
cache-writer admission. Clients classify it only after the child is reaped;
other startup failures do not imply contention or authorize replay.

Helper version 7 resolves a [bounded directory list](../../rsi-execution/protocol/README.md)
in one `canonicalize` request. Both `paths` arrays have equal, nonzero
length. The `directories` reply preserves candidate order. A slot holds a
canonical target path or null when that directory is absent, inaccessible
or not a directory. A malformed path or mismatched count invalidates the
message. Transport failures remain errors for the whole request.

The helper carries ordered `extra_workspaces` in ordinary process
preparations and enforcement evidence. Each path obeys the target absolute
path grammar and counts toward the preparation limit. At most 16 additional
paths can arise when an existing Session's creation folder was removed.
