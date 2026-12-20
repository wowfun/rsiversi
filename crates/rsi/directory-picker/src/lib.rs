//! Host-authorized directory selection with bounded actual filesystem work.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
use async_trait::async_trait;
use rsi_api_protocol::{
    ApiError, ApiRegistrar, ApiRegistrarContract, ApiRegistration, CallOrigin,
    DeviceAdministration, DeviceAdministrationContract, json_handler,
};
use rsi_configuration_access::{ConfigurationAccess, ConfigurationAccessContract};
use rsi_directory_picker_api::{
    AtLocation, CreateRequest, Created, ExecutionLocation, Failure, ListRequest, Listing,
    OpenAppRequest, Operation, Status,
};
use rsi_execution::{ExecutionResolver, ExecutionResolverContract};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use std::{future::ready, path::PathBuf, sync::Arc};
#[cfg(any(unix, windows))]
use std::{sync::Mutex, time::Duration};
#[cfg(any(unix, windows))]
use tokio::sync::Semaphore;
#[cfg(any(unix, windows))]
use tokio_util::{sync::CancellationToken, task::TaskTracker};
mod desktop;
#[cfg(any(unix, windows))]
mod native;
#[cfg(any(unix, windows))]
mod target;
#[cfg(any(unix, windows))]
pub use target::maybe_run_directory_picker_helper;
#[cfg(any(unix, windows))]
#[derive(Debug)]
struct Work {
    closed: Mutex<bool>,
    slots: Arc<Semaphore>,
    tasks: TaskTracker,
    stop: CancellationToken,
    deadline: Duration,
}
#[cfg(any(unix, windows))]
struct CancelOnDrop(CancellationToken);
#[cfg(any(unix, windows))]
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
#[cfg(any(unix, windows))]
impl Work {
    fn new(deadline: Duration) -> Self {
        Self {
            closed: Mutex::new(false),
            slots: Arc::new(Semaphore::new(2)),
            tasks: TaskTracker::new(),
            stop: CancellationToken::new(),
            deadline,
        }
    }
    async fn run<
        T: Send + 'static,
        G: Send + 'static,
        F: FnOnce(CancellationToken) -> rsi_directory_picker_api::Result<T> + Send + 'static,
    >(
        &self,
        guard: G,
        mutation: bool,
        work: F,
    ) -> rsi_api_protocol::Result<rsi_directory_picker_api::Result<T>> {
        let (task, cancel) = {
            rsi_counters::observe!(Locking);
            let closed = self.closed.lock().expect("directory admission poisoned");
            if *closed {
                return Err(ApiError::ShuttingDown);
            }
            let slot = self
                .slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| ApiError::Capacity)?;
            let token = self.tasks.token();
            let stop = self.stop.child_token();
            let cancel = CancelOnDrop(stop.clone());
            let task = tokio::task::spawn_blocking(move || {
                // Locals drop in reverse order: retirement follows grant and slot release.
                let (_token, _slot, _guard) = (token, slot, guard);
                if stop.is_cancelled() {
                    return Err(Failure::Cancelled);
                }
                work(stop)
            });
            (task, cancel)
        };
        let result = match tokio::time::timeout(self.deadline, task).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(if mutation {
                Failure::OutcomeUnknown
            } else {
                Failure::Io {
                    message: "filesystem worker failed".into(),
                }
            }),
            Err(_) => Err(if mutation {
                Failure::OutcomeUnknown
            } else {
                Failure::TimedOut
            }),
        };
        drop(cancel);
        Ok(result)
    }
    async fn close(&self) {
        {
            rsi_counters::observe!(Locking);
            let mut closed = self.closed.lock().expect("directory admission poisoned");
            *closed = true;
            self.stop.cancel();
            self.tasks.close();
        }
        self.tasks.wait().await;
    }
    async fn remote(
        &self,
        execution: rsi_execution::ExecutionLease,
        request: target::Request,
    ) -> rsi_api_protocol::Result<rsi_directory_picker_api::Result<target::Reply>> {
        let uncertain =
            matches!(request, target::Request::Create(_)).then_some(Failure::OutcomeUnknown);
        self.run_async(uncertain, move |stop| {
            target::exchange(execution, request, stop)
        })
        .await
    }
    async fn run_async<T, F, Fut>(
        &self,
        uncertain: Option<Failure>,
        work: F,
    ) -> rsi_api_protocol::Result<rsi_directory_picker_api::Result<T>>
    where
        T: Send + 'static,
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = rsi_directory_picker_api::Result<T>> + Send + 'static,
    {
        let (task, cancel) = {
            rsi_counters::observe!(Locking);
            let closed = self.closed.lock().expect("directory admission poisoned");
            if *closed {
                return Err(ApiError::ShuttingDown);
            }
            let slot = self
                .slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| ApiError::Capacity)?;
            let token = self.tasks.token();
            let stop = self.stop.child_token();
            let cancel = CancelOnDrop(stop.clone());
            let task = tokio::spawn(async move {
                let (_token, _slot) = (token, slot);
                work(stop).await
            });
            (task, cancel)
        };
        let result = match tokio::time::timeout(self.deadline, task).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(uncertain.unwrap_or_else(|| Failure::Io {
                message: "target directory worker failed".into(),
            })),
            Err(_) => Err(uncertain.unwrap_or(Failure::TimedOut)),
        };
        drop(cancel);
        Ok(result)
    }
}
fn access_allowed<T>(admission: rsi_api_protocol::Result<T>) -> rsi_api_protocol::Result<bool> {
    match admission {
        Ok(_) => Ok(true),
        Err(ApiError::Unauthorized) => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod status_tests {
    use super::*;
    #[test]
    fn status_preserves_capacity_and_shutdown_instead_of_reporting_denied() {
        assert!(!access_allowed::<()>(Err(ApiError::Unauthorized)).unwrap());
        assert!(matches!(
            access_allowed::<()>(Err(ApiError::Capacity)),
            Err(ApiError::Capacity)
        ));
        assert!(matches!(
            access_allowed::<()>(Err(ApiError::ShuttingDown)),
            Err(ApiError::ShuttingDown)
        ));
    }
}

#[derive(Debug)]
struct Owner {
    context: rsi_meta::Context,
    devices: Arc<dyn DeviceAdministration>,
    browser_slot: &'static str,
    access: Arc<ConfigurationAccess>,
    execution: Arc<dyn ExecutionResolver>,
    #[cfg(any(unix, windows))]
    home: Option<PathBuf>,
    #[cfg(any(unix, windows))]
    work: Work,
    #[cfg(any(unix, windows))]
    catalog: Arc<desktop::Catalog>,
}
enum Handoff {
    Reveal(String),
    App(OpenAppRequest),
    Settings,
}

impl Owner {
    fn settings_file(&self) -> Option<Arc<dyn rsi_settings_protocol::SettingsFile>> {
        self.context
            .lookup_local::<rsi_settings_protocol::SettingsProviderContract>()?
            .file()
    }

    fn can_discover(&self, origin: &CallOrigin) -> rsi_api_protocol::Result<bool> {
        Ok(self.devices.owns_managed_slot(self.browser_slot, origin)? && desktop::available())
    }

    async fn handoff(
        self: Arc<Self>,
        origin: CallOrigin,
        action: Handoff,
    ) -> rsi_api_protocol::Result<rsi_directory_picker_api::Result<()>> {
        if !self.devices.owns_managed_slot(self.browser_slot, &origin)? {
            return Err(ApiError::Unauthorized);
        }
        if !desktop::available() {
            return Ok(Err(Failure::DesktopUnavailable));
        }
        #[cfg(any(unix, windows))]
        match action {
            Handoff::Reveal(path) => {
                if let Err(failure) = rsi_directory_picker_api::validate_path(&path) {
                    return Ok(Err(failure));
                }
                self.work
                    .run_async(Some(Failure::RevealUnknown), move |stop| {
                        desktop::reveal(path, stop)
                    })
                    .await
            }
            Handoff::App(request) => {
                if let Err(failure) = rsi_directory_picker_api::validate_app_id(&request.app_id)
                    .and_then(|()| rsi_directory_picker_api::validate_path(&request.path))
                {
                    return Ok(Err(failure));
                }
                let catalog = self.catalog.clone();
                self.work
                    .run_async(Some(Failure::RevealUnknown), move |stop| {
                        desktop::open_app(catalog, request, stop)
                    })
                    .await
            }
            Handoff::Settings => {
                let Some(file) = self.settings_file() else {
                    return Ok(Err(Failure::DesktopUnavailable));
                };
                self.work
                    .run_async(Some(Failure::RevealUnknown), move |stop| {
                        desktop::open_settings(file, stop)
                    })
                    .await
            }
        }
        #[cfg(not(any(unix, windows)))]
        Ok(Err(Failure::DesktopUnavailable))
    }

    fn status(
        &self,
        origin: &CallOrigin,
        location: &ExecutionLocation,
    ) -> rsi_api_protocol::Result<rsi_directory_picker_api::Result<Status>> {
        let (supported, allowed, native_pick) = match location {
            ExecutionLocation::Local => (
                cfg!(any(unix, windows)),
                access_allowed(self.access.admit(origin))?,
                self.can_discover(origin)? && desktop::can_pick_native(),
            ),
            ExecutionLocation::Ssh { .. } => (
                cfg!(target_os = "linux"),
                access_allowed(self.execution.admit(origin, location))?,
                false,
            ),
        };
        Ok(Ok(Status {
            supported,
            allowed,
            native_pick,
        }))
    }

    #[cfg(not(any(unix, windows)))]
    fn unsupported<T>(
        &self,
        origin: &CallOrigin,
        location: &ExecutionLocation,
    ) -> std::future::Ready<rsi_api_protocol::Result<rsi_directory_picker_api::Result<T>>> {
        let admission = if *location == ExecutionLocation::Local {
            self.access.admit(origin).map(|_| ())
        } else {
            self.execution.admit(origin, location).map(|_| ())
        };
        std::future::ready(admission.map(|()| Err(Failure::Unsupported)))
    }

    #[cfg(not(any(unix, windows)))]
    fn list(
        &self,
        origin: &CallOrigin,
        location: &ExecutionLocation,
        _: ListRequest,
    ) -> std::future::Ready<rsi_api_protocol::Result<rsi_directory_picker_api::Result<Listing>>>
    {
        self.unsupported(origin, location)
    }

    #[cfg(not(any(unix, windows)))]
    fn create(
        &self,
        origin: &CallOrigin,
        location: &ExecutionLocation,
        _: CreateRequest,
    ) -> std::future::Ready<rsi_api_protocol::Result<rsi_directory_picker_api::Result<Created>>>
    {
        self.unsupported(origin, location)
    }

    #[cfg(any(unix, windows))]
    async fn list(
        &self,
        origin: &CallOrigin,
        location: &ExecutionLocation,
        request: ListRequest,
    ) -> rsi_api_protocol::Result<rsi_directory_picker_api::Result<Listing>> {
        if *location != ExecutionLocation::Local {
            let execution = self.execution.lease(origin.clone(), location)?;
            return Ok(
                match self
                    .work
                    .remote(execution, target::Request::List(request))
                    .await?
                {
                    Ok(target::Reply::Listing(value)) => Ok(value),
                    Ok(_) => Err(Failure::Invalid),
                    Err(error) => Err(error),
                },
            );
        }
        let grant = self.access.admit(origin)?;
        let home = self.home.clone();
        self.work
            .run(grant, false, move |stop| native::list(request, home, stop))
            .await
    }
    #[cfg(any(unix, windows))]
    async fn create(
        &self,
        origin: &CallOrigin,
        location: &ExecutionLocation,
        request: CreateRequest,
    ) -> rsi_api_protocol::Result<rsi_directory_picker_api::Result<Created>> {
        if *location != ExecutionLocation::Local {
            let execution = self.execution.lease(origin.clone(), location)?;
            return Ok(
                match self
                    .work
                    .remote(execution, target::Request::Create(request))
                    .await?
                {
                    Ok(target::Reply::Created(value)) => Ok(value),
                    Ok(_) => Err(Failure::OutcomeUnknown),
                    Err(error) => Err(error),
                },
            );
        }
        let grant = self.access.admit(origin)?;
        self.work
            .run(grant, true, move |stop| native::create(request, stop))
            .await
    }

    fn register(
        self: &Arc<Self>,
        registrar: &dyn ApiRegistrar,
    ) -> rsi_api_protocol::Result<[ApiRegistration; 11]> {
        let register = |op: Operation, handler| registrar.register(op.spec(), handler);
        let reveal = self.clone();
        let apps = self.clone();
        let file_apps = self.clone();
        let app_icon = self.clone();
        let pick_native = self.clone();
        let document = self.clone();
        let settings = self.clone();
        let open = self.clone();
        let status = self.clone();
        let list = self.clone();
        let create = self.clone();
        Ok([
            register(
                Operation::Reveal,
                json_handler(move |context, path| {
                    reveal
                        .clone()
                        .handoff(context.origin, Handoff::Reveal(path))
                }),
            )?,
            register(
                Operation::Apps,
                json_handler(move |context, (): ()| {
                    let owner = apps.clone();
                    async move {
                        #[cfg(any(unix, windows))]
                        {
                            if owner.can_discover(&context.origin)? {
                                return owner.catalog.list(&owner.work).await;
                            }
                            Ok(Ok(Arc::default()))
                        }
                        #[cfg(not(any(unix, windows)))]
                        Ok(Ok::<_, Failure>(
                            Vec::<rsi_directory_picker_api::LocalApp>::new(),
                        ))
                    }
                }),
            )?,
            register(
                Operation::FileApps,
                json_handler(move |context, path: String| {
                    let owner = file_apps.clone();
                    async move {
                        #[cfg(any(unix, windows))]
                        {
                            if owner.can_discover(&context.origin)? {
                                return owner.catalog.file_apps(&owner.work, path).await;
                            }
                            Ok(Ok(Vec::new()))
                        }
                        #[cfg(not(any(unix, windows)))]
                        {
                            let _ = path;
                            Ok(Ok::<_, Failure>(
                                Vec::<rsi_directory_picker_api::LocalApp>::new(),
                            ))
                        }
                    }
                }),
            )?,
            register(
                Operation::AppIcon,
                json_handler(move |context, app_id: String| {
                    let owner = app_icon.clone();
                    async move {
                        #[cfg(any(unix, windows))]
                        {
                            if owner.can_discover(&context.origin)? {
                                return owner.catalog.icon(&owner.work, app_id).await;
                            }
                            Ok(Ok(None))
                        }
                        #[cfg(not(any(unix, windows)))]
                        {
                            let _ = app_id;
                            Ok(Ok::<_, Failure>(None::<rsi_directory_picker_api::AppIcon>))
                        }
                    }
                }),
            )?,
            register(
                Operation::PickNative,
                json_handler(move |context, (): ()| {
                    let owner = pick_native.clone();
                    async move {
                        if !owner
                            .devices
                            .owns_managed_slot(owner.browser_slot, &context.origin)?
                        {
                            return Err(ApiError::Unauthorized);
                        }
                        #[cfg(any(unix, windows))]
                        {
                            if !desktop::can_pick_native() {
                                return Ok(Err(Failure::DesktopUnavailable));
                            }
                            let stop = owner.work.stop.child_token();
                            let result = tokio::time::timeout(
                                Duration::from_secs(300),
                                desktop::pick_native(stop.clone()),
                            )
                            .await;
                            stop.cancel();
                            Ok(result.unwrap_or(Err(Failure::TimedOut)))
                        }
                        #[cfg(not(any(unix, windows)))]
                        Ok(Err::<Option<String>, Failure>(Failure::DesktopUnavailable))
                    }
                }),
            )?,
            register(
                Operation::SettingsDocument,
                json_handler(move |context, (): ()| {
                    ready(document.can_discover(&context.origin).map(|visible| {
                        Ok::<_, Failure>(visible && document.settings_file().is_some())
                    }))
                }),
            )?,
            register(
                Operation::OpenSettings,
                json_handler(move |context, (): ()| {
                    settings.clone().handoff(context.origin, Handoff::Settings)
                }),
            )?,
            register(
                Operation::OpenApp,
                json_handler(move |context, request| {
                    open.clone().handoff(context.origin, Handoff::App(request))
                }),
            )?,
            register(
                Operation::Status,
                json_handler(move |context, request: AtLocation<()>| {
                    ready(status.status(&context.origin, &request.location))
                }),
            )?,
            register(
                Operation::List,
                json_handler(move |context, request: AtLocation<ListRequest>| {
                    let owner = list.clone();
                    async move {
                        owner
                            .list(&context.origin, &request.location, request.request)
                            .await
                    }
                }),
            )?,
            register(
                Operation::Create,
                json_handler(move |context, request: AtLocation<CreateRequest>| {
                    let owner = create.clone();
                    async move {
                        owner
                            .create(&context.origin, &request.location, request.request)
                            .await
                    }
                }),
            )?,
        ])
    }
}
/// Ordinary Service factory; no ambient home is read during activation.
#[derive(Clone, Debug)]
pub struct DirectoryPickerFactory {
    browser_slot: &'static str,
    home: Option<PathBuf>,
}
impl DirectoryPickerFactory {
    /// Captures composition's explicit default browse directory.
    pub fn new(home: Option<PathBuf>, browser_slot: &'static str) -> Self {
        Self { browser_slot, home }
    }
}
#[async_trait]
impl PluginFactory for DirectoryPickerFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        rsi_counters::observe!(Serialization);
        let home = serde_json::to_value(&self.home)
            .map_err(|_| MetaError::InvalidInput("Host home is not UTF-8".into()))?;
        if config != &serde_json::json!({"home":home}) {
            return Err(MetaError::InvalidInput(
                "Directory picker config must match the captured Host home".into(),
            ));
        }
        Ok(PreparedActivation::new(ConfigValue::Null)
            .requiring_local::<ApiRegistrarContract>()
            .requiring_local::<DeviceAdministrationContract>()
            .requiring_local::<ExecutionResolverContract>()
            .requiring_local::<ConfigurationAccessContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let owner = Arc::new(Owner {
            context: plan.context().clone(),
            devices: plan.local::<DeviceAdministrationContract>()?,
            browser_slot: self.browser_slot,
            access: plan.local::<ConfigurationAccessContract>()?,
            execution: plan.local::<ExecutionResolverContract>()?,
            #[cfg(any(unix, windows))]
            home: self.home.clone(),
            #[cfg(any(unix, windows))]
            work: Work::new(Duration::from_secs(5)),
            #[cfg(any(unix, windows))]
            catalog: Arc::default(),
        });
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let registrations = owner
            .register(registrar.as_ref())
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        plan.defer(
            "drain actual directory work",
            Box::new(move || {
                Box::pin(async move {
                    drop(registrations);
                    #[cfg(any(unix, windows))]
                    owner.work.close().await;
                    drop(owner);
                    Ok(())
                })
            }),
        )
    }
}
#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    #[tokio::test]
    async fn close_waits_for_guard_destruction_and_capacity_release() {
        struct Guard {
            dropping: Option<tokio::sync::oneshot::Sender<()>>,
            release: std::sync::mpsc::Receiver<()>,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = self.dropping.take().unwrap().send(());
                let _ = self.release.recv();
            }
        }
        let work = Arc::new(Work::new(Duration::from_secs(30)));
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let task = work.run(
            Guard {
                dropping: Some(entered),
                release: blocked,
            },
            false,
            |_| Ok(()),
        );
        let closing = async {
            started.await.unwrap();
            let close = work.close();
            tokio::pin!(close);
            let pending = std::future::poll_fn(|cx| {
                std::task::Poll::Ready(std::future::Future::poll(close.as_mut(), cx).is_pending())
            })
            .await;
            let permits = work.slots.available_permits();
            drop(release);
            if pending {
                close.await;
            }
            assert!(
                pending,
                "retirement completed while the grant destructor was blocked"
            );
            assert_eq!(
                permits, 1,
                "the actual task retains its slot through grant release"
            );
            assert_eq!(work.slots.available_permits(), 2);
        };
        let (result, ()) = tokio::join!(task, closing);
        assert_eq!(result.unwrap(), Ok(()));
    }
    #[tokio::test(start_paused = true)]
    async fn deadlines_keep_actual_slots_and_guards_until_uninterruptible_work_finishes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Guard(Arc<AtomicUsize>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let work = Arc::new(Work::new(Duration::from_millis(20)));
        let released = Arc::new(AtomicUsize::new(0));
        let mut unblockers = Vec::new();
        for mutation in [false, true] {
            let (send, receive) = std::sync::mpsc::channel::<()>();
            unblockers.push(send);
            let (entered, started) = std::sync::mpsc::channel();
            let attempt = work.run(Guard(released.clone()), mutation, move |_| {
                entered.send(()).unwrap();
                let _ = receive.recv();
                Ok(())
            });
            tokio::pin!(attempt);
            std::future::poll_fn(|cx| {
                assert!(std::future::Future::poll(attempt.as_mut(), cx).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            started.recv_timeout(Duration::from_secs(30)).unwrap();
            tokio::time::advance(Duration::from_millis(20)).await;
            let result = attempt.await.unwrap();
            assert_eq!(
                result,
                Err(if mutation {
                    Failure::OutcomeUnknown
                } else {
                    Failure::TimedOut
                })
            );
        }
        assert_eq!(released.load(Ordering::SeqCst), 0);
        assert_eq!(work.slots.available_permits(), 0);
        assert!(matches!(
            work.run((), false, |_| Ok(())).await,
            Err(ApiError::Capacity)
        ));
        let closing = work.clone();
        let close = tokio::spawn(async move { closing.close().await });
        tokio::task::yield_now().await;
        assert!(!close.is_finished());
        drop(unblockers);
        close.await.unwrap();
        assert_eq!(released.load(Ordering::SeqCst), 2);
        assert_eq!(work.slots.available_permits(), 2);
    }
}
