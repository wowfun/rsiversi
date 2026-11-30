# rsi-media

`rsi-media` owns durable content-addressed image references. The
[`rsi-media-protocol`](protocol/README.md) package defines immutable refs and
backend/service contracts. The ordinary [`rsi-media`](core/README.md) plugin
decodes bounded raster inputs, discards source metadata, converts the first
frame to RGBA8, encodes canonical PNG bytes, and publishes only after its
backend commits. Canonical encoding writes through the same 32 MiB output
bound, so rejection does not first allocate an unbounded encoded PNG.
Callers may tighten the canonical byte bound and require a source MIME type
through `ImageImportOptions`. The decoder checks the actual source format against
that declaration, and the bounded encoder enforces the tightened limit before
any backend publication. A result-wide budget can pass its remaining bytes for
each successive import. A failed later import does not delete earlier CAS objects.
[`rsi-media-local`](local/README.md) provides a local immutable
CAS; [`rsi-media-testkit`](testkit/README.md) provides memory storage.

The public ref deliberately carries no normalizer version. Any change to final
bytes produces a new identity. Audio, video, URL fetches, CLI export, and garbage
collection are outside the current contract.

Verbatim file attachments have a separate `FileRef`: the SHA-256 of the exact
bytes, a portable leaf filename, and the exact length. They do not pass through
image codecs. `FileRead` verifies a published object with bounded working memory
and resolves its local read path without loading its contents. `FilePublish`
publishes verbatim files into `{data}/attachments/files/<shard>/<sha256>/<name>`
via private `.staging/` temporary files with a 32 MiB per-file ceiling and a
2 GiB / 4,096-object namespace cap; successful verification does not copy or republish the object.
The [local reader and writer](local/README.md) consume an explicit immutable file namespace.
The same profile mount can supply already normalized image objects. Media
reads preserve the publisher's exact encoded bytes and identity across Session
admission, provider preparation and recovery.
File references do not grant filesystem access or select a filesystem root.

The ordinary Media API endpoint and client plugins expose independent import,
canonical-reference reads, and verbatim file publication (`media/publish-file/1`
plus streaming HTTP `POST /api/v2/media/publish-file`). Remote image upload is bounded to a 64 MiB frame,
including import options; the canonical image bound remains 32 MiB, and verbatim
file publication is bounded to 32 MiB per file.
`media/import/2` carries a two-byte big-endian options length, up to 1024 bytes
of JSON `ImageImportOptions`, followed by the source bytes. Reads remain version 1.

Transient PNG evidence uses `normalize_artifact_png`: decode and bound the input,
normalize its canonical bytes, and return bytes without any Media reference or
backend publication. The caller owns its storage, access control and lifetime.
This port limits source bytes to 4 MiB, pixels to 1280×720 and output to 512 KiB.
