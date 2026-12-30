use super::*;

pub(super) enum ExtensionView {
    Menu,
    Detail(String),
}

impl Client {
    pub(super) fn refresh_extensions(&mut self) {
        match self.extension_view.take() {
            Some(ExtensionView::Menu) if self.state.menu.is_some() => self.extension_menu(),
            Some(ExtensionView::Detail(producer)) if self.state.detail.is_some() => {
                self.extension_detail(&producer);
            }
            _ => {}
        }
    }
    pub(super) fn extension_menu(&mut self) {
        self.extension_view = Some(ExtensionView::Menu);
        let previous = self
            .state
            .menu
            .as_ref()
            .and_then(|m| m.items.get(m.selected));
        let mut menu = Menu {
            title: String::new(),
            selected: 0,
            items: Vec::new(),
        };
        if let Some(snapshot) = &self.projections {
            let snapshot = snapshot.snapshot();
            menu.title = format!("Extension state · {:?}", snapshot.cursor());
            if !self.projection_notice.is_empty() {
                menu.title.push_str(" · unavailable, last snapshot");
            }
            menu.items.reserve(snapshot.entries().len());
            for entry in snapshot.entries() {
                let producer = entry.producer().as_str();
                if let Some((_, Action::Extension(id))) = previous
                    && id == producer
                {
                    menu.selected = menu.items.len();
                }
                let label = if entry.failure().is_some() {
                    format!("{producer} · producer failed")
                } else {
                    producer.to_owned()
                };
                menu.items
                    .push((label, Action::Extension(producer.to_owned())));
            }
        } else {
            menu.title = "Extension state · waiting for baseline".into();
        }
        self.state.menu = Some(menu);
    }
    pub(super) fn extension_detail(&mut self, producer: &str) {
        self.extension_view = Some(ExtensionView::Detail(producer.into()));
        let Some(snapshot) = &self.projections else {
            return;
        };
        let Some(entry) = snapshot
            .snapshot()
            .entries()
            .iter()
            .find(|entry| entry.producer().as_str() == producer)
        else {
            return;
        };
        let value = entry.view().map_or_else(
            || format!("Producer failed: {}", entry.failure().unwrap_or_default()),
            |value| transcript::json_window(value.value()),
        );
        self.state.open_detail(format!(
            "{producer} · {:?}\n{}\n\n{value}",
            snapshot.snapshot().cursor(),
            self.projection_notice
        ));
    }

    pub(super) fn command_menu(&mut self) {
        let controller = self.controller.clone();
        self.spawn(async move {
            let commands = controller.commands().await.map_err(error)?;
            Ok(Update::Menu(Menu {
                title: format!("Session commands · {:?}", commands.revision()),
                selected: 0,
                items: commands
                    .commands()
                    .iter()
                    .filter(|entry| entry.composer_input().is_some())
                    .map(|entry| {
                        (
                            format!("/{} · {}", entry.name(), entry.description()),
                            Action::CommandHelp(entry.name().into(), entry.description().into()),
                        )
                    })
                    .collect(),
            }))
        });
    }
    pub(super) fn command_result(&mut self) {
        let view = self.command.view();
        if let Some(pending) = view.pending {
            self.state
                .notice(format!("Querying command {}", pending.request_id));
            let command = self.command.clone();
            let controller = self.controller.clone();
            self.spawn(async move {
                let receipt = command.refresh(&controller).await.map_err(error)?;
                Ok(Update::Notice(format!(
                    "Command {} · {:?}",
                    receipt.request_id(),
                    receipt.outcome()
                )))
            });
        } else if let Some(receipt) = view.receipt {
            self.state
                .open_detail(serde_json::to_string_pretty(&receipt).expect("receipt serializes"));
        } else {
            self.state.info("No Session command result");
        }
    }
    pub(super) fn command_finished(
        &mut self,
        result: rsi_session_protocol::Result<rsi_agent_session_protocol::SessionCommandReceipt>,
    ) {
        self.submission.busy = false;
        if let Some(request) = self.submission.request.take() {
            self.steers
                .remove(self.state.header.session_id(), &request.message_id);
            if result.is_err()
                && self.state.editor.text().is_empty()
                && let [MessageInput::Text { text }] = &*request.content
            {
                let _ = self.state.editor.insert(text);
            }
        }
        self.submission.rejected = false;
        match result {
            Ok(_) => self.state.info(""),
            Err(error) => self.state.notice(error.to_string()),
        }
    }
}
