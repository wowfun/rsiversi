//! Fixed-cut, backpressured Session artifacts.
#![deny(unsafe_code)]
mod diagnostic;
mod input;
mod native;
mod projection;
#[cfg(test)]
mod tests;
use futures_util::{Stream, StreamExt};
pub use native::{FileWriteError, write_file, write_stream};
use rsi_agent_session_protocol::{SessionFact, SessionHeader, SessionId};
use rsi_agent_store_protocol::{
    InheritedInterval, SessionStore, SessionValidationLease, StoreError,
};
use rsi_session_protocol::{
    Result, SessionError,
    export::{
        CHUNK_BYTES, ExportEvent, ExportFormat, ExportInclude, ExportOptions, ExportStream,
        ExportVerifier, default_filename,
    },
};
use serde_json::{Value, json};
use std::{pin::Pin, sync::Arc};
use tokio_util::sync::CancellationToken;

type TextStream = Pin<Box<dyn Stream<Item = Result<String>> + Send>>;
const FACT_PAGE_COUNT: usize = 32;
type FactStream<'a> = Pin<Box<dyn Stream<Item = Result<SessionFact>> + Send + 'a>>;

#[derive(Clone, Copy)]
struct Interval<'a> {
    header: &'a SessionHeader,
    access: Option<&'a rsi_agent_store_protocol::InheritedAccess>,
    after: u64,
    through: u64,
}

impl<'a> Interval<'a> {
    fn inherited(row: &'a InheritedInterval) -> Self {
        let origin = row
            .source
            .history_origin()
            .expect("authenticated parent interval");
        Self {
            header: &row.parent,
            access: Some(&row.access),
            after: origin.resolved_after_seq,
            through: origin.resolved_fact_seq,
        }
    }
}
struct Cut {
    context_budget: rsi_agent_context::ContextBudget,
    store: Arc<dyn SessionStore>,
    header: Arc<SessionHeader>,
    through: u64,
    inherited: Vec<InheritedInterval>,
    _lease: Option<SessionValidationLease>,
}

impl Cut {
    fn intervals(&self) -> impl DoubleEndedIterator<Item = Interval<'_>> {
        self.inherited
            .iter()
            .map(Interval::inherited)
            .chain((self.through != 0).then_some(Interval {
                header: &self.header,
                access: None,
                after: 0,
                through: self.through,
            }))
    }
}

/// Header and local publication state frozen by the authorizing Session owner.
#[derive(Debug)]
pub enum ExportSession {
    /// Only the captured ancestors can supply Facts.
    Draft(Arc<SessionHeader>),
    /// The local Store must contain this exact Header.
    Published(Arc<SessionHeader>),
}

/// Captures the selected source intervals before producing a lazy artifact.
///
/// # Errors
/// Rejects an unavailable source or a changed Header or fork boundary.
pub async fn export(
    store: Arc<dyn SessionStore>,
    session: ExportSession,
    options: ExportOptions,
    stopped: CancellationToken,
    context_budget: rsi_agent_context::ContextBudget,
) -> Result<ExportStream> {
    let (header, through, lease) = match session {
        ExportSession::Draft(header) => (header, 0, None),
        ExportSession::Published(header) => {
            let id = header.session_id();
            let lease = store.prepare_session(id).await.map_err(store_error)?;
            let summary = store.session_summary(id).await.map_err(store_error)?;
            if summary.is_blank() {
                return Err(SessionError::NotFound("export source".into()));
            }
            if summary.header != *header {
                return Err(invalid("export Header changed"));
            }
            (header, summary.durable_fact_seq, Some(lease))
        }
    };
    let inherited = rsi_agent_store_protocol::capture_inherited_intervals(store.as_ref(), &header)
        .await
        .map_err(|error| match error {
            rsi_agent_store_protocol::InheritedReadError::Store(error) => store_error(error),
            other => invalid(&format!("export {other}")),
        })?;
    Ok(stream(
        Cut {
            context_budget,
            store,
            header,
            through,
            inherited,
            _lease: lease,
        },
        options,
        stopped,
    ))
}
fn stream(cut: Cut, options: ExportOptions, stopped: CancellationToken) -> ExportStream {
    let header = &cut.header;
    let start = ExportEvent::Start {
        session_id: header.session_id().clone(),

        through_seq: cut.through.to_string(),
        filename: default_filename(header.session_id(), options.format),
        options: options.clone(),
    };
    let source = async_stream::try_stream! {
        yield start;
        let mut source = document(cut, options);
        let mut offset = 0u64;
        while let Some(text) = source.next().await {
            let text = text?;
            let mut remaining = text.as_str();
            while !remaining.is_empty() {
                let mut end = remaining.len().min(CHUNK_BYTES);
                while !remaining.is_char_boundary(end) { end -= 1; }
                let chunk = &remaining[..end];
                let event = ExportEvent::Chunk { offset: offset.to_string(), text: chunk.into() };
                offset = offset.checked_add(end as u64).ok_or_else(|| invalid("export length overflow"))?;
                yield event;
                remaining = &remaining[end..];
            }
        }
        yield ExportEvent::Complete { bytes: offset.to_string() };
    };
    Box::pin(async_stream::try_stream! {
        tokio::pin!(source);
        loop {
            let item = tokio::select! { biased;
                () = stopped.cancelled() => Some(Err(SessionError::Backend("Session export stopped".into()))),
                item = source.next() => item,
            };
            let Some(item) = item else { break; };
            yield item?;
        }
    })
}

fn page_limit(count: u64) -> usize {
    usize::try_from(count.min(FACT_PAGE_COUNT as u64)).expect("bounded page")
}

fn facts<'a>(store: &'a dyn SessionStore, interval: Interval<'a>) -> FactStream<'a> {
    Box::pin(async_stream::try_stream! {
        let mut after = interval.after;
        while after < interval.through {
            let limit = page_limit(interval.through - after);
            let bytes = rsi_agent_store_protocol::MAXIMUM_STORE_FACT_PAGE_BYTES;
            let page = match interval.access {
                Some(access) => store
                    .read_inherited_facts(access, rsi_agent_store_protocol::InheritedCursor::After(after), limit, bytes)
                    .await.map_err(store_error)?,
                None => store.read_facts(interval.header.session_id(), after, limit, bytes)
                    .await.map_err(store_error)?.facts,
            };
            if page.is_empty() { Err(invalid("export history made no progress"))?; }
            for fact in page {
                if fact.seq() != after + 1 || fact.seq() > interval.through { Err(invalid("export history escaped its cut"))?; }
                after = fact.seq();
                yield fact;
            }
        }
    })
}

#[allow(clippy::too_many_lines)] // One demand-driven stream owns section framing and backpressure.
fn document(cut: Cut, options: ExportOptions) -> TextStream {
    Box::pin(async_stream::try_stream! {
        let json_format = options.format == ExportFormat::Json;
        let reasoning = options.has(ExportInclude::Reasoning);
        let mut latest = None;
        if json_format { yield "{\n".into(); }
        let mut first_section = true;
        for (section, name) in [
            (ExportInclude::Header, "header"), (ExportInclude::Messages, "messages"),
            (ExportInclude::ProviderInputEvidence, "provider_input_evidence"),
            (ExportInclude::LastProviderRequest, "last_provider_request"),
            (ExportInclude::LastProviderResponse, "last_provider_response"),
        ] {
            if !options.has(section) { continue; }
            if section == ExportInclude::LastProviderRequest ||
                (section == ExportInclude::LastProviderResponse && !options.has(ExportInclude::LastProviderRequest)) {
                latest = diagnostic::latest(&cut).await?;
            }
            if json_format {
                yield format!("{}  {name:?}: ", if first_section { "" } else { ",\n" });
            } else { yield format!("# {}\n\n", name.replace('_', " ")); }
            first_section = false;
            match section {
                ExportInclude::Header => {
                    let mut header = serde_json::to_value(cut.header.as_ref()).map_err(encoding)?;
                    if let Some(settings) = header.get_mut("settings").and_then(Value::as_object_mut) { settings.remove("system_prompt"); }
                    if let Some(object) = header.as_object_mut() { object.remove("spawn_role"); object.remove("delegation_policy"); }
                    let value = json!({"session": header,"options":options,"through_seq":cut.through.to_string()});
                    yield render_value(&value, json_format)?;
                }
                ExportInclude::LastProviderRequest => {
                    let diagnostic = match &latest {
                        Some(latest) => diagnostic::request(&cut, latest).await?,
                        None => diagnostic::Diagnostic { value: json!({"availability":"unavailable","reason":"no_completed_conversation"}), credit: None },
                    };
                    if !options.has(ExportInclude::LastProviderResponse) { latest = None; }
                    let (text, _credit) = diagnostic.render(json_format)?;
                    yield text;
                }
                ExportInclude::Messages | ExportInclude::ProviderInputEvidence | ExportInclude::LastProviderResponse => {
                    let mut response = None;
                    let (single, all) = if section == ExportInclude::LastProviderResponse {
                        let Some(last) = latest.take() else {
                            yield render_value(&json!({"availability":"unavailable","reason":"no_completed_conversation"}), json_format)?;
                            continue;
                        };
                        let metadata = json!({"raw":false,"reconstructed":true,"session_id":last.interval.header.session_id(),"effect_id":last.effect,"intent_seq":last.intent.to_string(),"completed_seq":last.response.seq().to_string()});
                        if json_format {
                            let mut text = serde_json::to_string(&metadata).map_err(encoding)?;
                            text.pop();
                            yield format!("{text},\"events\":");
                        } else { yield render_value(&metadata, false)?; }
                        response = Some(last.response);
                        (Some(last.interval), None)
                    } else { (None, Some(cut.intervals())) };
                    if json_format { yield "[\n".into(); }
                    let mut first = true;
                    for interval in single.into_iter().chain(all.into_iter().flatten()) {
                        let mut records = projection::records(cut.store.as_ref(), interval, section, reasoning, response.take());
                        let mut markdown = projection::Markdown::default();
                        while let Some(record) = records.next().await {
                            let record = record?;
                            if json_format && !first { yield ",\n".into(); }
                            first = false;
                            yield if json_format { serde_json::to_string(&record).map_err(encoding)? } else { markdown.record(record)? };
                        }
                        if !json_format { yield markdown.finish().into(); }
                    }
                    if json_format {
                        yield if section == ExportInclude::LastProviderResponse { "\n]}".into() } else { "\n]".into() };
                    }
                }
                ExportInclude::Reasoning => unreachable!("reasoning is a modifier"),
            }
            if !json_format { yield "\n".into(); }
        }
        if json_format { yield "\n}\n".into(); }
    })
}
struct JsonBuffer<'a> {
    bytes: Vec<u8>,
    credit: Option<&'a mut rsi_agent_context::ContextCredit>,
}

impl JsonBuffer<'_> {
    fn reserve(&mut self, additional: usize, preferred: usize) -> Result<()> {
        let space = self.bytes.capacity() - self.bytes.len();
        if additional > space {
            let grant = match &mut self.credit {
                Some(credit) => credit
                    .grow(additional - space, preferred)
                    .map_err(|_| SessionError::Capacity)?,
                None => preferred.max(additional - space),
            };
            self.bytes.reserve_exact(space + grant);
        }
        Ok(())
    }

    fn fence(&mut self) -> Result<()> {
        let mut longest = 2;
        let mut run = 0;
        for &byte in &self.bytes {
            if byte == b'`' {
                run += 1;
                longest = longest.max(run);
            } else {
                run = 0;
            }
        }
        let width = longest + 1;
        let language = b"json\n";
        let ending = b"\n\n";
        self.reserve(width * 2 + language.len() + 1 + ending.len(), 0)?;
        // Build the opener in spare capacity and move it to the front in one pass.
        self.bytes.resize(self.bytes.len() + width, b'`');
        self.bytes.extend_from_slice(language);
        self.bytes.rotate_right(width + language.len());
        self.bytes.push(b'\n');
        self.bytes.resize(self.bytes.len() + width, b'`');
        self.bytes.extend_from_slice(ending);
        Ok(())
    }
}

impl std::io::Write for JsonBuffer<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        // Leave room for the closing delimiters after a large string fragment.
        self.reserve(bytes.len(), self.bytes.capacity().max(bytes.len() + 128))
            .map_err(|_| std::io::ErrorKind::OutOfMemory)?;
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn render_json(
    value: &impl serde::Serialize,
    json_format: bool,
    credit: Option<&mut rsi_agent_context::ContextCredit>,
) -> Result<String> {
    let mut output = JsonBuffer {
        bytes: Vec::new(),
        credit,
    };
    serde_json::to_writer_pretty(&mut output, value).map_err(|error| {
        if error.io_error_kind() == Some(std::io::ErrorKind::OutOfMemory) {
            SessionError::Capacity
        } else {
            encoding(error)
        }
    })?;
    if !json_format {
        output.fence()?;
    }
    String::from_utf8(output.bytes).map_err(encoding)
}

fn render_value(value: &Value, json_format: bool) -> Result<String> {
    if json_format {
        serde_json::to_string_pretty(value).map_err(encoding)
    } else {
        render_json(value, false, None)
    }
}

fn invalid(message: &str) -> SessionError {
    SessionError::Invalid(message.into())
}
fn encoding(error: impl std::fmt::Display) -> SessionError {
    SessionError::Backend(error.to_string())
}
fn store_error(error: StoreError) -> SessionError {
    match error {
        StoreError::NotFound(_) => SessionError::NotFound("export source".into()),
        error => encoding(error),
    }
}
