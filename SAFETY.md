# Developer preview

RSIversi runs model-selected tools and operator-installed plugins with the access
granted to their host process. Use a dedicated workspace and credentials scoped
to the task. Keep recoverable copies of files the process can change.

Choose the Session's sandbox mode and approval policy for each workload. A
full-access command can change anything the operating-system account can change.
Review executable plugins and the capabilities they request before installation.
Enabling an out-of-process external plugin runtime launches a subprocess under
full OS-user access (`DangerFullAccess`) without OS process isolation: any code
executed inside that runtime (including package managers, build scripts, or
activated plugins) can directly read or modify this OS user's RSIversi data
(including `{data}/credentials/credentials.json`), state (including session
databases and tool receipts), and local files. Host-mediated credential APIs
enforce per-item least privilege for cooperative adapters and paired devices,
not OS-level filesystem confinement.
Run untrusted workloads in a separate operating-system account or disposable VM.

Browser device registration grants access to the Host. Treat launch links,
device receipts and the paired browser profile as credentials. Revoke a device
when its user or profile should lose access.
