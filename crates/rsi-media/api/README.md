# rsi-media-api

The [Media contract](../protocol/README.md) owns the shared domain types and semantics.

Ordinary endpoint and client plugins expose `media/import/2`, `media/read/1`,
and `media/publish-file/1` (plus `StreamingUploadContract` for chunked HTTP
`POST /api/v2/media/publish-file` when `FilePublishContract` is present).
The client installs the Media and file publication proxies together. Server
activation with an available publisher must reserve streaming upload before
exposing the operations. A conflict or admission error fails activation.
Without a publisher the server still serves images and reports file
publication as unavailable.
Import accepts the bounded options-and-source frame defined by the [family contract](../README.md), at most 64 MiB in total; the Media service
owns raster decoding, canonicalization, digest calculation and publication.
`media/publish-file/1` accepts a bounded options-and-verbatim-file frame (at most
32 MiB file bytes plus 1 KiB options) or streams 64 KiB chunks directly through
`FilePublish`, returning the published `FileRef`. Both framed and streaming
metadata must produce [validated publication options](../protocol/README.md)
before the Host hands a payload to a publisher.
The client reserves the exact frame length on the Data lane before copying the
source into the outgoing frame. The frame keeps that reservation through dispatch.
Read accepts an exact canonical `MediaRef` and returns that metadata plus the
separate PNG bytes. Client reads revalidate metadata, length and SHA-256 before
exposing a body, preserving its receive lease through clones and slices.

Both operations use the Data lane. Read admits the measured response under its
32 MiB plus 1 KiB ceiling before encoding. Its separate 64 MiB scratch pool admits the
provider's canonical body before reading, reserving 32 MiB per read so two reads
can overlap. The local backend independently reserves the actual file length,
including its bounded envelope; a caller-declared length cannot replace that
allocation check. The local
backend retains one file allocation; response encoding copies into its separately
reserved wire allocation. Import transfers the admitted source allocation into
Media without copying it. Codec working-memory admission belongs to Media.

Success means immutable publication. A lost import reply is OutcomeUnknown;
the client does not automatically replay. A later Session failure leaves the
published object available for exact-reference reuse. Uploads are not staged,
and this package exposes no deletion or garbage-collection authority.

Tests use generated images and an isolated local CAS, plus malformed-response
and reply-loss fixtures. Native codecs are excluded from the client build.
