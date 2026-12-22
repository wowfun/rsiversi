use getrandom::fill;
use rsi_api_protocol::{EndpointId, HostEpoch};
use rsi_host_paths::HostPaths;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
#[cfg(not(windows))]
use std::fs::OpenOptions;
use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use thiserror::Error;

/// Service Host wire protocol epoch.
pub const SERVICE_HOST_PROTOCOL_EPOCH: u32 = 11;

const OWNER_DIRECTORY: &str = "session-host";
const OWNER_LOCK_FILE: &str = "owner.lock";
const OWNER_METADATA_FILE: &str = "owner.json";
const OWNER_LOG_FILE: &str = "owner.log";
const FALLBACK_RUNTIME_DIRECTORY: &str = "runtime";
#[cfg(unix)]
const SOCKET_FILE: &str = "host.sock";

/// Active owner execution mode.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostOwnerMode {
    /// Private in-process owner without an endpoint.
    Embedded,
    /// Explicit foreground/background daemon with a same-user endpoint.
    Daemon,
}

/// Supported daemon-control signals after PID start-token verification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostSignal {
    /// Ask the daemon to drain and shut down.
    Stop,
    /// Immediately terminate a stuck daemon after exact generation validation.
    ForceStop,
    /// Ask the daemon to rebuild its complete Profile source program.
    Reload,
}

/// Admitted installation source, distinct from artifact and home identity.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InstallationOrigin {
    /// Validated installation record identity.
    pub id: String,
    /// Canonical source prefix, not the runtime-copy directory.
    pub prefix: PathBuf,
}
type OriginResolver = fn() -> Option<InstallationOrigin>;
static ORIGIN_RESOLVER: std::sync::OnceLock<OriginResolver> = std::sync::OnceLock::new();
static INSTALLATION_ORIGIN: std::sync::OnceLock<Option<InstallationOrigin>> =
    std::sync::OnceLock::new();
/// Registers admission before any Host is created; registration performs no I/O.
pub fn set_installation_origin_resolver(resolver: OriginResolver) -> Result<(), ServiceHostError> {
    if INSTALLATION_ORIGIN.get().is_some() {
        return Err(ServiceHostError::Invalid(
            "installation origin already resolved".into(),
        ));
    }
    ORIGIN_RESOLVER
        .set(resolver)
        .map_err(|_| ServiceHostError::Invalid("installation origin resolver already set".into()))
}
/// Resolves the launcher's admitted provenance at most once, when a Host needs it.
pub fn installation_origin() -> Option<&'static InstallationOrigin> {
    INSTALLATION_ORIGIN
        .get_or_init(|| ORIGIN_RESOLVER.get().and_then(|resolve| resolve()))
        .as_ref()
}
impl InstallationOrigin {
    /// Checks structural bounds; the launcher owns record and executable admission.
    pub fn validate(&self) -> Result<(), ServiceHostError> {
        rsi_counters::observe!(Verification);
        if self.id.len() != 32
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !self.prefix.is_absolute()
            || self
                .prefix
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
            || rsi_counters::observe!(Budgets, self.prefix.as_os_str().len() > 4096)
        {
            return Err(ServiceHostError::Invalid(
                "invalid installation origin".into(),
            ));
        }
        Ok(())
    }
}

/// Strict recoverable process-owner description.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HostOwnerMetadata {
    /// Schema revision.
    pub format: u8,
    /// Owning process id.
    pub pid: u32,
    /// Platform process-start token fencing PID reuse.
    pub process_start_token: String,
    /// Embedded or daemon ownership.
    pub mode: HostOwnerMode,
    /// Exact launch identity.
    pub launch_key: String,
    /// Canonical config/data/state authority set; absent in older lifecycle records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_authority: Option<String>,
    /// Digest of the currently accepted Service Profile sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_revision: Option<String>,
    /// Validated original installation, when known; never inferred from build id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation: Option<InstallationOrigin>,
    /// Exact wire protocol epoch.
    pub protocol_epoch: u32,
    /// Diagnostic identity read from an earlier live owner.
    #[serde(default, skip_serializing)]
    pub product_build: Option<String>,
    /// Random process generation.
    pub host_epoch: HostEpoch,
    /// Persistent deployment identity; absent only in legacy lifecycle metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_id: Option<EndpointId>,
    /// Published endpoint for daemon mode only.
    pub socket_path: Option<PathBuf>,
}

impl HostOwnerMetadata {
    /// Builds and validates metadata for the current process.
    pub fn current(
        mode: HostOwnerMode,
        launch_key: impl Into<String>,
        host_epoch: HostEpoch,
        endpoint_id: EndpointId,
        socket_path: Option<PathBuf>,
    ) -> Result<Self, ServiceHostError> {
        let metadata = Self {
            format: 4,
            pid: std::process::id(),
            process_start_token: current_process_start_token()?,
            mode,
            launch_key: launch_key.into(),
            home_authority: None,
            service_revision: None,
            installation: installation_origin().cloned(),
            protocol_epoch: SERVICE_HOST_PROTOCOL_EPOCH,
            product_build: None,
            host_epoch,
            endpoint_id: Some(endpoint_id),
            socket_path,
        };
        metadata.validate()?;
        Ok(metadata)
    }

    /// Validates all durable bounds and cross-field invariants.
    ///
    /// This deliberately does not require compatibility with the reading
    /// executable. Lifecycle clients must be able to inspect an older live
    /// generation after their own binary has been replaced.
    pub fn validate(&self) -> Result<(), ServiceHostError> {
        rsi_counters::observe!(Verification);
        if !matches!(
            (self.format, &self.endpoint_id),
            (1, None) | (2..=4, Some(_))
        ) {
            return Err(ServiceHostError::Invalid(
                "unsupported Service Host owner metadata format".into(),
            ));
        }
        validate_process_identity(self.pid, &self.process_start_token)?;
        if let Some(origin) = &self.installation {
            origin.validate()?;
        }
        if self.format < 4 && (self.format == 3) != self.installation.is_some() {
            return Err(ServiceHostError::Invalid(
                "installation provenance differs from the earlier owner format".into(),
            ));
        }
        validate_launch_key(&self.launch_key)?;
        for digest in [&self.home_authority, &self.service_revision]
            .into_iter()
            .flatten()
        {
            validate_launch_key(digest)?;
        }
        if self.protocol_epoch == 0 {
            return Err(ServiceHostError::Invalid(
                "Service Host protocol epoch must be nonzero".into(),
            ));
        }
        match (self.mode, &self.socket_path) {
            (HostOwnerMode::Embedded, None) => {}
            (HostOwnerMode::Daemon, Some(path)) => validate_socket_path(path)?,
            _ => {
                return Err(ServiceHostError::Invalid(
                    "only daemon metadata may publish exactly one socket path".into(),
                ));
            }
        }
        Ok(())
    }

    /// Returns whether the local transport format can be negotiated.
    /// Required operation descriptors are checked by each client after connecting.
    pub fn is_compatible_with_current(&self) -> Result<bool, ServiceHostError> {
        self.validate()?;
        Ok(self.compatible())
    }

    fn compatible(&self) -> bool {
        matches!(self.format, 2..=4) && self.protocol_epoch == SERVICE_HOST_PROTOCOL_EPOCH
    }

    fn decode(bytes: &[u8]) -> Result<Self, ServiceHostError> {
        rsi_counters::observe!(Serialization);
        let metadata: Self = serde_json::from_slice(bytes)
            .map_err(|error| ServiceHostError::Invalid(error.to_string()))?;
        metadata.validate()?;
        Ok(metadata)
    }
}

pub(crate) fn validate_process_identity(pid: u32, token: &str) -> Result<(), ServiceHostError> {
    rsi_counters::observe!(Verification);
    let native = !token.is_empty()
        && rsi_counters::observe!(Budgets, token.len() <= 20)
        && token.bytes().all(|byte| byte.is_ascii_digit())
        && token.parse::<u64>().is_ok();
    if pid == 0 || !(native || token == format!("process-{pid}")) {
        return Err(ServiceHostError::Invalid("invalid process identity".into()));
    }
    Ok(())
}

/// Validates a bounded local launch key or canonical home authority.
pub fn validate_launch_key(value: &str) -> Result<(), ServiceHostError> {
    rsi_counters::observe!(Verification);
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(ServiceHostError::Invalid(
            "Host launch key must be 64 lower-case hexadecimal bytes".into(),
        ));
    }
    Ok(())
}

/// Returns whether the metadata still names the same live process generation.
pub fn owner_process_is_current(metadata: &HostOwnerMetadata) -> Result<bool, ServiceHostError> {
    process_generation_is_current(metadata.pid, &metadata.process_start_token)
}

pub(crate) fn process_generation_is_current(
    pid: u32,
    process_start_token: &str,
) -> Result<bool, ServiceHostError> {
    #[cfg(target_os = "linux")]
    {
        Ok(live_process_start_token(pid)?.is_some_and(|token| token == process_start_token))
    }
    #[cfg(windows)]
    {
        let process = match rsi_process_native::ProcessHandle::open(pid) {
            Ok(process) => process,
            Err(error) if error.raw_os_error() == Some(87) => return Ok(false),
            Err(error) => return Err(io_error(error)),
        };
        Ok(rsi_counters::observe!(
            Verification,
            process.identity().start_token == process_start_token
        ) && rsi_counters::observe!(
            Verification,
            process.identity().user_sid
                == rsi_process_native::current_user_sid().map_err(io_error)?
        ) && process.is_running().map_err(io_error)?)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (pid, process_start_token);
        Err(ServiceHostError::Unsupported)
    }
}

/// Signals an exact daemon generation only after rechecking its start token.
pub fn signal_owner(
    metadata: &HostOwnerMetadata,
    signal: HostSignal,
) -> Result<(), ServiceHostError> {
    signal_generation(
        metadata.pid,
        &metadata.process_start_token,
        metadata.mode,
        signal,
    )
}

pub(crate) fn signal_generation(
    pid: u32,
    process_start_token: &str,
    mode: HostOwnerMode,
    signal: HostSignal,
) -> Result<(), ServiceHostError> {
    if mode != HostOwnerMode::Daemon {
        return Err(ServiceHostError::Invalid(
            "only a daemon owner accepts Host lifecycle signals".into(),
        ));
    }
    #[cfg(target_os = "linux")]
    {
        let raw_pid = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .ok_or_else(|| ServiceHostError::Invalid("owner PID is out of range".into()))?;
        let pidfd = rustix::process::pidfd_open(raw_pid, rustix::process::PidfdFlags::empty())
            .map_err(|error| {
                ServiceHostError::Io(format!("failed to open Service Host owner pidfd: {error}"))
            })?;
        if live_process_start_token(pid)?.is_none_or(|token| token != process_start_token) {
            return Err(ServiceHostError::Invalid(
                "owner PID no longer has the recorded process start token".into(),
            ));
        }
        let signal = match signal {
            HostSignal::Stop => rustix::process::Signal::TERM,
            HostSignal::ForceStop => rustix::process::Signal::KILL,
            HostSignal::Reload => rustix::process::Signal::HUP,
        };
        rustix::process::pidfd_send_signal(pidfd, signal).map_err(|error| {
            ServiceHostError::Io(format!("failed to signal Service Host owner: {error}"))
        })?;
        Ok(())
    }
    #[cfg(windows)]
    {
        if signal != HostSignal::ForceStop {
            return Err(ServiceHostError::Invalid(
                "graceful control requires Lifecycle v1".into(),
            ));
        }
        let expected = rsi_process_native::ProcessIdentity {
            pid,
            start_token: process_start_token.to_owned(),
            user_sid: rsi_process_native::current_user_sid().map_err(io_error)?,
        };
        let process =
            rsi_process_native::ProcessHandle::for_termination(&expected).map_err(io_error)?;
        process.terminate(1).map_err(io_error)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (pid, process_start_token, signal);
        Err(ServiceHostError::Unsupported)
    }
}

/// Frozen persistent and runtime paths for one canonical standard Host identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServiceHostPaths {
    config_owner_directory: PathBuf,
    data_owner_directory: PathBuf,
    owner_directory: PathBuf,
    owner_lock: PathBuf,
    owner_metadata: PathBuf,
    owner_log: PathBuf,
    runtime_directory: PathBuf,
    socket: PathBuf,
}

fn canonical_home(directory: &Path) -> Result<PathBuf, ServiceHostError> {
    let home = directory
        .parent()
        .expect("owner directory is a child of its home");
    fs::canonicalize(home).map_err(io_error)
}

fn home_authority(roots: &[PathBuf; 3]) -> String {
    rsi_counters::observe!(Hashing);
    let mut digest = Sha256::new();
    digest.update(b"rsi.home-authority.v2\0");
    for root in roots {
        let bytes = root.as_os_str().as_encoded_bytes();
        digest.update((bytes.len() as u64).to_be_bytes());
        digest.update(bytes);
    }
    hex::encode(digest.finalize())
}

impl ServiceHostPaths {
    fn map_homes<'a, T>(
        &'a self,
        select: impl Fn(&'a Path) -> Result<T, ServiceHostError>,
    ) -> Result<[T; 3], ServiceHostError> {
        Ok([
            select(&self.config_owner_directory)?,
            select(&self.data_owner_directory)?,
            select(&self.owner_directory)?,
        ])
    }

    /// Current authority of the selected config/data/state roots, independent of applications.
    /// Homes must already exist; callers may acquire the startup coordinator first.
    pub fn home_authority(&self) -> Result<String, ServiceHostError> {
        Ok(home_authority(&self.map_homes(canonical_home)?))
    }

    /// Resolves persistent paths without depending on a login-session runtime directory.
    pub fn from_host_paths(paths: &HostPaths) -> Result<Self, ServiceHostError> {
        Self::from_host_paths_with_runtime(paths, None)
    }

    /// Resolves paths with an explicit runtime root, primarily for deterministic hosts and tests.
    pub fn from_host_paths_with_runtime(
        paths: &HostPaths,
        xdg_runtime_directory: Option<&Path>,
    ) -> Result<Self, ServiceHostError> {
        let owner_directory = paths.state().join(OWNER_DIRECTORY);
        let runtime_directory = xdg_runtime_directory.map_or_else(
            || owner_directory.join(FALLBACK_RUNTIME_DIRECTORY),
            |root| root.join("rsi").join(state_root_digest(paths.state())),
        );
        #[cfg(unix)]
        let (runtime_directory, socket) = {
            let socket = runtime_directory.join(SOCKET_FILE);
            if xdg_runtime_directory.is_none()
                && std::os::unix::net::SocketAddr::from_pathname(&socket).is_err()
            {
                let uid = rustix::process::geteuid().as_raw();
                let digest = state_root_digest(paths.state());
                let directory = Path::new("/tmp").join(format!("rsi-{uid}-{digest}"));
                let socket = directory.join(SOCKET_FILE);
                (directory, socket)
            } else {
                (runtime_directory, socket)
            }
        };
        #[cfg(windows)]
        let socket = PathBuf::from(format!(
            r"\\.\pipe\rsi-{}",
            state_root_digest(paths.state())
        ));
        Ok(Self {
            config_owner_directory: paths.config().join(OWNER_DIRECTORY),
            data_owner_directory: paths.data().join(OWNER_DIRECTORY),
            owner_lock: owner_directory.join(OWNER_LOCK_FILE),
            owner_metadata: owner_directory.join(OWNER_METADATA_FILE),
            owner_log: owner_directory.join(OWNER_LOG_FILE),
            owner_directory,
            runtime_directory,
            socket,
        })
    }

    /// Persistent directory containing the lease and recoverable metadata.
    pub fn owner_directory(&self) -> &Path {
        &self.owner_directory
    }

    /// Persistent owner lease path.
    pub fn owner_lock(&self) -> &Path {
        &self.owner_lock
    }

    /// Recoverable owner metadata path.
    pub fn owner_metadata(&self) -> &Path {
        &self.owner_metadata
    }

    /// Detached daemon log path.
    pub fn owner_log(&self) -> &Path {
        &self.owner_log
    }

    /// Opens the private detached log for append under startup coordination.
    #[cfg(windows)]
    pub fn open_owner_log(&self) -> Result<File, ServiceHostError> {
        let directory =
            rsi_files_native_fs::open_absolute_directory_no_follow(self.owner_directory())
                .map_err(io_error)?;
        directory
            .open_private_append_file(Path::new(OWNER_LOG_FILE))
            .map_err(io_error)
    }

    /// Opens the private detached log for append under startup coordination.
    #[cfg(unix)]
    pub fn open_owner_log(&self) -> Result<File, ServiceHostError> {
        use std::os::unix::fs::OpenOptionsExt as _;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.owner_log())
            .map_err(io_error)?;
        admit_private_writer(&file, &file.metadata().map_err(io_error)?)?;
        Ok(file)
    }

    /// Private runtime directory containing the published endpoint.
    pub fn runtime_directory(&self) -> &Path {
        &self.runtime_directory
    }

    /// Published daemon endpoint.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Derives the sibling Lifecycle v1 endpoint paths for this Host.
    #[must_use]
    pub fn lifecycle(&self) -> Self {
        let mut paths = self.clone();
        paths.socket = lifecycle_endpoint(&self.socket);
        paths
    }

    pub(crate) fn sibling(&self, name: &str) -> Result<Self, ServiceHostError> {
        let mut paths = self.clone();
        paths.socket = sibling_endpoint(&self.socket, name)?;
        Ok(paths)
    }

    /// Validates that this process's preferred endpoint can be bound.
    ///
    /// Metadata readers do not need this check because a live daemon's recorded
    /// endpoint, rather than the reader's environment-derived candidate, is
    /// authoritative.
    pub fn validate_daemon_endpoint(&self) -> Result<(), ServiceHostError> {
        rsi_counters::observe!(Verification);
        validate_socket_path(&self.socket)
    }

    /// Reads and strictly validates recoverable metadata when present.
    pub fn read_metadata(&self) -> Result<Option<HostOwnerMetadata>, ServiceHostError> {
        let Some(bytes) = self.read_owner_bytes()? else {
            return Ok(None);
        };
        let metadata = HostOwnerMetadata::decode(&bytes)?;
        self.validate_home_authority(metadata.home_authority.as_deref())?;
        Ok(Some(metadata))
    }

    /// Reads only the frozen lifecycle identity, ignoring evolving product fields.
    #[cfg(any(unix, windows))]
    pub fn read_lifecycle_identity(
        &self,
    ) -> Result<Option<crate::LifecycleIdentity>, ServiceHostError> {
        let Some(bytes) = self.read_owner_bytes()? else {
            return Ok(None);
        };
        self.decode_lifecycle(&bytes).map(Some)
    }

    /// Discovers product compatibility and lifecycle identity in one publication.
    #[cfg(any(unix, windows))]
    pub fn read_lifecycle_owner(&self) -> Result<Option<crate::LifecycleOwner>, ServiceHostError> {
        let Some(bytes) = self.read_owner_bytes()? else {
            return Ok(None);
        };
        let owner = match HostOwnerMetadata::decode(&bytes) {
            Ok(metadata) => {
                self.validate_home_authority(metadata.home_authority.as_deref())?;
                if metadata.compatible() {
                    crate::LifecycleOwner::Compatible(metadata)
                } else {
                    crate::LifecycleOwner::LifecycleOnly(metadata.into())
                }
            }
            Err(_) => crate::LifecycleOwner::LifecycleOnly(self.decode_lifecycle(&bytes)?),
        };
        Ok(Some(owner))
    }

    #[cfg(any(unix, windows))]
    fn decode_lifecycle(&self, bytes: &[u8]) -> Result<crate::LifecycleIdentity, ServiceHostError> {
        rsi_counters::observe!(Serialization);
        let identity: crate::LifecycleIdentity = serde_json::from_slice(bytes)
            .map_err(|error| ServiceHostError::Invalid(error.to_string()))?;
        identity.validate()?;
        self.validate_home_authority(identity.home_authority.as_deref())?;
        Ok(identity)
    }

    fn validate_home_authority(&self, authority: Option<&str>) -> Result<(), ServiceHostError> {
        rsi_counters::observe!(Verification);
        if let Some(authority) = authority
            && self.home_authority()?.as_str() != authority
        {
            return Err(ServiceHostError::Invalid(
                "the active Service Host belongs to a different config/data/state home set".into(),
            ));
        }
        Ok(())
    }

    fn read_owner_bytes(&self) -> Result<Option<Vec<u8>>, ServiceHostError> {
        #[cfg(windows)]
        let opened = (|| {
            let directory =
                rsi_files_native_fs::open_absolute_directory_no_follow(&self.owner_directory)?;
            let file = rsi_files_native_fs::open_relative_file_no_follow(
                &directory,
                Path::new(OWNER_METADATA_FILE),
            )?;
            rsi_files_native_fs::verify_private_file(&file)?;
            Ok::<_, io::Error>(file)
        })();
        #[cfg(not(windows))]
        let opened = {
            let mut options = OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.custom_flags(
                    libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY,
                );
            }
            options.open(&self.owner_metadata)
        };
        let file = match opened {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(error)),
        };
        // Atomic publication may already have replaced this name. Windows checks
        // the opened file type during no-follow acquisition.
        #[cfg(not(windows))]
        if !file.metadata().map_err(io_error)?.is_file() {
            return Err(ServiceHostError::Invalid(
                "owner metadata is not a regular file".into(),
            ));
        }
        let mut bytes = Vec::new();
        file.take(16 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        rsi_counters::observe!(Budgets);
        if bytes.len() > 16 * 1024 {
            return Err(ServiceHostError::Invalid(
                "owner metadata exceeds 16 KiB".into(),
            ));
        }
        Ok(Some(bytes))
    }
}

pub(crate) fn lifecycle_endpoint(endpoint: &Path) -> PathBuf {
    #[cfg(unix)]
    {
        endpoint.with_file_name("control")
    }
    #[cfg(windows)]
    {
        let mut name = endpoint.as_os_str().to_owned();
        name.push("-control");
        name.into()
    }
}

pub(crate) fn sibling_endpoint(endpoint: &Path, name: &str) -> Result<PathBuf, ServiceHostError> {
    if name.is_empty()
        || rsi_counters::observe!(Budgets, name.len() > 8)
        || !name.bytes().all(|byte| byte.is_ascii_lowercase())
        || matches!(name, "control" | "host")
    {
        return Err(ServiceHostError::Invalid(
            "invalid local endpoint name".into(),
        ));
    }
    #[cfg(unix)]
    let path = endpoint.with_file_name(name);
    #[cfg(windows)]
    let path = {
        let mut value = endpoint.as_os_str().to_owned();
        value.push(format!("-{name}"));
        PathBuf::from(value)
    };
    validate_socket_path(&path)?;
    Ok(path)
}

/// Exclusive owner lease shared by embedded and daemon execution.
#[derive(Debug)]
pub struct HostOwnerLease {
    _locks: Vec<HomeLock>,
    paths: ServiceHostPaths,
    home_authority: String,
    published_epoch: Mutex<Option<HostEpoch>>,
    pub(crate) endpoint: tokio::sync::Mutex<Option<(String, rsi_api_protocol::EndpointId)>>,
}

impl HostOwnerLease {
    /// Acquires all three home authorities in canonical order without waiting.
    pub fn try_acquire(paths: ServiceHostPaths) -> Result<Self, ServiceHostError> {
        let (locks, directories) = acquire_home_locks(&paths, OWNER_LOCK_FILE)?;
        let home_authority = home_authority(&directories);
        Ok(Self {
            _locks: locks,
            paths,
            home_authority,
            published_epoch: Mutex::new(None),
            endpoint: tokio::sync::Mutex::new(None),
        })
    }

    /// Checks for competing owners without retaining ownership or issuing an identity.
    /// The launching child still has to acquire its own lease.
    pub fn check_available(paths: &ServiceHostPaths) -> Result<(), ServiceHostError> {
        rsi_counters::observe!(Verification);
        acquire_home_locks(paths, OWNER_LOCK_FILE).map(drop)
    }

    /// Canonical config/data/state binding captured by the exclusive lease.
    pub fn home_authority(&self) -> &str {
        &self.home_authority
    }

    /// Serializes loading and pinning the durable service endpoint identity for
    /// `backend` under this exclusive owner lease. Rejects switching to a
    /// different storage backend once pinned and never allows callers to clear
    /// or overwrite an established pin.
    pub async fn pin_endpoint<E, F, Fut>(
        &self,
        backend: &str,
        on_backend_mismatch: impl FnOnce() -> E,
        load: F,
    ) -> Result<rsi_api_protocol::EndpointId, E>
    where
        F: FnOnce(Option<rsi_api_protocol::EndpointId>) -> Fut,
        Fut: std::future::Future<Output = Result<rsi_api_protocol::EndpointId, E>>,
    {
        rsi_counters::observe!(Locking);
        let mut pinned = self.endpoint.lock().await;
        if let Some((route, _)) = pinned.as_ref()
            && route != backend
        {
            return Err(on_backend_mismatch());
        }
        let existing = pinned.as_ref().map(|(_, endpoint)| endpoint.clone());
        let endpoint = load(existing).await?;
        *pinned = Some((backend.to_owned(), endpoint.clone()));
        Ok(endpoint)
    }

    /// Returns the exact paths protected by this owner lease.
    pub fn paths(&self) -> &ServiceHostPaths {
        &self.paths
    }

    /// Binds the lease's home authority and atomically publishes this generation.
    pub fn publish(&self, metadata: &mut HostOwnerMetadata) -> Result<(), ServiceHostError> {
        if metadata.format != 4 || !metadata.is_compatible_with_current()? {
            return Err(ServiceHostError::Invalid(
                "cannot publish owner metadata for an incompatible protocol or format".into(),
            ));
        }
        rsi_counters::observe!(Locking);
        let mut published = self
            .published_epoch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let authority = self.paths.home_authority()?;
        if self.home_authority != authority
            || metadata
                .home_authority
                .as_ref()
                .is_some_and(|value| value != &authority)
        {
            return Err(ServiceHostError::Invalid(
                "owner publication belongs to different homes".into(),
            ));
        }
        metadata.home_authority = Some(authority);
        #[cfg(not(windows))]
        create_private_directories(self.paths.owner_directory())?;
        rsi_counters::observe!(Serialization);
        let bytes = serde_json::to_vec(metadata)
            .map_err(|error| ServiceHostError::Invalid(error.to_string()))?;
        atomic_private_write(self.paths.owner_metadata(), &bytes)?;
        *published = Some(metadata.host_epoch.clone());
        Ok(())
    }
}

/// Serializes process startup and maintenance independently of the child's owner leases.
#[derive(Debug)]
pub struct HostStartupLease {
    _locks: Vec<HomeLock>,
}

impl HostStartupLease {
    /// Attempts to coordinate all three homes without waiting or opening product configuration.
    pub fn try_acquire(paths: &ServiceHostPaths) -> Result<Self, ServiceHostError> {
        Ok(Self {
            _locks: acquire_home_locks(paths, "startup.lock")?.0,
        })
    }
}

#[derive(Debug)]
struct HomeLock {
    file: File,
    #[cfg(windows)]
    _namespace: rsi_files_native_fs::Directory,
}

impl Drop for HomeLock {
    fn drop(&mut self) {
        // A concurrent fork can retain this open-file description until exec.
        // Retiring our sole lease releases ownership before closing the handle.
        let _ = self.file.unlock();
    }
}

fn acquire_home_locks(
    paths: &ServiceHostPaths,
    name: &str,
) -> Result<(Vec<HomeLock>, [PathBuf; 3]), ServiceHostError> {
    let homes = paths.map_homes(|directory| {
        let root = create_private_directories(directory)?;
        Ok((canonical_home(directory)?, root))
    })?;
    // Keep the binding in config/data/state order. Order and deduplicate only the lock attempts.
    let mut ordered = homes.each_ref();
    ordered.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut locks = Vec::with_capacity(ordered.len());
    for group in ordered.chunk_by(|a, b| a.0 == b.0) {
        #[cfg(windows)]
        let root = &group[0].1;
        #[cfg(not(windows))]
        let root = group[0].1;
        locks.push(HomeLock::acquire(root, name)?);
    }
    Ok((locks, homes.map(|(path, _)| path)))
}

impl HomeLock {
    fn acquire(
        #[cfg(windows)] root: &rsi_files_native_fs::Directory,
        #[cfg(not(windows))] root: &Path,
        name: &str,
    ) -> Result<Self, ServiceHostError> {
        #[cfg(windows)]
        let (file, namespace) = root
            .open_pinned_private_lock_file(Path::new(name))
            .map_err(io_error)?;
        #[cfg(not(windows))]
        let path = root.join(name);
        #[cfg(not(windows))]
        let file = {
            let mut options = OpenOptions::new();
            options.create(true).truncate(false).read(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options
                    .mode(0o600)
                    .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            options.open(&path).map_err(|error| {
                #[cfg(unix)]
                if error.raw_os_error() == Some(libc::ELOOP) {
                    return ServiceHostError::Invalid(
                        "home lease must not be a symbolic link".into(),
                    );
                }
                io_error(error)
            })?
        };
        match rsi_counters::observe!(Locking, file.try_lock()) {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(ServiceHostError::OwnerActive),
            Err(std::fs::TryLockError::Error(error)) => return Err(io_error(error)),
        }
        let lease = Self {
            file,
            #[cfg(windows)]
            _namespace: namespace,
        };
        #[cfg(not(windows))]
        validate_lease_file(&path, &lease.file)?;
        Ok(lease)
    }
}

impl Drop for HostOwnerLease {
    fn drop(&mut self) {
        if let Some(epoch) = self
            .published_epoch
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            && self
                .paths
                .read_lifecycle_identity()
                .ok()
                .flatten()
                .is_some_and(|metadata| {
                    rsi_counters::observe!(Verification, metadata.host_epoch == *epoch)
                })
        {
            let _ = fs::remove_file(self.paths.owner_metadata());
        }
    }
}

/// Service Host path, ownership, and transport failure.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum ServiceHostError {
    /// Another embedded or daemon owner holds the standard paths.
    #[cfg_attr(
        windows,
        error(
            "another RSIversi application owns these data directories; stop the other Web, TUI, ACP or offline device process first (do not delete owner.lock)"
        )
    )]
    #[cfg_attr(not(windows), error("another Service Host owner is active"))]
    OwnerActive,
    /// Durable or wire input violated its bounded contract.
    #[error("invalid Service Host state: {0}")]
    Invalid(String),
    /// A bounded transport pool has no capacity; callers may retry.
    #[error("Service Host capacity exhausted: {0}")]
    Capacity(String),
    /// Platform I/O failed.
    #[error("Service Host I/O failed: {0}")]
    Io(String),
    /// This platform cannot publish the local daemon transport.
    #[error("Service Host daemon mode is unsupported on this platform")]
    Unsupported,
}

/// Returns the native process creation-time token for the current process.
#[cfg(target_os = "linux")]
pub fn current_process_start_token() -> Result<String, ServiceHostError> {
    live_process_start_token(std::process::id())?.ok_or_else(|| {
        ServiceHostError::Io("current process disappeared while reading its start token".into())
    })
}

/// Returns the native process creation-time token for the current process.
#[cfg(windows)]
pub fn current_process_start_token() -> Result<String, ServiceHostError> {
    rsi_process_native::current_process_start_token().map_err(io_error)
}

/// Returns a fallback process token for embedded-only unsupported platforms.
#[cfg(not(any(target_os = "linux", windows)))]
pub fn current_process_start_token() -> Result<String, ServiceHostError> {
    Ok(format!("process-{}", std::process::id()))
}

#[cfg(target_os = "linux")]
fn live_process_start_token(pid: u32) -> Result<Option<String>, ServiceHostError> {
    process_start_token_from_stat(fs::read_to_string(format!("/proc/{pid}/stat")))
}

#[cfg(target_os = "linux")]
fn process_start_token_from_stat(
    stat: io::Result<String>,
) -> Result<Option<String>, ServiceHostError> {
    let stat = match stat {
        Ok(stat) => stat,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error()) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(io_error(error)),
    };
    let end = stat.rfind(')').ok_or_else(|| {
        ServiceHostError::Invalid("/proc/self/stat has no process-name terminator".into())
    })?;
    let mut fields = stat[end + 1..].split_whitespace();
    let state = fields
        .next()
        .ok_or_else(|| ServiceHostError::Invalid("/proc process stat has no state".into()))?;
    // Exit releases the service resources before a foreground caller reaps its child.
    // A zombie retains its start token but can no longer serve or handle a signal.
    if state == "Z" {
        return Ok(None);
    }
    let token = fields
        .nth(18)
        .ok_or_else(|| ServiceHostError::Invalid("/proc/self/stat is truncated".into()))?;
    if !token.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ServiceHostError::Invalid(
            "/proc/self/stat start token is not numeric".into(),
        ));
    }
    Ok(Some(token.into()))
}

pub(crate) fn validate_socket_path(path: &Path) -> Result<(), ServiceHostError> {
    rsi_counters::observe!(Verification);
    if !path.is_absolute() || path.as_os_str().is_empty() {
        return Err(ServiceHostError::Invalid(
            "Service Host socket path must be absolute".into(),
        ));
    }
    #[cfg(unix)]
    {
        std::os::unix::net::SocketAddr::from_pathname(path)
            .map(|_| ())
            .map_err(|error| {
                ServiceHostError::Invalid(format!("invalid Unix socket path: {error}"))
            })
    }
    #[cfg(windows)]
    {
        rsi_api_local_transport::PipeName::new(path)
            .map(|_| ())
            .map_err(io_error)
    }
}

#[cfg(windows)]
fn create_private_directories(
    path: &Path,
) -> Result<rsi_files_native_fs::Directory, ServiceHostError> {
    let directory = rsi_files_native_fs::create_absolute_directory_and_sync_no_follow(path)
        .map_err(io_error)?;
    match directory.verify_private() {
        Ok(()) => Ok(directory),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            rsi_files_native_fs::set_private_directory_permissions_no_follow(path).map_err(io_error)
        }
        Err(error) => Err(io_error(error)),
    }
}

#[cfg(not(windows))]
fn create_private_directories(path: &Path) -> Result<&Path, ServiceHostError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(path).map_err(io_error)?;
            fs::symlink_metadata(path).map_err(io_error)?
        }
        Err(error) => return Err(io_error(error)),
    };
    if !metadata.is_dir() {
        return Err(ServiceHostError::Invalid(format!(
            "private path is not a directory: {}",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o7777 != 0o700 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(io_error)?;
        }
    }
    Ok(path)
}

#[cfg(windows)]
fn atomic_private_write(path: &Path, bytes: &[u8]) -> Result<(), ServiceHostError> {
    let parent = path
        .parent()
        .ok_or_else(|| ServiceHostError::Invalid("metadata has no parent".into()))?;
    let name = path
        .file_name()
        .ok_or_else(|| ServiceHostError::Invalid("metadata has no name".into()))?;
    let directory =
        rsi_files_native_fs::open_absolute_directory_no_follow(parent).map_err(io_error)?;
    let namespace = directory
        .pin_namespace_with_existing_child(Path::new(OWNER_LOCK_FILE))
        .map_err(io_error)?;
    let mut entropy = [0_u8; 16];
    fill(&mut entropy).map_err(|error| ServiceHostError::Io(error.to_string()))?;
    let temporary = format!(".metadata-{}", hex::encode(entropy));
    let mut file = rsi_files_native_fs::create_relative_private_file_no_follow(
        &directory,
        Path::new(&temporary),
    )
    .map_err(io_error)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(io_error)?;
    drop(file);
    namespace
        .publish_child(
            Path::new(&temporary),
            Path::new(name),
            rsi_files_native_fs::EntryKind::File,
            true,
        )
        .map_err(io_error)?;
    directory.sync_all().map_err(io_error)
}

#[cfg(not(windows))]
fn atomic_private_write(path: &Path, bytes: &[u8]) -> Result<(), ServiceHostError> {
    let parent = path
        .parent()
        .ok_or_else(|| ServiceHostError::Invalid("metadata path has no parent".into()))?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| ServiceHostError::Invalid("metadata file name is invalid".into()))?;
    let mut entropy = [0_u8; 8];
    fill(&mut entropy)
        .map_err(|error| ServiceHostError::Io(format!("OS entropy failed: {error}")))?;
    let temporary = parent.join(format!(".{name}.{}.tmp", hex::encode(entropy)));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options
                .mode(0o600)
                .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW);
        }
        let mut file = options.open(&temporary).map_err(io_error)?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(io_error)?;
        #[cfg(unix)]
        set_file_mode(&file, 0o600)?;
        fs::rename(&temporary, path).map_err(io_error)?;
        #[cfg(windows)]
        return rsi_files_native_fs::sync_absolute_directory_no_follow(parent).map_err(io_error);
        #[cfg(not(windows))]
        File::open(parent)
            .and_then(|directory| directory.sync_all())
            .map_err(io_error)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(not(windows))]
fn validate_lease_file(path: &Path, file: &File) -> Result<(), ServiceHostError> {
    rsi_counters::observe!(Verification);
    let path_metadata = fs::symlink_metadata(path).map_err(io_error)?;
    let file_metadata = file.metadata().map_err(io_error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if path_metadata.dev() != file_metadata.dev() || path_metadata.ino() != file_metadata.ino()
        {
            return Err(ServiceHostError::Invalid(
                "home lease changed while opening".into(),
            ));
        }
        admit_private_writer(file, &file_metadata)?;
    }
    Ok(())
}

#[cfg(unix)]
fn admit_private_writer(file: &File, metadata: &fs::Metadata) -> Result<(), ServiceHostError> {
    use std::os::unix::fs::MetadataExt as _;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(ServiceHostError::Invalid(
            "Service Host writer requires a singly linked regular file".into(),
        ));
    }
    if metadata.mode() & 0o7777 != 0o600 {
        set_file_mode(file, 0o600)?;
    }
    Ok(())
}

#[cfg(unix)]
fn set_file_mode(file: &File, mode: u32) -> Result<(), ServiceHostError> {
    use std::os::unix::fs::PermissionsExt as _;
    file.set_permissions(fs::Permissions::from_mode(mode))
        .map_err(io_error)
}

fn state_root_digest(path: &Path) -> String {
    rsi_counters::observe!(Fingerprinting);
    rsi_counters::observe!(Hashing);
    let mut digest = Sha256::new();
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        digest.update(path.as_os_str().as_bytes());
    }
    #[cfg(not(unix))]
    digest.update(path.to_string_lossy().as_bytes());
    hex::encode(digest.finalize())
}

#[allow(clippy::needless_pass_by_value)] // Kept as a direct `map_err` adapter.
pub(crate) fn io_error(error: io::Error) -> ServiceHostError {
    ServiceHostError::Io(error.to_string())
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod origin_tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn owner_exiting_during_stat_read_is_no_longer_current() {
        use std::io::Read;

        let mut child = std::process::Command::new("/bin/sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let stat = fs::File::open(format!("/proc/{}/stat", child.id()));
        child.kill().unwrap();
        child.wait().unwrap();
        let mut stat = stat.unwrap();
        let mut contents = String::new();
        let result = stat.read_to_string(&mut contents).map(|_| contents);
        assert_eq!(
            result.as_ref().unwrap_err().raw_os_error(),
            Some(rustix::io::Errno::SRCH.raw_os_error())
        );
        assert_eq!(process_start_token_from_stat(result).unwrap(), None);
        assert!(
            process_start_token_from_stat(Err(io::Error::from(io::ErrorKind::PermissionDenied)))
                .is_err()
        );
    }

    #[test]
    fn current_owners_validate_optional_installation_provenance() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = HostOwnerMetadata::current(
            HostOwnerMode::Embedded,
            "a".repeat(64),
            rsi_api_protocol::HostEpoch::generate().unwrap(),
            rsi_api_protocol::EndpointId::from_bytes([1; 16]),
            None,
        )
        .unwrap();
        assert_eq!(owner.format, 4);
        owner.installation = Some(InstallationOrigin {
            id: "b".repeat(32),
            prefix: root.path().into(),
        });
        owner.validate().unwrap();
        owner.format = 2;
        assert!(owner.validate().is_err());
        owner.format = 3;
        owner.validate().unwrap();
        owner.installation.as_mut().unwrap().prefix = root.path().join("nested/../alias");
        assert!(owner.validate().is_err());
        owner.installation = None;
        assert!(owner.validate().is_err());
        owner.format = 2;
        owner.validate().unwrap();
    }
}
