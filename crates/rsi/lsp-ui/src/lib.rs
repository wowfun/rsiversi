//! Product Service UI adapter for the independent language provider.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
use async_trait::async_trait;
use futures_util::future::BoxFuture;
use rsi_lsp as protocol;
use rsi_lsp::{LanguageContract, Location, Operation, Output, Query, QueryResult};
use rsi_meta::{
    ActivationPlan, ConfigValue, Context, MetaError, PluginFactory, PreparedActivation,
};
use rsi_session_protocol::SessionSourceLease;
use rsi_ui::{
    ActionContribution, ActionInput, ActionTarget, Contributions, Result, SurfaceContribution,
    SurfaceRenderer, TargetKind, UiAction, UiContract, UiElement, UiError, UiView,
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::{Borrow, Cow},
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};
use tokio_util::sync::CancellationToken;
/// Service-side read-only UI exported through the ordinary authenticated UI API.
#[derive(Debug, Clone, Default)]
pub struct LanguageUiFactory;
#[async_trait]
impl PluginFactory for LanguageUiFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(MetaError::InvalidInput(
                "Language UI config must be null".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<UiContract>()
            .requiring_local::<LanguageContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let lease = plan
            .local::<UiContract>()?
            .register(
                &plan,
                Contributions {
                    name: "rsi.lsp".into(),
                    surfaces: vec![SurfaceContribution {
                        name: "query".into(),
                        title: "Code intelligence".into(),
                        target: TargetKind::Surface,
                        renderer: Arc::new(Surface),
                    }],
                    actions: vec![ActionContribution {
                        name: "read".into(),
                        target: TargetKind::Surface,
                        handler: Arc::new(Read::default()),
                    }],
                    renderers: vec![],
                },
            )
            .map_err(|e| MetaError::Activation(e.to_string()))?;
        plan.defer(
            "withdraw language UI",
            Box::new(move || {
                Box::pin(async move {
                    if lease.dispose().await.is_clean() {
                        Ok(())
                    } else {
                        Err("Language UI cleanup failed".into())
                    }
                })
            }),
        )
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Action<'a> {
    Query { operation: Operation },
    Repeat { query: Cow<'a, Query> },
    Page { result: String, offset: usize },
    Open { location: Cow<'a, Location> },
    Start,
}
fn button(label: impl Into<String>, action: Action<'_>) -> UiElement {
    UiElement::Button {
        action: "read".into(),
        label: label.into(),
        value: serde_json::to_value(action).expect("closed language UI action"),
    }
}
fn text(value: impl Into<String>) -> UiElement {
    UiElement::Text { text: value.into() }
}
fn view(elements: Vec<UiElement>) -> UiView {
    UiView {
        title: "Code intelligence".into(),
        elements,
    }
}
fn start() -> UiView {
    let mut elements = vec![text(
        "Read current workspace code. Line and column are one-based Unicode characters. No edits are applied.",
    )];
    for (name, label, value) in [
        ("path", "Workspace file", "src/main.rs"),
        ("line", "Line", "1"),
        ("column", "Column", "1"),
    ] {
        elements.push(UiElement::Input {
            name: name.into(),
            label: label.into(),
            value: value.into(),
            multiline: false,
        });
    }
    for (label, operation) in [
        ("Find definition", Operation::Definition),
        ("Find references", Operation::References),
        ("Find implementation", Operation::Implementation),
        ("Read hover", Operation::Hover),
    ] {
        elements.push(button(label, Action::Query { operation }));
    }
    view(elements)
}
#[derive(Debug)]
struct Surface;
impl SurfaceRenderer for Surface {
    fn observes_target(&self) -> bool {
        false
    }

    fn render(&self, _: &Context) -> Result<UiView> {
        Ok(start())
    }
}
fn error(e: impl std::fmt::Display) -> UiError {
    UiError::Action(e.to_string())
}
const MAXIMUM_RESULTS: usize = 64;
#[derive(Clone, Debug)]
struct Binding {
    session: String,
    workspace: PathBuf,
    execution_generation: u64,
    provider: Weak<rsi_lsp::LanguageService>,
}
impl Binding {
    fn matches(&self, other: &Self) -> bool {
        self.session == other.session
            && self.workspace == other.workspace
            && self.execution_generation == other.execution_generation
            && self.provider.ptr_eq(&other.provider)
    }
}
#[derive(Debug, Default)]
struct Results {
    next: u64,
    entries: VecDeque<(String, Binding, Arc<Output>)>,
}
impl Results {
    fn insert(&mut self, binding: Binding, output: Arc<Output>) -> Result<String> {
        self.next = self.next.checked_add(1).ok_or(UiError::Capacity)?;
        let key = self.next.to_string();
        if self.entries.len() == MAXIMUM_RESULTS {
            self.entries.pop_front();
        }
        self.entries.push_back((key.clone(), binding, output));
        Ok(key)
    }
    fn get(&self, binding: &Binding, key: &str) -> Result<Arc<Output>> {
        self.entries.iter().find(|(id, owner, _)| id == key && owner.matches(binding))
            .map(|(_, _, output)| output.clone())
            .ok_or_else(|| error("Language result expired or belongs to another Session or provider; start a new query"))
    }
}
#[derive(Debug, Default)]
struct Read(Arc<Mutex<Results>>);
impl UiAction for Read {
    fn invoke(
        &self,
        target: ActionTarget,
        input: ActionInput,
    ) -> BoxFuture<'static, Result<UiView>> {
        let results = self.0.clone();
        Box::pin(async move {
            let stop = CancellationToken::new();
            let _guard = stop.clone().drop_guard();
            tokio::select! {biased;()=target.cancelled()=>Err(UiError::Retired),()=target.view_closed()=>Err(UiError::Retired),result=read(&results,target.context(),input,stop)=>visible_result(result)}
        })
    }
}
fn visible_result(result: Result<UiView>) -> Result<UiView> {
    match result {
        Err(UiError::Retired) => Err(UiError::Retired),
        Err(error) => {
            let message = error.to_string();
            Ok(view(vec![
                button("New language query", Action::Start),
                text(format!(
                    "Language read failed: {}",
                    &message[..message.floor_char_boundary(message.len().min(4096))]
                )),
            ]))
        }
        Ok(view) => Ok(view),
    }
}
fn form_query(operation: Operation, mut fields: BTreeMap<String, String>) -> Result<Query> {
    if fields.len() != 3 {
        return Err(error("Language query requires file, line and column"));
    }
    let mut field = |name: &str| {
        fields
            .remove(name)
            .ok_or_else(|| error("Missing language input"))
    };
    Ok(Query {
        operation,
        path: field("path")?,
        line: field("line")?.parse().map_err(|_| error("Invalid line"))?,
        column: field("column")?
            .parse()
            .map_err(|_| error("Invalid column"))?,
    })
}

async fn read(
    results: &Mutex<Results>,
    context: &Context,
    input: ActionInput,
    stop: CancellationToken,
) -> Result<UiView> {
    let fields = input.fields;
    let action: Action<'_> = serde_json::from_value(input.value)
        .map_err(|_| UiError::Invalid("Invalid language action".into()))?;
    let controller = context
        .lookup_local::<rsi_client::SessionControllerContract>()
        .ok_or(UiError::Retired)?;
    let source = context
        .lookup_local::<rsi_session_protocol::SessionSourceContract>()
        .ok_or(UiError::Retired)?;
    let service = context
        .lookup_local::<LanguageContract>()
        .ok_or(UiError::Retired)?;
    if !matches!(action, Action::Query { .. }) && !fields.is_empty() {
        return Err(error("Unexpected language fields"));
    }
    let acquire = || async {
        let lease = source.acquire().await.map_err(error)?;
        if lease.header().session_id() != controller.session_id() || lease.fence().is_retiring() {
            return Err(UiError::Retired);
        }
        Ok(lease)
    };
    let binding = |lease: &SessionSourceLease| Binding {
        session: controller.session_id().as_str().into(),
        workspace: lease.header().canonical_cwd().into(),
        execution_generation: lease.execution().binding().lease_generation(),
        provider: Arc::downgrade(&service),
    };
    let authority = |lease: &Arc<SessionSourceLease>| {
        protocol::LanguageWorkspace::new(
            lease.header().coordinates().clone(),
            Some(lease.execution().clone()),
        )
        .map(|workspace| workspace.retaining(lease.clone()))
        .map_err(error)
    };
    let query = match action {
        Action::Start => return Ok(start()),
        Action::Query { operation } => form_query(operation, fields)?,
        Action::Repeat { query } => query.into_owned(),
        Action::Page { result, offset } => {
            let lease = acquire().await?;
            let binding = binding(&lease);
            let output = results
                .lock()
                .expect("language results")
                .get(&binding, &result)?;
            if !matches!(&output.result, QueryResult::Locations { locations } if offset < locations.len())
            {
                return Err(error("Invalid language result cursor"));
            }
            return result_view(output, offset, |_| Ok(result));
        }
        Action::Open { location } => {
            location.range.validate().map_err(error)?;
            let lease = Arc::new(acquire().await?);
            let workspace = authority(&lease)?;
            return tokio::select! {
                biased;
                () = lease.fence().retired() => Err(UiError::Retired),
                source = service.current_file(workspace, location.path.clone(), stop) =>
                    current_view(&location, &source.map_err(error)?),
            };
        }
    };
    let lease = Arc::new(acquire().await?);
    let workspace = authority(&lease)?;
    let output = tokio::select! {
        biased;
        () = lease.fence().retired() => return Err(UiError::Retired),
        result = service.query(workspace, query.clone(), stop) => result,
    };
    match output {
        Ok(output) => result_view(output, 0, |output| {
            let owner = binding(&lease);
            let output = Arc::new(output);
            results
                .lock()
                .expect("language results")
                .insert(owner, output)
        }),
        Err(error) => Ok(view(vec![
            button("New language query", Action::Start),
            button(
                "Repeat query",
                Action::Repeat {
                    query: Cow::Owned(query),
                },
            ),
            text(format!("Language read failed: {error}")),
        ])),
    }
}
fn current_view(location: &Location, source: &str) -> Result<UiView> {
    let protocol::Range { start, end } = location.range;
    let offset = protocol::byte_offset(source, start).map_err(error)?;
    if end != start {
        // The action already admitted an ordered range. Continue at the validated start.
        let tail = protocol::Position {
            line: end.line - start.line,
            character: if start.line == end.line {
                end.character - start.character
            } else {
                end.character
            },
        };
        protocol::byte_offset(&source[offset..], tail).map_err(error)?;
    }
    let line_start = source[..offset].rfind('\n').map_or(0, |n| n + 1);
    let column = source[line_start..offset].chars().count() + 1;
    let window_start = source.floor_char_boundary(line_start.max(offset.saturating_sub(4096)));
    let end = source.floor_char_boundary((window_start + 12 * 1024).min(source.len()));
    Ok(view(vec![
        button("New language query", Action::Start),
        text("Current source. Edits may have moved the match."),
        UiElement::Field {
            label: "Location".into(),
            value: format!(
                "{}:{}:{}",
                location.path,
                location.range.start.line + 1,
                column
            ),
        },
        UiElement::Code {
            text: source[window_start..end].into(),
        },
    ]))
}
fn result_view<T: Borrow<Output>>(
    result: T,
    offset: usize,
    continuation: impl FnOnce(T) -> Result<String>,
) -> Result<UiView> {
    let output = result.borrow();
    let path = &output.query.path[..output
        .query
        .path
        .floor_char_boundary(output.query.path.len().min(512))];
    let mut elements = vec![
        button("New language query", Action::Start),
        button(
            "Repeat query",
            Action::Repeat {
                query: Cow::Borrowed(&output.query),
            },
        ),
        UiElement::Field {
            label: "Query".into(),
            value: format!(
                "{:?} · {}:{}:{}",
                output.query.operation, path, output.query.line, output.query.column
            ),
        },
    ];
    match &output.result {
        QueryResult::Hover { text: content, .. } => elements.push(if content.is_empty() {
            text("No hover reported.")
        } else {
            UiElement::Code {
                text: hover_code(content).unwrap_or_else(|| content.clone()),
            }
        }),
        QueryResult::Locations { locations } => {
            if locations.is_empty() {
                elements.push(text(
                    "No locations reported. The server may still be indexing.",
                ));
            }
            // Paths occur in both the label and action, with up to six JSON bytes per
            // byte. Leave space for the query, controls and snapshot envelope.
            let mut paths = 0;
            let page = &locations[offset..];
            let shown = page
                .iter()
                .take(16)
                .take_while(|location| {
                    paths += location.path.len();
                    paths <= 6 * 1024
                })
                .count();
            for group in page[..shown].chunk_by(|a, b| a.path == b.path) {
                let shared = group.len() > 1;
                if shared {
                    elements.push(UiElement::Field {
                        label: "File · line:column (UTF-16)".into(),
                        value: group[0].path.clone(),
                    });
                }
                for location in group {
                    let line = location.range.start.line + 1;
                    let column = location.range.start.character + 1;
                    let label = if shared {
                        format!("Open {line}:{column}")
                    } else {
                        format!("Open {}:{line} (UTF-16 column {column})", location.path)
                    };
                    elements.push(button(
                        label,
                        Action::Open {
                            location: Cow::Borrowed(location),
                        },
                    ));
                }
            }
            if shown < page.len() {
                elements.push(button(
                    "More locations",
                    Action::Page {
                        result: continuation(result)?,
                        offset: offset + shown,
                    },
                ));
            }
        }
    }
    Ok(view(elements))
}

// A plain-code view can omit Markdown fences only when all content is fenced.
fn hover_code(content: &str) -> Option<String> {
    let mut rest = content.trim();
    let mut out = String::new();
    while !rest.is_empty() {
        let (language, body) = rest.strip_prefix("```")?.split_once('\n')?;
        if language.contains('`') {
            return None;
        }
        let (code, after) = body.split_once("\n```")?;
        if !after.is_empty() && !after.starts_with(['\r', '\n']) {
            return None;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(code.trim_end_matches('\r'));
        rest = after.trim_start();
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_pages_preserve_results_and_reject_other_sessions_and_evicted_cursors() {
        let mut results = Results::default();
        let binding = Binding {
            session: "s".into(),
            workspace: "/workspace".into(),
            execution_generation: 1,
            provider: Weak::new(),
        };
        let output = |line: u32| {
            Arc::new(Output {
                query: Query {
                    operation: Operation::References,
                    path: "src/main.rs".into(),
                    line: 1,
                    column: 1,
                },
                result: QueryResult::Locations {
                    locations: (0..32)
                        .map(|index| Location {
                            path: "src/main.rs".into(),
                            range: rsi_lsp::Range {
                                start: rsi_lsp::Position {
                                    line: line + index,
                                    character: 0,
                                },
                                end: rsi_lsp::Position {
                                    line: line + index,
                                    character: 0,
                                },
                            },
                        })
                        .collect(),
                },
            })
        };
        let key = results.insert(binding.clone(), output(0)).unwrap();
        results.insert(binding.clone(), output(100)).unwrap();
        let original = results.get(&binding, &key).unwrap();
        let second = result_view(original.as_ref(), 16, |_| {
            panic!("last page has no continuation")
        })
        .unwrap();
        second.validate().unwrap();
        assert!(
            second
                .elements
                .iter()
                .any(|e| matches!(e, UiElement::Button{label,..} if label == "Open 17:1"))
        );
        assert!(
            !second
                .elements
                .iter()
                .any(|e| matches!(e, UiElement::Button{label,..} if label == "More locations"))
        );
        let mut other = binding.clone();
        other.session = "other".into();
        assert!(results.get(&other, &key).is_err());
        other = binding.clone();
        other.workspace = "/other".into();
        assert!(results.get(&other, &key).is_err());
        other = binding.clone();
        other.execution_generation = 2;
        assert!(results.get(&other, &key).is_err());
        for _ in 0..MAXIMUM_RESULTS - 1 {
            results.insert(binding.clone(), output(200)).unwrap();
        }
        assert_eq!(results.entries.len(), MAXIMUM_RESULTS);
        assert!(results.get(&binding, &key).is_err());
        // Existing renderers keep their bounded Arc even when the cursor expires.
        assert!(
            matches!(&original.result, QueryResult::Locations{locations} if locations[16].range.start.line == 16)
        );
    }
    #[test]
    fn read_failure_is_visible_and_retirement_remains_terminal() {
        let view =
            visible_result(Err(UiError::Action("language protocol rejected".into()))).unwrap();
        view.validate().unwrap();
        assert!(view.elements.iter().any(
            |e| matches!(e,UiElement::Text{text} if text.contains("language protocol rejected"))
        ));
        assert!(matches!(
            visible_result(Err(UiError::Retired)),
            Err(UiError::Retired)
        ));
    }
    #[test]
    fn current_view_uses_scalar_column_and_rejects_mid_surrogate() {
        let source = "let emoji = \"😀\"; Bird\n";
        let start = protocol::position(source, 1, 18).unwrap();
        let location = Location {
            path: "src/main.rs".into(),
            range: rsi_lsp::Range {
                start,
                end: rsi_lsp::Position {
                    line: 0,
                    character: start.character + 4,
                },
            },
        };
        let view = current_view(&location, source).unwrap();
        view.validate().unwrap();
        assert!(view.elements.iter().any(|e|matches!(e,UiElement::Field{label,value}if label=="Location"&&value=="src/main.rs:1:18")));
        let mut across = location.clone();
        across.range.end = rsi_lsp::Position {
            line: 1,
            character: 1,
        };
        assert!(current_view(&across, "let emoji = \"😀\"; Bird\r\n😀\n").is_err());
        across.range.end.character = 2;
        assert!(current_view(&across, "let emoji = \"😀\"; Bird\r\n😀\n").is_ok());
        let invalid = Location {
            path: location.path,
            range: rsi_lsp::Range {
                start: rsi_lsp::Position {
                    line: 0,
                    character: 14,
                },
                end: rsi_lsp::Position {
                    line: 0,
                    character: 15,
                },
            },
        };
        assert!(current_view(&invalid, source).is_err());
    }
    fn location(path: String, line: u32) -> Location {
        let start = rsi_lsp::Position { line, character: 0 };
        Location {
            path,
            range: rsi_lsp::Range { start, end: start },
        }
    }

    #[test]
    fn self_contained_results_never_request_cache_space() {
        for result in [
            QueryResult::Hover {
                text: "struct Bird;".into(),
                range: None,
            },
            QueryResult::Locations { locations: vec![] },
            QueryResult::Locations {
                locations: vec![location("bird.rs".into(), 0)],
            },
        ] {
            let output = Output {
                query: Query {
                    operation: Operation::Definition,
                    path: "bird.rs".into(),
                    line: 1,
                    column: 1,
                },
                result,
            };
            let view = result_view(output, 0, |_| panic!("result fits on one page")).unwrap();
            view.validate().unwrap();
        }
    }

    #[test]
    fn query_form_requires_only_the_three_named_fields() {
        let mut fields = BTreeMap::from([
            ("path".into(), "bird.rs".into()),
            ("line".into(), "42".into()),
            ("column".into(), "12".into()),
        ]);
        let query = form_query(Operation::Definition, fields.clone()).unwrap();
        assert_eq!(
            (query.path.as_str(), query.line, query.column),
            ("bird.rs", 42, 12)
        );
        fields.insert("extra".into(), "1".into());
        assert!(form_query(Operation::Definition, fields.clone()).is_err());
        fields.remove("column");
        assert!(form_query(Operation::Definition, fields.clone()).is_err());
        fields.remove("extra");
        fields.insert("column".into(), "-1".into());
        assert!(form_query(Operation::Definition, fields).is_err());
    }

    #[test]
    fn adjacent_matches_share_a_heading_and_keep_exact_actions() {
        let locations = ["bird.rs", "bird.rs", "fish.rs", "bird.rs"]
            .into_iter()
            .zip(0..)
            .map(|(path, line)| location(path.into(), line))
            .collect::<Vec<_>>();
        let output = Output {
            query: Query {
                operation: Operation::References,
                path: "bird.rs".into(),
                line: 1,
                column: 1,
            },
            result: QueryResult::Locations {
                locations: locations.clone(),
            },
        };
        let query = output.query.clone();
        let view = result_view(output, 0, |_| panic!("one page")).unwrap();
        assert_eq!(
            view.elements
                .iter()
                .filter(|el| matches!(el, UiElement::Field{value,..} if value=="bird.rs"))
                .count(),
            1
        );
        let mut opened = Vec::new();
        let mut repeated = None;
        for element in view.elements {
            if let UiElement::Button { value, .. } = element {
                match serde_json::from_value(value).unwrap() {
                    Action::Open { location } => opened.push(location.into_owned()),
                    Action::Repeat { query } => repeated = Some(query.into_owned()),
                    _ => {}
                }
            }
        }
        assert_eq!(repeated, Some(query));
        assert_eq!(opened, locations);
    }

    #[test]
    fn escaped_filenames_fit_the_full_model_on_every_page() {
        let path = "\u{1}".repeat(4096);
        let output = Output {
            query: Query {
                operation: Operation::References,
                path: path.clone(),
                line: 1,
                column: 1,
            },
            result: QueryResult::Locations {
                locations: (0..4).map(|line| location(path.clone(), line)).collect(),
            },
        };
        let mut offset = 0;
        loop {
            let view = result_view(&output, offset, |_| Ok("cursor".into())).unwrap();
            let next = view.elements.iter().find_map(|el| match el {
                UiElement::Button { value, .. } if value["kind"] == "page" => {
                    value["offset"].as_u64()
                }
                _ => None,
            });
            let shown = view
                .elements
                .iter()
                .filter(|el| matches!(el,UiElement::Button {value,..} if value["kind"]=="open"))
                .count();
            assert!(shown > 0);
            rsi_ui::UiModel::standard(view).validate().unwrap();
            offset += shown;
            let Some(next) = next else { break };
            assert_eq!(next, offset as u64);
        }
        assert_eq!(offset, 4);
    }

    #[test]
    fn hover_removes_only_standalone_fences() {
        assert_eq!(
            hover_code("```rust\nstruct Bird;\n```\n\n```rust\nimpl Bird {}\n```").as_deref(),
            Some("struct Bird;\n\nimpl Bird {}")
        );
        for literal in [
            "plain",
            "```rust\nunfinished",
            "```rust\nfn f() {}\n```\nSee also bird.rs",
        ] {
            assert_eq!(hover_code(literal), None);
        }
    }
    #[test]
    fn result_pages_and_long_unicode_source_stay_inside_shared_view_bounds() {
        let query = Query {
            operation: Operation::References,
            path: "src/main.rs".into(),
            line: 1,
            column: 1,
        };
        let locations = (0..128)
            .map(|_| Location {
                path: "a".repeat(128),
                range: rsi_lsp::Range {
                    start: rsi_lsp::Position {
                        line: 0,
                        character: 0,
                    },
                    end: rsi_lsp::Position {
                        line: 0,
                        character: 0,
                    },
                },
            })
            .collect();
        let view = result_view(
            &Output {
                query,
                result: QueryResult::Locations { locations },
            },
            0,
            |_| Ok("1".into()),
        )
        .unwrap();
        view.validate().unwrap();
        assert_eq!(
            view.elements
                .iter()
                .filter(|e| matches!(e,UiElement::Button{label,..}if label.starts_with("Open ")))
                .count(),
            16
        );
        assert!(
            view.elements
                .iter()
                .any(|e| matches!(e,UiElement::Button{label,..}if label=="More locations"))
        );
        assert!(
            view.elements.iter().any(|element| matches!(element,
                UiElement::Button {label, value, ..}
                if label == "More locations" && value.get("query").is_none()
            )),
            "pagination must address retained results, not rerun a query"
        );
        let source = "界😀".repeat(100_000);
        let start = protocol::position(&source, 1, 100_000).unwrap();
        let view = current_view(
            &Location {
                path: "a.rs".into(),
                range: rsi_lsp::Range { start, end: start },
            },
            &source,
        )
        .unwrap();
        view.validate().unwrap();
        assert!(
            view.elements
                .iter()
                .any(|e| matches!(e,UiElement::Code{text}if text.len()<=12*1024&&!text.is_empty()))
        );
    }
}
