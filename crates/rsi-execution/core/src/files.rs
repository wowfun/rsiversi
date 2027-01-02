use crate::{ExecutionLease, ExecutionPin, Provider};
use async_trait::async_trait;
use rsi_files_protocol::{
    DirectoryPage, FileKind, FilePage, FileToken, Files, FilesBinding, FilesCaller, FilesError,
    OpenedFile, RelativePath, Result,
};
use std::{
    future::Future,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct BoundFiles<G> {
    pin: ExecutionPin,
    resource: ExecutionFiles,
    guard: G,
}
/// Retained Files scope without operation authority; views require a current caller lease.
#[derive(Clone, Debug)]
pub struct ExecutionFiles(Arc<Resource>);
#[derive(Debug)]
struct Resource {
    provider: Arc<Provider>,
    callers: Mutex<Vec<Caller>>,
    inner: Arc<dyn Files>,
}
impl Drop for Resource {
    fn drop(&mut self) {
        for caller in self
            .callers
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            self.inner.release_caller(&caller.scoped);
        }
    }
}

impl ExecutionLease {
    /// Returns a Files view that pins this lease and shares its default caller scope.
    pub fn files(&self) -> rsi_process::Result<Arc<dyn Files>> {
        Ok(Arc::new(self.guarded_files(())?))
    }

    /// Holds the caller's additional scope while the default Files service performs accepted I/O.
    pub fn guarded_files<G: Clone + std::fmt::Debug + Send + Sync + 'static>(
        &self,
        guard: G,
    ) -> rsi_process::Result<impl Files + use<G>> {
        let pin = ExecutionPin(self.clone());
        let _permit = pin.publication()?;
        let resource = self
            .0
            .files
            .get_or_init(|| ExecutionFiles::new(self.0.provider.clone()));
        Ok(BoundFiles {
            pin,
            resource: resource.clone(),
            guard,
        })
    }

    /// Retains a distinct token scope. Future accesses require a current provider-matching view.
    pub fn retain_files(&self) -> rsi_process::Result<ExecutionFiles> {
        let _permit = ExecutionPin(self.clone()).publication()?;
        Ok(ExecutionFiles::new(self.0.provider.clone()))
    }
}

impl ExecutionFiles {
    fn new(provider: Arc<Provider>) -> Self {
        Self(Arc::new(Resource {
            inner: provider.backend.files(),
            provider,
            callers: Mutex::default(),
        }))
    }
    /// Checks the exact provider before admission or backend access.
    pub fn view(&self, lease: &ExecutionLease) -> rsi_process::Result<Arc<dyn Files>> {
        Ok(Arc::new(self.guarded_view(lease, ())?))
    }

    /// Pins the caller's additional scope through admitted work, even after waiter loss.
    pub fn guarded_view<G: Clone + std::fmt::Debug + Send + Sync + 'static>(
        &self,
        lease: &ExecutionLease,
        guard: G,
    ) -> rsi_process::Result<impl Files + use<G>> {
        if !Arc::ptr_eq(&self.0.provider, &lease.0.provider) {
            return Err(rsi_process::ProcessError::InvalidInput(
                "Files resource belongs to a different execution provider".into(),
            ));
        }
        let pin = ExecutionPin(lease.clone());
        let _permit = pin.publication()?;
        Ok(BoundFiles {
            pin,
            resource: self.clone(),
            guard,
        })
    }
}
const MAXIMUM_FILE_CALLERS: usize = 64;
#[derive(Debug)]
struct Caller {
    original: FilesCaller,
    scoped: FilesCaller,
    opening: usize,
    published: bool,
}
impl Resource {
    fn callers(&self) -> std::sync::MutexGuard<'_, Vec<Caller>> {
        self.callers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn binding(&self, binding: FilesBinding) -> Result<FilesBinding> {
        let callers = self.callers();
        let caller = callers
            .iter()
            .find(|caller| &caller.original == binding.caller())
            .ok_or(FilesError::Binding)?;
        Ok(binding.with_caller(caller.scoped.clone()))
    }
    fn reserve(&self, binding: FilesBinding) -> Result<FilesBinding> {
        let mut callers = self.callers();
        if let Some(caller) = callers
            .iter_mut()
            .find(|caller| &caller.original == binding.caller())
        {
            caller.opening += 1;
            return Ok(binding.with_caller(caller.scoped.clone()));
        }
        if callers.len() >= MAXIMUM_FILE_CALLERS {
            return Err(FilesError::Capacity);
        }
        let scoped = FilesCaller::default();
        callers.push(Caller {
            original: binding.caller().clone(),
            scoped: scoped.clone(),
            opening: 1,
            published: false,
        });
        Ok(binding.with_caller(scoped))
    }
    fn remove(&self, caller: &FilesCaller) -> Option<FilesCaller> {
        let mut callers = self.callers();
        let index = callers.iter().position(|entry| &entry.original == caller)?;
        Some(callers.swap_remove(index).scoped)
    }
}
struct OpenCaller {
    resource: ExecutionFiles,
    scoped: FilesCaller,
    published: bool,
}
impl Drop for OpenCaller {
    fn drop(&mut self) {
        let removed = {
            let mut callers = self.resource.0.callers();
            let Some(index) = callers
                .iter()
                .position(|caller| caller.scoped == self.scoped)
            else {
                return;
            };
            let caller = &mut callers[index];
            caller.published |= self.published;
            caller.opening -= 1;
            (!caller.published && caller.opening == 0).then(|| callers.swap_remove(index))
        };
        if let Some(caller) = removed {
            self.resource.0.inner.release_caller(&caller.scoped);
        }
    }
}
struct OpenPublication {
    binding: FilesBinding,
    opened: Option<OpenedFile>,
    caller: OpenCaller,
}
impl Drop for OpenPublication {
    fn drop(&mut self) {
        if let Some(opened) = self.opened.take() {
            let _ = self
                .caller
                .resource
                .0
                .inner
                .release(&self.binding, &opened.token);
        }
    }
}
impl<G: Clone + Send + 'static> BoundFiles<G> {
    fn admit(&self) -> Result<crate::ExecutionOperation> {
        self.pin.admit().map_err(|error| match error {
            rsi_process::ProcessError::Capacity
            | rsi_process::ProcessError::Api(rsi_api_protocol::ApiError::Capacity) => {
                FilesError::Capacity
            }
            rsi_process::ProcessError::Unsupported => FilesError::Unsupported,
            rsi_process::ProcessError::OutcomeUnknown
            | rsi_process::ProcessError::Api(rsi_api_protocol::ApiError::OutcomeUnknown) => {
                FilesError::OutcomeUnknown
            }
            _ => FilesError::Cancelled,
        })
    }

    async fn operation<T: Send + 'static, F: Future<Output = Result<T>> + Send>(
        &self,
        permit: crate::ExecutionOperation,
        dispatch: impl FnOnce(ExecutionFiles) -> F + Send + 'static,
    ) -> Result<T> {
        let pin = self.pin.clone();
        let resource = self.resource.clone();
        let guard = self.guard.clone();
        tokio::spawn(async move {
            let (_permit, _pin, _guard) = (permit, pin, guard);
            dispatch(resource).await
        })
        .await
        .unwrap_or(Err(FilesError::OutcomeUnknown))
    }
}
#[async_trait]
impl<G: Clone + std::fmt::Debug + Send + Sync + 'static> Files for BoundFiles<G> {
    async fn presence(
        &self,
        binding: FilesBinding,
        query: rsi_files_protocol::PresenceQuery,
        cancellation: CancellationToken,
    ) -> Result<Vec<rsi_files_protocol::PathPresence>> {
        let permit = self.admit()?;
        self.operation(permit, move |resource| async move {
            resource
                .0
                .inner
                .presence(binding, query, cancellation)
                .await
        })
        .await
    }
    #[cfg(not(target_arch = "wasm32"))]
    async fn stat_workspace_file(
        &self,
        binding: FilesBinding,
        path: rsi_files_protocol::RelativePath,
        cancellation: CancellationToken,
    ) -> Result<(rsi_files_protocol::FileStamp, bool)> {
        let permit = self.admit()?;
        self.operation(permit, move |resource| async move {
            resource
                .0
                .inner
                .stat_workspace_file(binding, path, cancellation)
                .await
        })
        .await
    }
    async fn read_workspace_file(
        &self,
        binding: FilesBinding,
        path: rsi_files_protocol::RelativePath,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<rsi_files_protocol::WorkspaceFile> {
        let permit = self.admit()?;
        self.operation(permit, move |resource| async move {
            resource
                .0
                .inner
                .read_workspace_file(binding, path, maximum, cancellation)
                .await
        })
        .await
    }
    async fn read_host_file(
        &self,
        binding: FilesBinding,
        path: rsi_files_protocol::ReadPath,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<Vec<u8>> {
        let permit = self.admit()?;
        self.operation(permit, move |resource| async move {
            resource
                .0
                .inner
                .read_host_file(binding, path, maximum, cancellation)
                .await
        })
        .await
    }
    async fn read_path(
        &self,
        request: rsi_files_protocol::PathRead,
        cancellation: CancellationToken,
    ) -> Result<rsi_files_protocol::PathPage> {
        let permit = self.admit()?;
        self.operation(permit, move |resource| async move {
            resource.0.inner.read_path(request, cancellation).await
        })
        .await
    }
    fn release_caller(&self, caller: &FilesCaller) {
        if let Some(scoped) = self.resource.0.remove(caller) {
            self.resource.0.inner.release_caller(&scoped);
        }
    }
    fn describe(&self, binding: &FilesBinding, token: &FileToken) -> Result<OpenedFile> {
        let _permit = self.admit()?;
        self.resource
            .0
            .inner
            .describe(&self.resource.0.binding(binding.clone())?, token)
    }
    async fn open(
        &self,
        binding: FilesBinding,
        path: RelativePath,
        kind: FileKind,
        cancellation: CancellationToken,
    ) -> Result<OpenedFile> {
        let permit = self.admit()?;
        let binding = self.resource.0.reserve(binding)?;
        let caller = OpenCaller {
            resource: self.resource.clone(),
            scoped: binding.caller().clone(),
            published: false,
        };
        let mut publication = self
            .operation(permit, move |resource| async move {
                let opened = resource
                    .0
                    .inner
                    .open(binding.clone(), path, kind, cancellation)
                    .await?;
                Ok(OpenPublication {
                    binding,
                    opened: Some(opened),
                    caller,
                })
            })
            .await?;
        publication.caller.published = true;
        Ok(publication
            .opened
            .take()
            .expect("one publication consumes one Files token"))
    }
    async fn read(
        &self,
        binding: FilesBinding,
        token: FileToken,
        offset: u64,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<FilePage> {
        let permit = self.admit()?;
        let binding = self.resource.0.binding(binding)?;
        self.operation(permit, move |resource| async move {
            resource
                .0
                .inner
                .read(binding, token, offset, maximum, cancellation)
                .await
        })
        .await
    }
    async fn list(
        &self,
        binding: FilesBinding,
        token: FileToken,
        offset: usize,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<DirectoryPage> {
        let permit = self.admit()?;
        let binding = self.resource.0.binding(binding)?;
        self.operation(permit, move |resource| async move {
            resource
                .0
                .inner
                .list(binding, token, offset, maximum, cancellation)
                .await
        })
        .await
    }
    fn release(&self, binding: &FilesBinding, token: &FileToken) -> Result<()> {
        match self.resource.0.binding(binding.clone()) {
            Ok(binding) => self.resource.0.inner.release(&binding, token),
            // This lease never issued a token to this caller, or already released
            // its entire caller scope. Cleanup has no remaining authority to use.
            Err(FilesError::Binding) => Ok(()),
            Err(error) => Err(error),
        }
    }
}
