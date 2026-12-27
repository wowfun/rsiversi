# rsi-client-composition

This stateless product library declares the standard independent Session,
Workspace, Models, Output, Settings, Media and Session Files client factories and their Local
markers. Native UDS, native HTTP and browser application composition use the same
ordered domain entries. A caller reserving linked plugin names reads the same
ordered declarations without constructing client factories or a Host. Callers add their transport and application plugins and
select the Profile lifetime; this library activates nothing and creates no
Runtime. Domains still own their API descriptors and proxy implementations.
The [Output client](../../rsi-spill/api/README.md) admits a Host without
the optional completed-output cache and returns an unavailable result on reads.

The external-conversation client is an independent authenticated domain proxy.
It publishes configured endpoint selection and exact conversation control without
endpoint launch configuration or local subprocess authority.
