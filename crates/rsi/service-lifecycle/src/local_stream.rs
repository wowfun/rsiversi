use crate::{HostOwnerLease, HostOwnerMetadata, HostOwnerMode, ServiceHostError, owner::io_error};
use std::{path::PathBuf, sync::Arc};

#[cfg(windows)]
pub use rsi_api_local_transport::{LocalClientStream, LocalServerStream};
#[cfg(unix)]
pub use tokio::net::{UnixStream as LocalClientStream, UnixStream as LocalServerStream};

/// Native listener retaining the three-home authority for its entire publication.
#[derive(Debug)]
pub struct LocalServiceListener {
    #[cfg(unix)]
    listener: tokio::net::UnixListener,
    #[cfg(unix)]
    _publication: crate::socket::PublishedSocket,
    #[cfg(windows)]
    listener: rsi_api_local_transport::PipeListener,
    _owner: Arc<HostOwnerLease>,
}
impl LocalServiceListener {
    /// Binds a named sibling under the three-home owner lease.
    pub fn bind(owner: Arc<HostOwnerLease>, name: &str) -> Result<Self, ServiceHostError> {
        let endpoint = crate::owner::sibling_endpoint(owner.paths().socket(), name)?;
        Self::publish(owner, endpoint)
    }

    /// Publishes the reserved Lifecycle v1 endpoint for this Host.
    pub fn bind_lifecycle(owner: Arc<HostOwnerLease>) -> Result<Self, ServiceHostError> {
        let endpoint = crate::owner::lifecycle_endpoint(owner.paths().socket());
        Self::publish(owner, endpoint)
    }

    fn publish(owner: Arc<HostOwnerLease>, endpoint: PathBuf) -> Result<Self, ServiceHostError> {
        #[cfg(unix)]
        let (listener, publication) = crate::socket::PublishedSocket::bind_endpoint(endpoint)?;
        #[cfg(windows)]
        let listener = rsi_api_local_transport::PipeListener::bind(
            rsi_api_local_transport::PipeName::new(&endpoint).map_err(io_error)?,
        )
        .map_err(io_error)?;
        Ok(Self {
            listener,
            #[cfg(unix)]
            _publication: publication,
            _owner: owner,
        })
    }

    /// Accepts an authenticated same-user peer; errors confer no stream authority.
    pub async fn accept(&self) -> Result<LocalServerStream, ServiceHostError> {
        #[cfg(unix)]
        let stream = {
            let (stream, _) = self.listener.accept().await.map_err(io_error)?;
            if stream.peer_cred().map_err(io_error)?.uid() != rustix::process::geteuid().as_raw() {
                return Err(ServiceHostError::Invalid("foreign local peer".into()));
            }
            stream
        };
        #[cfg(windows)]
        let stream = self.listener.accept().await.map_err(io_error)?;
        Ok(stream)
    }
}

/// Connects to a recorded generation and rechecks its native process identity.
pub async fn connect_local_service(
    owner: &HostOwnerMetadata,
    name: &str,
) -> Result<LocalClientStream, ServiceHostError> {
    owner.validate()?;
    if owner.mode != HostOwnerMode::Daemon || !crate::owner_process_is_current(owner)? {
        return Err(ServiceHostError::Invalid(
            "local owner is no longer current".into(),
        ));
    }
    let endpoint = crate::owner::sibling_endpoint(
        owner
            .socket_path
            .as_deref()
            .ok_or_else(|| ServiceHostError::Invalid("missing local endpoint".into()))?,
        name,
    )?;
    #[cfg(unix)]
    let stream = {
        let stream = tokio::net::UnixStream::connect(&endpoint)
            .await
            .map_err(io_error)?;
        let peer = stream.peer_cred().map_err(io_error)?;
        if peer.uid() != rustix::process::geteuid().as_raw()
            || peer.pid().and_then(|pid| u32::try_from(pid).ok()) != Some(owner.pid)
            || !crate::owner_process_is_current(owner)?
        {
            return Err(ServiceHostError::Invalid(
                "local server generation differs".into(),
            ));
        }
        stream
    };
    #[cfg(windows)]
    let stream = {
        rsi_api_local_transport::connect(
            &rsi_api_local_transport::PipeName::new(&endpoint).map_err(io_error)?,
            owner.pid,
            &owner.process_start_token,
        )
        .await
        .map_err(io_error)?
    };
    Ok(stream)
}
