//! Native projection of the shared configuration-granted plugin workbench.
use super::*;
use rsi_configuration_api::{McpTransportKind, RetrievalCredential};
use rsi_workbench_ui::{PluginsCommand, PluginsView, RetrievalCommand};
impl Client {
    pub(super) fn plugins(&mut self, command: PluginsCommand) {
        let Some(feature) = self.plugins.clone() else {
            self.state
                .notice("Plugin status is unavailable on this connection");
            return;
        };
        self.state.open_detail("Reading plugin status…".into());
        self.spawn_detail(async move {
            // Failed reads publish a redacted unavailable state, with a refresh action.
            let _result = feature.command(command).await;
            Ok(Update::Plugins(Box::new(feature.snapshot())))
        });
        self.state.info("Reading plugin status…");
    }
}
impl State {
    #[expect(
        clippy::too_many_lines,
        reason = "One exhaustive projection keeps related state transitions and ownership visible together"
    )]
    pub(super) fn show_plugins(
        &mut self,
        view: PluginsView,
        projections: Option<&rsi_session_protocol::ProjectionSnapshot>,
    ) {
        use std::fmt::Write as _;
        let mut text = String::from("Plugins");
        self.open_detail(String::new());
        let mut actions = vec![(
            "Refresh plugin status".into(),
            Action::Plugins(PluginsCommand::Refresh),
        )];
        if view.leaves.available {
            actions.push(("Manage Host Profiles".into(), Action::Profiles));
        }
        actions.push((
            "Host plugins".into(),
            Action::Plugins(PluginsCommand::Select {
                target: rsi_configuration_api::PluginStatusTarget::Host,
            }),
        ));
        actions.push((
            "Current preset configuration".into(),
            Action::Plugins(PluginsCommand::Select {
                target: rsi_configuration_api::PluginStatusTarget::Preset {
                    id: projections
                        .and_then(|view| view.snapshot().selected_preset())
                        .unwrap_or_else(|| self.header.agent_preset_id())
                        .clone(),
                },
            }),
        ));
        actions.push((
            "Session resident generation".into(),
            Action::Plugins(PluginsCommand::Select {
                target: rsi_configuration_api::PluginStatusTarget::Session {
                    target: self.header.session_id().clone(),
                },
            }),
        ));
        let _ = writeln!(text, "\nSource: {:?}", view.target);
        for guidance in &view.guidance {
            let _ = writeln!(text, "{guidance}");
        }
        if view.retrieval_available {
            text.push_str("\nWeb retrieval · settings: rsi.retrieval\nSelect web_fetch and web_search for new Sessions. Both start disabled.\nThe paid DeepSeek APIs share a Retrieval key. Search sends Tool queries and Fetch sends public URLs including their queries.\nHistory uses recorded sources.\n");
            let can_set = view.actions.iter().any(|name| name == "retrieval_set");
            let can_unset = view.actions.iter().any(|name| name == "retrieval_unset");
            for provider in [RetrievalCredential::Exa, RetrievalCredential::DeepSeek] {
                actions.push((
                    format!("Read {provider} credential status"),
                    Action::Plugins(PluginsCommand::Retrieval {
                        provider,
                        command: RetrievalCommand::Status,
                    }),
                ));
                if can_set {
                    actions.push((
                        format!("Set {provider} credential…"),
                        Action::IntegrationCredential(setup::IntegrationCredential::Retrieval(
                            provider,
                        )),
                    ));
                }
                if can_unset {
                    actions.push((
                        format!("Remove {provider} credential"),
                        Action::Plugins(PluginsCommand::Retrieval {
                            provider,
                            command: RetrievalCommand::Unset,
                        }),
                    ));
                }
            }
            if let Some(status) = &view.retrieval_credential {
                let _ = writeln!(
                    text,
                    "{} credential · {:?} · {}",
                    status.provider,
                    status.availability,
                    if status.editable {
                        "editable"
                    } else {
                        "read only"
                    }
                );
            }
            if let Some(notice) = &view.retrieval_notice {
                let _ = writeln!(text, "{notice}");
            }
        }
        if view.mcp_available {
            actions.push((
                "Read MCP status".into(),
                Action::Plugins(PluginsCommand::McpStatus),
            ));
            let can_refresh = view.actions.iter().any(|name| name == "mcp_refresh");
            if can_refresh {
                actions.push((
                    "Apply and refresh HTTP MCP endpoints".into(),
                    Action::Plugins(PluginsCommand::McpRefresh { server: None }),
                ));
            }
            let notice = view.mcp_notice.as_deref().unwrap_or(
                "New Sessions use verified catalogs. Existing Sessions retain saved schemas.",
            );
            let _ = writeln!(text, "\nMCP\n{notice}");
            if let Some(mcp) = &view.mcp {
                let _ = writeln!(
                    text,
                    "New catalog: {} · Saved settings: {}",
                    if mcp.fresh_ready {
                        "ready".into()
                    } else {
                        mcp.fresh_error
                            .map_or_else(|| "unavailable".into(), |error| error.to_string())
                    },
                    if mcp.settings_pending {
                        "apply needed"
                    } else {
                        "applied"
                    }
                );
                for server in &mcp.servers {
                    let (transport, action) = match server.transport {
                        McpTransportKind::Http => ("HTTP", Some("Refresh")),
                        McpTransportKind::Stdio => ("Local command", Some("Run")),
                        McpTransportKind::SshStdio => ("SSH command", None),
                    };
                    let _ = writeln!(
                        text,
                        "\n{} · {transport} · {} · epoch {}",
                        server.id,
                        if server.ready {
                            "ready".into()
                        } else {
                            server
                                .error
                                .map_or_else(|| "unavailable".into(), |error| error.to_string())
                        },
                        server.epoch
                    );
                    if let Some(digest) = &server.last_verified_sha256 {
                        let _ = writeln!(text, "  Last verified: {}", &digest[..12]);
                    }
                    for tool in &server.tools {
                        let _ = writeln!(
                            text,
                            "  {} {}",
                            if tool.selected {
                                "[selected]"
                            } else {
                                "[available]"
                            },
                            tool.name
                        );
                    }
                    if can_refresh
                        && server.enabled
                        && let Some(label) = action
                    {
                        actions.push((
                            format!("{label} {}", server.id),
                            Action::Plugins(PluginsCommand::McpRefresh {
                                server: Some(server.id.clone()),
                            }),
                        ));
                    }
                    if let Some(reference) = &server.credential {
                        let target = rsi_configuration_api::McpCredentialTarget {
                            server: server.id.clone(),
                            reference: reference.clone(),
                        };
                        actions.push((
                            format!("Credential for {} · {}", server.id, reference.slot()),
                            Action::IntegrationCredential(setup::IntegrationCredential::Mcp(
                                target.clone(),
                            )),
                        ));
                        actions.push((
                            format!("Remove credential for {}", server.id),
                            Action::Plugins(PluginsCommand::McpCredentialUnset { target }),
                        ));
                    }
                }
            }
        }
        if let Some(page) = view.page {
            let _ = write!(
                text,
                "\nDesired {} · Observed {}\nProfile {:?} · Watcher {:?}\nEntries {}–{} of {}\n",
                page.desired_revision,
                page.observed_revision,
                page.health,
                page.watcher,
                page.offset + usize::from(!page.plugins.is_empty()),
                page.offset + page.plugins.len(),
                page.total
            );
            let _ = writeln!(
                text,
                "\nAvailability: {:?} · Preset root: {:?}",
                page.context.availability, page.context.preset_source
            );
            if let Some(digest) = page.context.source_digest {
                let _ = writeln!(text, "Source digest: {digest}");
            }
            for row in page.plugins {
                let _ = writeln!(
                    text,
                    "  Origin: {:?} · Reasons: {:?}",
                    row.origin, row.diagnostics
                );
                let observed = row.observed.map_or_else(
                    || "Not observed".into(),
                    |state| format!("{:?} · {}", state.state, state.plugin),
                );
                let _ = write!(
                    text,
                    "\n{}\n  Desired: {} · {}\n  Observed: {}\n",
                    row.instance,
                    row.desired_plugin.as_deref().unwrap_or("Removed"),
                    if row.enabled { "enabled" } else { "disabled" },
                    observed
                );
            }
            self.detail_previous = (page.offset > 0).then(|| {
                Action::Plugins(PluginsCommand::Page {
                    ticket: view.ticket.clone(),
                    offset: page.offset.saturating_sub(32),
                })
            });
            self.detail_next = page.next_offset.map(|offset| {
                Action::Plugins(PluginsCommand::Page {
                    ticket: view.ticket,
                    offset,
                })
            });
        }
        if let Some(message) = view.diagnostic {
            let _ = write!(text, "\nUnavailable: {message}");
        }
        self.detail = Some(super::super::terminal_text(&text));
        self.detail_actions = Some(Menu {
            title: "Plugins".into(),
            selected: 0,
            items: actions,
        });
        self.info("←/→ pages · ↑/↓ scroll · Enter actions · Esc returns to draft");
    }
}
