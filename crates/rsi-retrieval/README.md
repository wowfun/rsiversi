# Web retrieval

Unreadable or malformed Settings and failed workers have distinct closed errors;
neither is reported as an intentional disable, caller cancellation or bad content.

Retrieval owns two independent choices in `rsi.retrieval` Settings.

| Tool | Default | Other choices |
| --- | --- | --- |
| `web_search` | `disabled` | `exa`, `deepseek-search-api` |
| `web_fetch` | `disabled` | `local`, `deepseek-fetch-api` |

Fresh Agent compositions capture the selected providers in the
`rsi.retrieval.config` Domain, codec 2, before sealing their Tool catalogs.
Disabled Tools are absent. Existing Sessions restore the saved definitions
offline and retain their provider choices. A call requires ToolPolicy
authorization and the matching provider still selected for that Tool.
Disabling or replacing a provider stops new calls to it. Changing Fetch
leaves Search independent and vice versa. Incompatible saved Domains fail
restoration without interpreting an old flag as consent to use a provider.

## Network and work bounds

Model-supplied fetch URLs must be HTTP/S on ports 80 or 443, at most 2 KiB,
without user information. Attributed search links are not network requests and
retain the separate syntactic HTTP/S link contract.
The public-destination broker accepts canonical IP text or lowercase DNS names
with nonempty labels of at most 63 bytes, alphanumeric label edges and no trailing
dot. Its 80/443 port contract is independent of Browser's narrower HTTPS policy.
`PublicDestinationResolver` owns one lazily initialized system resolver per
instance. A Retrieval generation shares one instance across providers;
the public-destination broker owns a separate instance with the same policy.
Retrieval activation performs no DNS initialization. Fetch retains its parsed
HTTP/S URL policy, including absolute DNS names with a trailing dot; the broker
retains its stricter canonical host syntax. Connections repeat complete-answer validation; resolver
reuse supplies only the existing bounded DNS cache, never connection authority.
Canonical destination policy is checked before resolver initialization. Public
IPv4 literals need no DNS; IPv6 literals still require DNS64 discovery.
Each DNS-dependent operation borrows its generation's resolver after successful
initialization. A parsed URL supplies the host and port. An initialization failure
rejects the current DNS-dependent request; a later request may initialize again,
without replaying the failed operation or changing destination policy.
Every DNS answer must be public unicast. IPv4 special-use ranges, IPv6 local,
documentation and transition ranges, and discovered DNS64 translations to
non-public IPv4 are refused. A private per-hop client pins the checked addresses
while preserving HTTP Host and TLS identity. Proxies, cookies, automatic
redirects and automatic decompression are disabled. Local fetch follows at
most five redirects within the original scheme/host/port and validates every
hop. Credential-bearing requests never follow redirects. The HTTP client
disables protocol-level retries for all Retrieval requests.

Each operation has a 30-second deadline including resolution and decoding, a
4 MiB wire limit, 8 MiB decoded limit and 256 KiB extracted UTF-8 text limit.
UTF-8 text borrows an identity response body or reuses the bounded decompression
buffer. The final extracted text owns only its retained prefix.
Wire/decompression overflow fails explicitly; extracted text carries a truncation
flag. HTML is tokenized into text without execution or a DOM. Script, style,
template and noscript content is omitted. Content encodings are identity, gzip
and Brotli; unsupported media types or charsets fail explicitly. UTF-8 and
UTF-16 BOMs and declared supported text charsets are decoded before extraction.
Eight admitted operations share bounded owner-held work. Each network operation
returns through its tracked task. The decoding worker takes ownership of
the same permit, so an abandoned call cannot admit overlapping decoder work.
DNS uses asynchronous
Hickory resolution through the system-configured nameservers and hosts file,
querying both address families. Lookups use absolute names, a two-second attempt
timeout, at most two attempts per server, and a 64-entry TTL cache. DNS64 discovery
uses that same cache and remains mandatory for IPv6 candidates: discovery failure
is closed, with no well-known-prefix-only fallback. Arbitrary NSS plugins are not
used. Cancelling an operation drops its DNS query futures; OS `getaddrinfo` work
cannot retain its admission or delay shutdown. Blocking decoding may finish unused,
retaining admission until actual completion. Shutdown waits for that work. No
started operation is replayed.

## Providers and history

- Local fetch uses the Host's direct HTTP/S connection and no credential.
- Exa search sends a query to `POST https://api.exa.ai/search` with
  `rsi.retrieval/exa`. It uses the first nonblank highlight for each result.
- DeepSeek Search API sends the Tool query, count and `need_content: false`
  to `POST https://api.deepseek.com/v1/tools/search`. It uses summaries
  when available and falls back to snippets. It adds no conversation text,
  original question or model request.
- DeepSeek Fetch API checks the target's public addresses before sending
  the absolute URL, including its query and excluding its fragment, to
  `POST https://api.deepseek.com/v1/tools/fetch`. It returns the page's
  Markdown as external text attributed to the requested URL. The Host pins
  its connection to the API. DeepSeek controls the subsequent page request.

The two paid DeepSeek APIs share the independent `rsi.retrieval/deepseek`
key. Neither uses a signed-in account or a model credential. Each provider
request goes directly to its fixed endpoint, with no automatic retry,
credential fallback or handoff to another provider. Search defaults to
five Exa or ten DeepSeek results and allows up to ten. Entries without a
safe URL or usable text are omitted and counted. Response parsing and
normalized title, URL, date and text fields are bounded.

ToolResults retain versioned structured sources and useful attributed model
text. Human source views derive from the exact recorded Tool intent/result;
history and rendering never refetch a URL. Opening a URL is an explicit user
action. Selecting a provider and storing or removing a retrieval key are
independent configuration operations. Neither sends a provider request.
Listing providers reads the
registered descriptors synchronously under the current configuration grant.
Availability and credential status do not filter the lists.

## Verification

Resolver initialization tests use an in-memory hosts table. Transport tests
exercise real DNS packets, a stalled DNS server and HTTP responses from
loopback listeners. On Windows the default test run opens no network listeners.
Windows CI runs the full retrieval suite with
`cargo test --locked -p rsi-retrieval --lib -- --include-ignored`. Running that
command locally can prompt Windows Firewall for the Cargo test executable.
External fetch, Exa, DeepSeek and model integrations are opt-in.

The ignored `live_public_retrieval_uses_actual_checked_dns_pinning_and_html_extraction`
test requires `RSI_LIVE_RETRIEVAL=1`. It checks loopback rejection and
fetches IANA’s [Example Domains](https://www.iana.org/help/example-domains)
over HTTPS. It checks the page title and a separate body reference to
RFC 2606. This direct check never uses a provider key. An optional
`RSI_LIVE_RETRIEVAL_REPORT` path receives the extracted public page.

On Linux the ignored `live_deepseek_retrieval` integration test in
`cargo test --locked -p rsi --test retrieval -- --ignored --exact live_deepseek_retrieval`
requires `RSI_LIVE_RETRIEVAL_DEEPSEEK=1` and a separate
`RSI_RETRIEVAL_DEEPSEEK_API_KEY` environment value. It uses a temporary
Host and one paid call each for the query “IANA example domains” and
`https://example.com/`. To exercise just one image request, use
`RSI_LIVE_RETRIEVAL_IMAGES=1` for a text query or
`RSI_LIVE_RETRIEVAL_IMAGES=reverse` for a synthetic PNG and normalized crop
passed through local Media and a prepared Step. There is no model request. An optional
`RSI_LIVE_RETRIEVAL_REPORT` path receives only redacted outcomes and counts.

## Image search

DeepSeek accepts one optional query and one optional image with normalized region
bounds. A text-only image search needs a query. A source can be a public URL
checked by the Fetch resolver, or a sha256 digest present in the producing
request. For a digest the provider receives the full canonical PNG as streaming
Base64 and the optional region. Concurrent image bodies share 64 MiB in addition
to Media admission. Exa rejects image searches before reading credentials or media.
RetrievalResult version 2 records the source identity and bounded result image
metadata. History contains no image payload or network capability.
