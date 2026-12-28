//! Unattached application state: editing, setup and durable history need no controller.
use super::*;
use futures_util::future::BoxFuture;
use rsi_session_protocol::{RecentSessionCursor, RecentSessionPage};
use rsi_terminal_ui::scene::{ApplicationScene, Scene};
use std::ops::ControlFlow;
use termina::event::KeyEvent;
use tokio_util::sync::CancellationToken;

pub(super) async fn needs_setup(
    context: &rsi_meta::Context,
    catalog: &dyn rsi_ai_protocol::LanguageModels,
) -> Result<Option<String>> {
    let Some(settings) = context.lookup_local::<rsi_settings_protocol::SettingsAccessContract>()
    else {
        return Ok(None);
    };
    let snapshot = settings.read("rsi.agent").await.map_err(error)?;
    let Some(model) = snapshot.value.get("default_model") else {
        return Ok(Some(
            "No default model. Use /login or /model to start.".into(),
        ));
    };
    let model: ModelRef = serde_json::from_value(model.clone()).map_err(error)?;
    match setup::configured_models(catalog, Some(&model)).await {
        Ok(routes) if routes.contains(&model) => return Ok(None),
        Err(problem) => {
            return Ok(Some(format!(
                "Could not read model catalog: {problem}. Use /model to refresh or /login; history remains available."
            )));
        }
        Ok(_) => {}
    }
    Ok(Some(format!(
        "Default route {}/{} is unavailable. Use /login or /model.",
        model.deployment(),
        model.model()
    )))
}

enum Startup {
    Attached(Box<Attachment>),
    Home(String),
}

async fn interactive_selection(
    application: &Arc<dyn SessionService>,
    workspace: &Arc<dyn rsi_workspace_protocol::WorkspaceRegistry>,
    selection: SessionSelection,
) -> std::result::Result<Attachment, HandleError> {
    if let SessionSelection::Fresh {
        cwd,
        session_id: None,
        agent_preset_id,
    } = selection
    {
        let registered = crate::register_session_directory(workspace.as_ref(), cwd).await?;
        workspace_attachment(application.as_ref(), registered.id, agent_preset_id).await
    } else {
        let resumed = matches!(selection, SessionSelection::Resume { .. });
        let handle = resolve_application_handle(application, workspace, selection).await?;
        Ok(attachment(handle, resumed, None).await?)
    }
}

async fn startup(
    context: &rsi_meta::Context,
    application: &Arc<dyn SessionService>,
    workspace: &Arc<dyn rsi_workspace_protocol::WorkspaceRegistry>,
    selection: SessionSelection,
    catalog: &dyn rsi_ai_protocol::LanguageModels,
) -> Result<Startup> {
    let resumed = matches!(selection, SessionSelection::Resume { .. });
    if !resumed && let Some(reason) = needs_setup(context, catalog).await? {
        return Ok(Startup::Home(reason));
    }
    let attached = match interactive_selection(application, workspace, selection).await {
        Ok(selected) => selected,
        Err(HandleError::Session(SessionError::SetupRequired)) if !resumed => {
            return Ok(Startup::Home("Default model configuration is no longer available. Use /login or /model to start.".into()));
        }
        Err(error) => return Err(error.into()),
    };
    Ok(Startup::Attached(Box::new(attached)))
}

pub(super) struct Home<'a> {
    pub context: &'a rsi_meta::Context,
    pub application: &'a Arc<dyn SessionService>,
    pub workspace: &'a Arc<dyn rsi_workspace_protocol::WorkspaceRegistry>,
    pub setup: &'a mut setup::Ui,
    pub external: &'a mut external::Ui,
    pub profiles: &'a mut profiles::Ui,
    pub terminal: &'a mut terminal::Terminal,
    pub presentation: &'a crate::presentation::Owner,
    pub input: &'a mut mpsc::Receiver<input::Input>,
    pub stop: &'a CancellationToken,
    pub catalog: &'a dyn rsi_ai_protocol::LanguageModels,
    pub markdown: &'a mut bool,
}

#[derive(Clone)]
pub(super) enum Choice {
    Command(setup::Command),
    More(RecentSessionCursor),
    Deployment(Box<rsi_deploy_check_api::Request>),
}

pub(super) fn actions_menu_items(deploy_check_available: bool) -> Vec<(String, Choice)> {
    use setup::Command;
    let mut items = vec![
        ("/login".into(), Choice::Command(Command::Login(None))),
        ("/model".into(), Choice::Command(Command::Models)),
        (
            "Recent sessions".into(),
            Choice::Command(Command::Resume(None)),
        ),
        ("/external".into(), Choice::Command(Command::External)),
        ("/profiles".into(), Choice::Command(Command::Profiles)),
        ("/attention".into(), Choice::Command(Command::Attention)),
    ];
    if deploy_check_available {
        items.push(("/deploy-check".into(), Choice::Command(Command::Automation)));
    }
    items.push(("Exit".into(), Choice::Command(Command::Quit)));
    items.push(("/help".into(), Choice::Command(Command::Help)));
    items
}

#[derive(Default)]
struct Menu {
    title: &'static str,
    hint: &'static str,
    items: Vec<(String, Choice)>,
    selected: usize,
    detail: Option<String>,
    detail_open: bool,
    detail_offset: usize,
}

impl Menu {
    fn recent(page: RecentSessionPage) -> Self {
        let mut items = page
            .sessions
            .into_iter()
            .map(|summary| {
                let header = summary.header;
                let id = header.session_id();
                (
                    format!("{} · {}", id, header.canonical_cwd()),
                    Choice::Command(setup::Command::Resume(Some(id.clone()))),
                )
            })
            .collect::<Vec<_>>();
        if let Some(cursor) = page.next {
            items.push(("More sessions…".into(), Choice::More(cursor)));
        }
        Self {
            title: "Recent sessions",
            hint: "Enter opens · Ctrl+Y copy ID · Esc back",
            items,
            ..Self::default()
        }
    }

    fn deployment(value: &serde_json::Value) -> Self {
        let items = deploy_check::actions(value)
            .into_iter()
            .filter_map(|(label, action)| {
                let choice = match action {
                    Action::Automation(request) => Choice::Deployment(request),
                    Action::Attach(id) => Choice::Command(setup::Command::Resume(Some(id))),
                    _ => return None,
                };
                Some((label, choice))
            })
            .collect();
        Self {
            title: "Deployment checks",
            hint: "Enter operation · Tab details · PgUp/Dn scroll · Esc back",
            items,
            detail: Some(transcript::json_window(value)),
            ..Self::default()
        }
    }

    fn scene(&self, status: &str) -> Scene {
        Scene::from(ApplicationScene {
            title: self.title.into(),
            detail: self.detail.as_ref().filter(|_| self.detail_open).cloned(),
            detail_offset: self.detail_offset,
            items: self.items.iter().map(|(label, _)| label.clone()).collect(),
            selected: self.selected,
            hint: self.hint.into(),
            status: status.into(),
            ..ApplicationScene::default()
        })
    }
}

#[derive(Default)]
struct HomeScreen<'a> {
    editor: editor::Editor,
    slash: slash::Ui,
    status: String,
    menu: Option<Menu>,
    deploy_check_available: bool,
    deployment: Option<deploy_check::Pending>,
    history: Option<BoxFuture<'a, rsi_session_protocol::Result<RecentSessionPage>>>,
    attaching: Option<BoxFuture<'a, Result<Attachment>>>,
    ready: Option<Attachment>,
    copying: Option<BoxFuture<'static, clipboard::Delivery>>,
    navigation: (bool, bool),
    epoch: u64,
    revision: u64,
    dirty: bool,
    rendering: Option<RenderJob>,
    render_stop: CancellationToken,
}

impl HomeScreen<'_> {
    fn submit(&mut self) -> Option<setup::Command> {
        use setup::Command;
        self.status = match setup::command(self.editor.text()) {
            None => "Choose a model with /login or /model first. Draft retained; nothing was sent.",
            Some(Command::Invalid) => "Invalid command. Draft retained. /help lists usage.",
            Some(
                Command::New(_)
                | Command::Effort
                | Command::Compact
                | Command::Export(_)
                | Command::Plugins
                | Command::Reference(_)
                | Command::History(_, _)
                | Command::HistoryAll(_)
                | Command::HistoryWorkspace(_),
            ) => "Attach a session with /resume or /model first. Draft retained.",
            Some(command) => {
                self.editor.take();
                return Some(command);
            }
        }
        .into();
        None
    }

    fn deployment_result(&mut self, visible: bool, result: Result<serde_json::Value>) {
        self.deployment = None;
        self.status = match result {
            Err(problem) => problem.to_string(),
            Ok(value) if !visible => format!(
                "Deployment operation settled: {}",
                transcript::json_window(&value)
            ),
            Ok(value) => {
                self.menu = Some(Menu::deployment(&value));
                value
                    .get("mutation_receipt")
                    .map_or_else(String::new, |receipt| {
                        format!(
                            "Control receipt · Attempt {}: {}",
                            receipt["id"].as_str().unwrap_or("?"),
                            receipt["state"].as_str().unwrap_or("unknown")
                        )
                    })
            }
        };
    }

    fn attached(&mut self, result: Result<Attachment>) {
        match result {
            Err(error) => self.status = error.to_string(),
            Ok(attached) => {
                if deploy_check::Pending::retaining(self.deployment.as_ref()) {
                    deploy_check::Pending::dismiss(&mut self.deployment);
                    self.status = "Waiting for deployment operation before opening Session…".into();
                }
                self.ready = Some(attached);
            }
        }
    }

    fn reset_render(&mut self, lifetime: &CancellationToken) {
        self.render_stop.cancel();
        self.rendering = None;
        self.render_stop = lifetime.child_token();
        self.epoch += 1;
        self.dirty = true;
    }

    fn publish(
        &mut self,
        terminal: &terminal::Terminal,
        request: crate::presentation::FrameRequest,
        result: std::result::Result<crate::presentation::Frame, String>,
    ) {
        if request.identity.presentation != self.epoch
            || (request.width, request.height) != terminal::size()
        {
            self.dirty = true;
            return;
        }
        match result {
            Ok((buffer, view)) => {
                terminal
                    .frames
                    .send_replace(Some(Arc::new(terminal::RenderedFrame {
                        turn: None,
                        generation: 0,
                        presentation: self.epoch,
                        revision: request.identity.revision,
                        buffer,
                        view: render::View(view),
                    })));
            }
            Err(problem) => {
                self.status = problem;
                self.dirty = true;
            }
        }
    }
}

async fn complete<F: std::future::Future + Unpin>(slot: &mut Option<F>) -> F::Output {
    let Some(work) = slot.as_mut() else {
        return std::future::pending().await;
    };
    let result = work.await;
    *slot = None;
    result
}

impl<'a> Home<'a> {
    fn attach(&self, screen: &mut HomeScreen<'a>, selection: SessionSelection) {
        let (application, workspace) = (self.application, self.workspace);
        screen.attaching = Some(Box::pin(async move {
            Ok(interactive_selection(application, workspace, selection).await?)
        }));
    }

    fn history(&self, screen: &mut HomeScreen<'a>, cursor: Option<RecentSessionCursor>) {
        let application = self.application;
        screen.history = Some(Box::pin(async move {
            application.list_recent(cursor.as_ref(), 128).await
        }));
    }

    fn deploy(&self, screen: &mut HomeScreen<'_>, request: rsi_deploy_check_api::Request) {
        let Some(api) = feature_api(self.context) else {
            screen.status = deploy_check::UNAVAILABLE_MESSAGE.into();
            return;
        };
        screen.status = if deploy_check::Pending::start(
            &mut screen.deployment,
            rsi_deploy_check_api::Client::new(api),
            request,
        ) {
            "Reading deployment owner…"
        } else {
            "Deployment operation is still awaiting its result"
        }
        .into();
    }

    fn command(&mut self, screen: &mut HomeScreen<'a>, command: setup::Command) -> ControlFlow<()> {
        use setup::Command;
        match command {
            Command::Automation => self.deploy(screen, deploy_check::list()),
            Command::Attention => self.external.open_attention(),
            Command::ExternalOpen(id) => self.external.open_conversation(id),
            Command::External => self.external.open(),
            Command::Profiles => self.profiles.open(),
            Command::Quit => return ControlFlow::Break(()),
            Command::Help => screen.slash.open_help(),
            Command::Markdown(mode) => {
                *self.markdown = mode.unwrap_or(!*self.markdown);
                screen.status = markdown_status(*self.markdown).into();
            }
            Command::Resume(None) => self.history(screen, None),
            Command::Resume(Some(session_id)) => self.attach(
                screen,
                SessionSelection::Resume {
                    session_id,
                    cwd: None,
                },
            ),
            command => self.setup.open(command, false),
        }
        ControlFlow::Continue(())
    }

    fn menu_key(
        &mut self,
        screen: &mut HomeScreen<'a>,
        key: KeyEvent,
        copy: &impl Fn(String) -> BoxFuture<'static, clipboard::Delivery>,
    ) -> ControlFlow<()> {
        let Some(menu) = &mut screen.menu else {
            return ControlFlow::Continue(());
        };
        match key.code {
            KeyCode::Tab if menu.detail.is_some() => menu.detail_open = !menu.detail_open,
            KeyCode::PageUp if menu.detail_open => {
                menu.detail_offset = menu.detail_offset.saturating_sub(10);
            }
            KeyCode::PageDown if menu.detail_open => {
                if let Some(frame) = self.terminal.presented.borrow().as_ref()
                    && frame.presentation == screen.epoch
                {
                    menu.detail_offset = menu
                        .detail_offset
                        .saturating_add(10)
                        .min(frame.view.scroll_max);
                }
            }
            KeyCode::Up => menu.selected = menu.selected.saturating_sub(1),
            KeyCode::Down => {
                menu.selected = (menu.selected + 1).min(menu.items.len().saturating_sub(1));
            }
            KeyCode::Char('y')
                if key.modifiers.contains(Modifiers::CONTROL) && screen.copying.is_none() =>
            {
                if let Some((_, Choice::Command(setup::Command::Resume(Some(id))))) =
                    menu.items.get(menu.selected)
                {
                    screen.copying = Some(copy(id.to_string()));
                    screen.status = "Copying session ID…".into();
                }
            }
            KeyCode::Enter => {
                if let Some((_, choice)) = menu.items.get(menu.selected) {
                    match choice.clone() {
                        Choice::Deployment(request) => self.deploy(screen, *request),
                        Choice::More(cursor) => {
                            screen.menu = None;
                            self.history(screen, Some(cursor));
                        }
                        Choice::Command(command) => {
                            screen.menu = None;
                            return self.command(screen, command);
                        }
                    }
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn key(
        &mut self,
        screen: &mut HomeScreen<'a>,
        key: KeyEvent,
        copy: &impl Fn(String) -> BoxFuture<'static, clipboard::Delivery>,
    ) -> ControlFlow<()> {
        let control = key.modifiers.contains(Modifiers::CONTROL);
        if self.profiles.active {
            self.profiles.key(key);
        } else if self.external.active {
            self.external.key(key);
        } else if self.setup.active {
            self.setup.key(key);
            if !self.setup.active {
                screen.status = self.setup.notice();
            }
        } else if screen.slash.help {
            screen.slash.key(key, &mut screen.editor);
        } else if screen.menu.is_some() && control && key.code == KeyCode::Char('c') {
            screen.menu = None;
            deploy_check::Pending::dismiss(&mut screen.deployment);
        } else if control
            && (key.code == KeyCode::Char('c')
                || key.code == KeyCode::Char('d') && screen.editor.text().is_empty())
        {
            return ControlFlow::Break(());
        } else if screen.menu.is_none() && screen.slash.key(key, &mut screen.editor) {
            return ControlFlow::Continue(());
        } else if key.code == KeyCode::Escape {
            screen.menu = None;
            deploy_check::Pending::dismiss(&mut screen.deployment);
        } else if screen.menu.is_some() {
            return self.menu_key(screen, key, copy);
        } else if control && key.code == KeyCode::Char('p') {
            screen.status.clear();
            screen.menu = Some(Menu {
                title: "Actions",
                hint: "Enter select · Esc back",
                items: actions_menu_items(screen.deploy_check_available),
                ..Menu::default()
            });
        } else if key.code == KeyCode::Enter && !key.modifiers.contains(Modifiers::SHIFT)
            || control && key.code == KeyCode::Char('s')
        {
            if let Some(command) = screen.submit() {
                return self.command(screen, command);
            }
        } else if let Err(problem) = screen.editor.key(key) {
            screen.status = problem.into();
        }
        ControlFlow::Continue(())
    }

    fn handle_input(
        &mut self,
        screen: &mut HomeScreen<'a>,
        input: input::Input,
        copy: &impl Fn(String) -> BoxFuture<'static, clipboard::Delivery>,
    ) -> ControlFlow<()> {
        match input {
            input::Input::Closed => return ControlFlow::Break(()),
            input::Input::Rejected(message) => screen.status = message.into(),
            input::Input::Terminal(termina::Event::Paste(text)) => {
                if self.profiles.active {
                    self.profiles.paste(&text);
                } else if self.external.active {
                    self.external.paste(&text);
                } else if self.setup.active {
                    self.setup.paste(text);
                } else if !screen.slash.paste(&text)
                    && screen.menu.is_none()
                    && let Err(problem) = screen.editor.insert(&text)
                {
                    screen.status = problem.into();
                }
            }
            input::Input::Terminal(termina::Event::Key(key))
                if key.kind != KeyEventKind::Release =>
            {
                return self.key(screen, key, copy);
            }
            input::Input::Terminal(termina::Event::Mouse(mouse)) => {
                if let Some(frame) = self.terminal.presented.borrow().as_ref()
                    && frame.presentation == screen.epoch
                    && (frame.buffer.area.width, frame.buffer.area.height) == terminal::size()
                {
                    let view = &frame.view.0;
                    if self.profiles.active {
                        self.profiles.mouse(mouse, view);
                    } else if self.external.active {
                        self.external.mouse(mouse, view);
                    } else if self.setup.active {
                        self.setup.mouse(mouse, view);
                    } else if let Some(menu) = &mut screen.menu {
                        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                            && let Some(index) = view.choice_at(mouse.column, mouse.row)
                            && index < menu.items.len()
                        {
                            menu.selected = index;
                        }
                    } else {
                        screen.slash.mouse(mouse, view);
                    }
                }
            }
            input::Input::Terminal(_) => {}
        }
        ControlFlow::Continue(())
    }

    fn scene(&self, screen: &HomeScreen<'_>) -> Result<Scene> {
        if self.profiles.active {
            return self.profiles.scene().map_err(error);
        }
        if self.external.active {
            return self.external.scene().map_err(error);
        }
        let base = Scene::from(ApplicationScene {
            title: "RSIversi · No session attached".into(),
            explanation: "Connect a provider with /login, or choose a saved model with /model."
                .into(),
            input: rsi_terminal_ui::scene::Draft::capture(&screen.editor).map_err(error)?,
            status: if screen.menu.is_some() {
                String::new()
            } else {
                screen.status.clone()
            },
            field: Some(String::new()),
            hint: if screen.slash.popup.is_some() {
                "↑/↓ select · Tab fill · Esc hide"
            } else {
                "Enter command · Ctrl+P actions · /help"
            }
            .into(),
            completion: if self.setup.active || screen.slash.help || screen.menu.is_some() {
                None
            } else {
                screen.slash.popup.clone()
            },
            ..ApplicationScene::default()
        });
        let dialog = if self.setup.active {
            self.setup.scene().map_err(error)?
        } else if screen.slash.help {
            screen.slash.scene().map_err(error)?
        } else if let Some(menu) = &screen.menu {
            menu.scene(&screen.status)
        } else {
            return Ok(base);
        };
        base.with_dialog(dialog).map_err(error)
    }

    fn render(&self, screen: &mut HomeScreen<'_>) -> Result<()> {
        if self.terminal.failed() {
            return Err(error("Terminal writer stopped"));
        }
        let (width, height) = terminal::size();
        let scene = self.scene(screen)?;
        screen.revision += 1;
        let request = crate::presentation::FrameRequest {
            identity: rsi_terminal_ui::wire::Identity {
                attachment: 0,
                presentation: screen.epoch,
                revision: screen.revision,
            },
            width,
            height,
        };
        screen.rendering = Some(self.presentation.render(
            request,
            scene,
            screen.render_stop.clone(),
        ));
        screen.dirty = false;
        Ok(())
    }

    fn refresh(
        &mut self,
        screen: &mut HomeScreen<'a>,
        selection: &SessionSelection,
        lifetime: &CancellationToken,
    ) {
        if let Some(session_id) = self.external.native.take() {
            self.attach(
                screen,
                SessionSelection::Resume {
                    session_id,
                    cwd: None,
                },
            );
            screen.dirty = true;
        }
        if screen.navigation != (self.external.active, self.profiles.active) {
            screen.navigation = (self.external.active, self.profiles.active);
            screen.reset_render(lifetime);
        }
        if self.profiles.active
            || self.external.active
            || screen.menu.is_some()
            || self.setup.active
        {
            screen.slash.hide();
        } else {
            screen.slash.update(&screen.editor, None);
        }
        if self.setup.chosen.take().is_some() {
            self.attach(screen, selection.clone());
            screen.status = "Starting session… Draft retained.".into();
        }
    }

    pub(super) async fn run(
        mut self,
        selection: SessionSelection,
        mut terminate: impl std::future::Future<Output = ()> + Unpin,
        copy: impl Fn(String) -> BoxFuture<'static, clipboard::Delivery>,
    ) -> Result<Option<(Attachment, editor::Editor)>> {
        let initial = tokio::select! { biased;
            () = self.stop.cancelled() => return Ok(None),
            () = &mut terminate => return Ok(None),
            result = startup(self.context, self.application, self.workspace, selection.clone(), self.catalog) => result?,
        };
        let status = match initial {
            Startup::Attached(attached) => return Ok(Some((*attached, editor::Editor::default()))),
            Startup::Home(reason) => reason,
        };
        let lifetime = self.stop.child_token();
        let _cancel = lifetime.clone().drop_guard();
        let mut screen = HomeScreen {
            status,
            epoch: 1,
            render_stop: lifetime.child_token(),
            dirty: true,
            ..HomeScreen::default()
        };
        let mut probe = feature_api(self.context).map(|api| {
            Box::pin(async move {
                api.operations()
                    .await
                    .ok()
                    .is_some_and(|catalog| deploy_check::advertised_in_catalog(&catalog))
            })
        });
        let mut changes = self.presentation.changes();
        let mut tick = tokio::time::interval(Duration::from_millis(33));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            if !deploy_check::Pending::retaining(screen.deployment.as_ref())
                && let Some(attached) = screen.ready.take()
            {
                return Ok(Some((attached, screen.editor)));
            }
            if screen.dirty {
                self.refresh(&mut screen, &selection, &lifetime);
            }
            tokio::select! {
                () = self.stop.cancelled() => return Ok(None),
                () = &mut terminate => return Ok(None),
                change = changes.changed() => {
                    change.map_err(error)?;
                    screen.reset_render(&lifetime);
                }
                () = self.external.next() => {}
                () = self.profiles.next() => {}
                () = self.setup.next() => {
                    if !self.setup.active { screen.status = self.setup.notice(); }
                }
                available = complete(&mut probe) => {
                    screen.deploy_check_available = available;
                    screen.slash.set_deploy_check_available(available);
                }
                ack = self.terminal.presented.changed() => {
                    ack.map_err(error)?;
                    if let Some(frame) = self.terminal.presented.borrow_and_update().as_ref()
                        && frame.presentation == screen.epoch
                    {
                        screen.slash.presented(&frame.view);
                    }
                    continue;
                }
                delivery = complete(&mut screen.copying) => {
                    screen.status = delivery.status;
                    if let Some(osc) = delivery.osc { let _ = self.terminal.commands.try_send(osc); }
                }
                result = complete(&mut screen.attaching) => screen.attached(result),
                (visible,result) = deploy_check::Pending::next(&mut screen.deployment) => {
                    screen.deployment_result(visible, result);
                }
                result = complete(&mut screen.history) => match result {
                    Ok(page) => {
                        screen.menu = Some(Menu::recent(page));
                        screen.status.clear();
                    }
                    Err(problem) => screen.status = problem.to_string(),
                },
                (request,result) = complete(&mut screen.rendering) => {
                    screen.publish(self.terminal, request, result);
                    continue;
                }
                incoming = self.input.recv() => {
                    let input = incoming.unwrap_or(input::Input::Closed);
                    if self.handle_input(&mut screen, input, &copy).is_break() { return Ok(None); }
                }
                _ = tick.tick(), if screen.dirty && screen.rendering.is_none() => {
                    self.render(&mut screen)?;
                    continue;
                }
            }
            screen.dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_ai_protocol::{LanguageModelPage, LanguageModels, ModelsError};
    use rsi_settings_protocol::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct CreateFailure {
        error: SessionError,
        creates: AtomicUsize,
        allow_history: bool,
    }
    #[async_trait::async_trait]
    impl SessionService for CreateFailure {
        async fn open_workspace(
            &self,
            _: rsi_session_protocol::OpenWorkspaceConversation,
        ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
            self.creates.fetch_add(1, Ordering::SeqCst);
            Err(self.error.clone())
        }
        async fn read_summary(
            &self,
            _: &rsi_agent_session_protocol::SessionId,
        ) -> rsi_session_protocol::Result<rsi_session_protocol::SessionSummary> {
            panic!("unexpected durable Header read")
        }
        async fn create(
            &self,
            _: CreateSession,
        ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
            self.creates.fetch_add(1, Ordering::SeqCst);
            Err(self.error.clone())
        }
        async fn attach(
            &self,
            _: &SessionId,
        ) -> rsi_session_protocol::Result<Arc<dyn SessionHandle>> {
            Err(self.error.clone())
        }
        async fn list_recent(
            &self,
            _: Option<&rsi_session_protocol::RecentSessionCursor>,
            _: usize,
        ) -> rsi_session_protocol::Result<rsi_session_protocol::RecentSessionPage> {
            assert!(self.allow_history, "startup must not read recent history");
            let header = crate::tests::UnknownThenAcceptedHandle::default()
                .header()
                .await
                .unwrap();
            Ok(rsi_session_protocol::RecentSessionPage {
                sessions: vec![rsi_session_protocol::SessionSummary {
                    prompt_title: None,
                    working_directory: None,
                    last_activity_ms: header.created_at_ms(),
                    header: Arc::unwrap_or_clone(header),
                    durable_fact_seq: 0,
                    durable_control_seq: 0,
                }],
                has_more: false,
                next: None,
            })
        }
    }
    #[derive(Debug)]
    struct Workspace;
    #[async_trait::async_trait]
    impl rsi_workspace_protocol::WorkspaceRegistry for Workspace {
        async fn find(
            &self,
            _: &rsi_workspace_protocol::WorkspaceKey,
        ) -> rsi_workspace_protocol::Result<Option<rsi_workspace_protocol::WorkspaceRecord>>
        {
            panic!("coordinate lookup is not used by this fixture")
        }

        async fn display_order(
            &self,
        ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
            unreachable!("display ordering is not used by this fixture")
        }
        async fn insert_before(
            &self,
            _: &rsi_workspace_protocol::WorkspaceId,
            _: Option<&rsi_workspace_protocol::WorkspaceId>,
        ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceDisplayOrder> {
            unreachable!("display ordering is not used by this fixture")
        }

        async fn check_folders(
            &self,
            _: &rsi_workspace_protocol::WorkspaceId,
            _: Vec<String>,
        ) -> rsi_workspace_protocol::Result<Vec<rsi_workspace_protocol::WorkspaceStatus>> {
            unreachable!("folder checks are not used by this fixture")
        }
        async fn update(
            &self,
            _id: &rsi_workspace_protocol::WorkspaceId,
            _name: Option<rsi_workspace_protocol::WorkspaceName>,
            _: Option<Vec<String>>,
        ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceRecord> {
            unreachable!("updates are not used by this fixture")
        }
        async fn order_seed(
            &self,
        ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceOrderSeed> {
            unreachable!("workspace order membership is not used by this fixture")
        }
        async fn register_at(
            &self,
            _location: &rsi_workspace_protocol::ExecutionLocation,
            path: &std::path::Path,
        ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceRecord> {
            Ok(rsi_workspace_protocol::WorkspaceRecord {
                extra_paths: Vec::new(),
                environment_revision: 1,
                name: None,
                created_at_ms: None,
                renamed_at_ms: None,
                id: rsi_workspace_protocol::WorkspaceId::parse("a".repeat(64)).unwrap(),
                coordinates: rsi_workspace_protocol::ExecutionCoordinates::new(
                    rsi_workspace_protocol::ExecutionLocation::Local,
                    path.to_str().unwrap(),
                )
                .unwrap(),
            })
        }
        async fn get(
            &self,
            _: &rsi_workspace_protocol::WorkspaceId,
        ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceRecord> {
            unreachable!()
        }
        async fn list(
            &self,
            _: Option<rsi_workspace_protocol::WorkspaceCursor>,
            _: usize,
        ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspacePage> {
            unreachable!()
        }
        async fn status(
            &self,
            _: &rsi_workspace_protocol::WorkspaceId,
        ) -> rsi_workspace_protocol::Result<rsi_workspace_protocol::WorkspaceStatus> {
            unreachable!()
        }
        async fn delete_registration(
            &self,
            _: &rsi_workspace_protocol::WorkspaceId,
        ) -> rsi_workspace_protocol::Result<bool> {
            unreachable!()
        }
    }
    #[test]
    fn commands_that_need_setup_keep_the_home_draft() {
        let mut screen = HomeScreen::default();
        for command in [
            "/new",
            "/effort",
            "/model invalid",
            "/compact",
            "/plugins",
            "/reference",
            "/export",
            "/history term",
            "/history workspace term",
            "/history session:id term",
        ] {
            screen.editor.insert(command).unwrap();
            assert!(screen.submit().is_none());
            assert!(screen.status.contains("Draft retained"));
            assert_eq!(screen.editor.take(), command);
        }
        screen.editor.insert("/help").unwrap();
        assert!(matches!(screen.submit(), Some(setup::Command::Help)));
        assert!(screen.editor.text().is_empty());
    }

    #[tokio::test]
    async fn pending_clipboard_keeps_home_input_live_and_is_cancelled_on_exit() {
        let runtime = rsi_meta::Runtime::default();
        let context = runtime.root();
        let directory = tempfile::tempdir().unwrap();
        let application: Arc<dyn SessionService> = Arc::new(CreateFailure {
            error: SessionError::SetupRequired,
            creates: AtomicUsize::new(0),
            allow_history: true,
        });
        let workspace: Arc<dyn rsi_workspace_protocol::WorkspaceRegistry> = Arc::new(Workspace);
        let catalog = Arc::new(Catalog {
            total: 0,
            fail: false,
            calls: AtomicUsize::new(0),
        });
        let mut setup = setup::Ui::new(None, catalog.clone());
        let mut external = external::Ui::new(&context);
        let mut profiles = profiles::Ui::new(&context);
        let mut presentation = crate::presentation::Owner::start(&context, None)
            .await
            .unwrap();
        let (frames, mut received) = tokio::sync::watch::channel(None);
        let (presented, acknowledged) = tokio::sync::watch::channel(None);
        let (commands, _command_output) = mpsc::channel(2);
        let mut terminal = terminal::Terminal::test_sink(frames, acknowledged, commands);
        let (send, mut input) = mpsc::channel(32);
        let stop = tokio_util::sync::CancellationToken::new();
        let dropped = tokio_util::sync::CancellationToken::new();
        let entered = Arc::new(tokio::sync::Semaphore::new(0));
        let copy = |text: String| -> futures_util::future::BoxFuture<'static, clipboard::Delivery> {
            let entered = entered.clone();
            let dropped = dropped.clone();
            Box::pin(async move {
                assert_eq!(text, "session-reconcile");
                let _drop = dropped.drop_guard();
                entered.add_permits(1);
                std::future::pending().await
            })
        };
        let mut terminate = Box::pin(std::future::pending());
        let mut markdown = true;
        let run = Home {
            context: &context,
            application: &application,
            workspace: &workspace,
            setup: &mut setup,
            external: &mut external,
            profiles: &mut profiles,
            terminal: &mut terminal,
            presentation: &presentation,
            input: &mut input,
            stop: &stop,
            catalog: catalog.as_ref(),
            markdown: &mut markdown,
        }
        .run(
            SessionSelection::Fresh {
                cwd: directory.path().to_path_buf(),
                session_id: None,
                agent_preset_id: None,
            },
            &mut terminate,
            copy,
        );
        let drive = async {
            home_frame(&mut received, &presented, "No session attached").await;
            send.send(input::Input::resized()).await.unwrap();
            received.changed().await.unwrap();
            home_frame(&mut received, &presented, "No session attached").await;
            home_keys(&send, b"/resume\r").await;
            home_frame(&mut received, &presented, "session-reconcile").await;
            home_keys(&send, b"\x19").await;
            entered.acquire().await.unwrap().forget();
            home_keys(&send, b"\x1b").await;
            home_keys(&send, b"/help\r").await;
            home_frame(&mut received, &presented, "RSIversi · Help").await;
            assert!(
                !dropped.is_cancelled(),
                "Help must render while copy is pending"
            );
            stop.cancel();
        };
        let (outcome, ()) = Box::pin(tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(run, drive)
        }))
        .await
        .expect("home input stalled behind clipboard work");
        assert!(outcome.unwrap().is_none());
        assert!(dropped.is_cancelled());
        external.shutdown().await;
        profiles.shutdown().await;
        presentation.close().await.unwrap();
        assert!(runtime.shutdown().await.is_clean());
    }

    async fn home_keys(send: &mpsc::Sender<input::Input>, bytes: &[u8]) {
        let mut framer = input::Framer::default();
        for &byte in bytes {
            if let Some(event) = framer.advance(byte) {
                send.send(event).await.unwrap();
            }
        }
        if let Some(event) = framer.flush_escape() {
            send.send(event).await.unwrap();
        }
    }

    async fn home_frame(
        frames: &mut tokio::sync::watch::Receiver<Option<Arc<terminal::RenderedFrame>>>,
        presented: &tokio::sync::watch::Sender<Option<Arc<terminal::RenderedFrame>>>,
        text: &str,
    ) {
        loop {
            if let Some(frame) = frames.borrow_and_update().clone() {
                presented.send_replace(Some(frame.clone()));
                let output = frame
                    .buffer
                    .content
                    .iter()
                    .map(ratatui::buffer::Cell::symbol)
                    .collect::<String>();
                if output.contains(text) {
                    return;
                }
            }
            frames.changed().await.unwrap();
        }
    }

    #[tokio::test]
    async fn setup_removed_between_catalog_check_and_create_returns_home_only_for_fresh_sessions() {
        let runtime = rsi_meta::Runtime::default();
        let context = runtime.root();
        let _provider = context
            .apply(
                rsi_meta::ResolvedFactory::linked(
                    "test.settings",
                    "1",
                    rsi_meta::UpdateMode::Replayable,
                    Arc::new(Settings(
                        serde_json::json!({"default_model":{"deployment":"test","model":"00000"}}),
                    )),
                ),
                serde_json::Value::Null,
            )
            .await
            .unwrap();
        let workspace: Arc<dyn rsi_workspace_protocol::WorkspaceRegistry> = Arc::new(Workspace);
        let fresh = SessionSelection::Fresh {
            cwd: std::path::PathBuf::from("."),
            session_id: Some(SessionId::new("setup-race").unwrap()),
            agent_preset_id: None,
        };
        for error in [
            SessionError::SetupRequired,
            SessionError::Backend(SessionError::SetupRequired.to_string()),
            SessionError::Invalid("corrupt settings".into()),
            SessionError::ShuttingDown,
        ] {
            let domain = Arc::new(CreateFailure {
                error: error.clone(),
                creates: AtomicUsize::new(0),
                allow_history: false,
            });
            let application: Arc<dyn SessionService> = domain.clone();
            let catalog = Catalog {
                total: 1,
                fail: false,
                calls: AtomicUsize::new(0),
            };
            let result = startup(&context, &application, &workspace, fresh.clone(), &catalog).await;
            assert_eq!(
                domain.creates.load(Ordering::SeqCst),
                1,
                "preflight must allow the create attempt"
            );
            assert_eq!(catalog.calls.load(Ordering::SeqCst), 1);
            if error == SessionError::SetupRequired {
                assert!(
                    matches!(result, Ok(Startup::Home(ref reason)) if reason.contains("/login") && reason.contains("/model")),
                    "SetupRequired after preflight must keep the application open"
                );
            } else {
                assert!(matches!(result, Err(RsiError::Boot(_))));
            }
            let resumed = SessionSelection::Resume {
                session_id: SessionId::new("saved-session").unwrap(),
                cwd: None,
            };
            assert!(matches!(
                startup(&context, &application, &workspace, resumed, &catalog).await,
                Err(RsiError::Boot(_))
            ));
            assert_eq!(
                catalog.calls.load(Ordering::SeqCst),
                1,
                "resume skips current defaults and catalog"
            );
        }
        assert!(runtime.shutdown().await.is_clean());
    }

    #[derive(Debug)]
    struct Catalog {
        total: usize,
        fail: bool,
        calls: AtomicUsize,
    }
    #[async_trait::async_trait]
    impl LanguageModels for Catalog {
        async fn describe_model(
            &self,
            _: &rsi_ai_protocol::ModelRef,
        ) -> std::result::Result<
            rsi_ai_protocol::LanguageModelDescription,
            rsi_ai_protocol::ModelsError,
        > {
            Err(rsi_ai_protocol::ModelsError::Invalid(
                "test catalog has no model profile".into(),
            ))
        }

        async fn list_models(
            &self,
            after: Option<&ModelRef>,
            limit: usize,
        ) -> std::result::Result<LanguageModelPage, ModelsError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                return Err(ModelsError::Capacity);
            }
            let start = after.map_or(0, |model| model.model().parse::<usize>().unwrap() + 1);
            let end = (start + limit).min(self.total);
            Ok(LanguageModelPage {
                models: (start..end)
                    .map(|i| ModelRef::new("test", format!("{i:05}")).unwrap())
                    .collect(),
                display_names: std::collections::BTreeMap::new(),
                has_more: end < self.total,
            })
        }
    }
    #[derive(Clone, Debug)]
    struct Settings(serde_json::Value);
    #[async_trait::async_trait]
    impl rsi_meta::PluginFactory for Settings {
        fn prepare(
            &self,
            value: &serde_json::Value,
        ) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
            Ok(rsi_meta::PreparedActivation::new(value.clone()))
        }
        async fn activate(&self, plan: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
            let supply = plan
                .context()
                .provide_local::<SettingsAccessContract>(Arc::new(self.clone()))?;
            plan.defer(
                "withdraw test settings",
                Box::new(move || {
                    Box::pin(async move {
                        drop(supply);
                        Ok(())
                    })
                }),
            )
        }
    }
    #[async_trait::async_trait]
    impl SettingsAccess for Settings {
        async fn observe(
            &self,
            _: &str,
        ) -> rsi_settings_protocol::Result<rsi_settings_protocol::SettingsObservation> {
            unreachable!()
        }
        async fn reset_fields(
            &self,
            _: &str,
            _: &SettingsVersion,
            _: Vec<String>,
        ) -> rsi_settings_protocol::Result<SettingsSnapshot> {
            unreachable!()
        }
        async fn set_fields(
            &self,
            _: &str,
            _: &SettingsVersion,
            _: Option<&str>,
            _: serde_json::Map<String, serde_json::Value>,
        ) -> rsi_settings_protocol::Result<SettingsSnapshot> {
            unreachable!()
        }
        async fn read(&self, _: &str) -> rsi_settings_protocol::Result<SettingsSnapshot> {
            Ok(SettingsSnapshot {
                scope_id: SettingsScopeId::parse("a".repeat(32)).unwrap(),
                revision: 0,
                value: self.0.clone().try_into()?,
            })
        }
        async fn list(
            &self,
            _: Option<&str>,
            _: usize,
        ) -> rsi_settings_protocol::Result<SettingsPage> {
            unreachable!()
        }
        async fn describe(&self, _: &str) -> rsi_settings_protocol::Result<SettingsDescription> {
            unreachable!()
        }
        async fn replace(
            &self,
            _: &str,
            _: &SettingsVersion,
            _: serde_json::Value,
        ) -> rsi_settings_protocol::Result<SettingsSnapshot> {
            unreachable!()
        }
        async fn clear(
            &self,
            _: &str,
            _: &SettingsVersion,
        ) -> rsi_settings_protocol::Result<SettingsSnapshot> {
            unreachable!()
        }
    }
    #[tokio::test]
    async fn catalog_failure_or_bound_keeps_setup_reachable_but_invalid_settings_still_fail() {
        let runtime = rsi_meta::Runtime::default();
        let context = runtime.root();
        let provider = context
            .apply(rsi_meta::ResolvedFactory::linked("test.settings", "1", rsi_meta::UpdateMode::Replayable, Arc::new(Settings(
                serde_json::json!({"default_model":{"deployment":"absent","model":"model"}}),
            ))), serde_json::Value::Null).await
            .unwrap();
        for (total, fail, expected) in [(0, true, "capacity"), (4097, false, "4096")] {
            let catalog = Catalog {
                total,
                fail,
                calls: AtomicUsize::new(0),
            };
            let reason = needs_setup(&context, &catalog)
                .await
                .unwrap()
                .expect("recoverable setup screen");
            assert!(reason.contains(expected), "{reason}");
            assert!(reason.contains("/model"));
            assert!(catalog.calls.load(Ordering::SeqCst) <= 16);
        }
        assert!(provider.dispose().await.is_clean());
        let _invalid = context
            .apply(
                rsi_meta::ResolvedFactory::linked(
                    "test.settings",
                    "1",
                    rsi_meta::UpdateMode::Replayable,
                    Arc::new(Settings(serde_json::json!({"default_model":false}))),
                ),
                serde_json::Value::Null,
            )
            .await
            .unwrap();
        let catalog = Catalog {
            total: 0,
            fail: false,
            calls: AtomicUsize::new(0),
        };
        assert!(needs_setup(&context, &catalog).await.is_err());
        assert_eq!(catalog.calls.load(Ordering::SeqCst), 0);
        assert!(runtime.shutdown().await.is_clean());
    }
    #[tokio::test]
    async fn catalog_scan_accepts_exact_bound_and_stops_when_startup_route_is_found() {
        let catalog = Catalog {
            total: 4096,
            fail: false,
            calls: AtomicUsize::new(0),
        };
        assert_eq!(
            setup::configured_models(&catalog, None)
                .await
                .unwrap()
                .len(),
            4096
        );
        assert_eq!(catalog.calls.load(Ordering::SeqCst), 16);
        let catalog = Catalog {
            total: 4097,
            fail: false,
            calls: AtomicUsize::new(0),
        };
        let model = ModelRef::new("test", "00000").unwrap();
        assert!(
            setup::configured_models(&catalog, Some(&model))
                .await
                .unwrap()
                .contains(&model)
        );
        assert_eq!(catalog.calls.load(Ordering::SeqCst), 1);
    }
}
