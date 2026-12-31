#![allow(clippy::result_large_err)] // Uses the Driver's existing owned failure taxonomy.
use super::*;
use rsi_agent_session_protocol::{
    EvidenceContentCount, EvidenceContentKind, EvidencePart, EvidenceSection, EvidenceUnavailable,
    RequestEvidence,
};
use rsi_ai_protocol::{LanguageRequest, MessageContent, MessageRole};
use std::collections::VecDeque;

// A message has <=256 direct items, or one ToolResult with <=256 leaf items.
// Capture sees only validated LanguageRequest values; growth of that contract must
// revisit the durable manifest limit before compilation can succeed.
const _: () = assert!(
    rsi_ai_protocol::MAX_MESSAGES * (rsi_ai_protocol::MAX_BLOCKS_PER_MESSAGE + 1)
        <= rsi_agent_session_protocol::MAXIMUM_EVIDENCE_CONTENT_COUNT
);

/// Capture uses the same immutable request that Prepare accepted.
pub(super) struct Capture {
    configuration: String,
    system: String,
    tools: String,
    manifest: Vec<EvidenceContentCount>,
}
impl Capture {
    pub(super) fn new(
        request: &LanguageRequest,
        profile: &rsi_ai_protocol::LanguageProfile,
        snapshot: &PreparedCallSnapshot,
    ) -> std::result::Result<Self, DriveFailure> {
        #[derive(serde::Serialize)]
        struct Prepared<'a> {
            deployment: &'a str,
            model: &'a str,
            endpoint_fingerprint: &'a str,
            provider_family: &'a str,
            protocol: &'a str,
            transport: &'a str,
            config_generation: u64,
            language_settings: Option<&'a rsi_ai_protocol::PreparedLanguageSettings>,
        }
        #[derive(serde::Serialize)]
        struct Configuration<'a> {
            settings: &'a rsi_ai_protocol::LanguageSettings,
            response_format: &'a rsi_ai_protocol::ResponseFormat,
            extensions: &'a [rsi_ai_protocol::ProviderExtension],
            language_profile: &'a rsi_ai_protocol::LanguageProfile,
            prepared: Prepared<'a>,
        }
        #[derive(serde::Serialize)]
        struct Catalog<'a> {
            definitions: &'a [rsi_ai_protocol::ToolDefinition],
            hosted: &'a [rsi_ai_protocol::HostedTool],
            choice: &'a rsi_ai_protocol::ToolChoice,
        }
        let configuration = Configuration {
            settings: request.settings(),
            response_format: request.response_format(),
            extensions: request.extensions(),
            language_profile: profile,
            prepared: Prepared {
                deployment: &snapshot.deployment_id,
                model: &snapshot.model,
                endpoint_fingerprint: &snapshot.endpoint_fingerprint,
                provider_family: &snapshot.provider_family,
                protocol: &snapshot.protocol,
                transport: &snapshot.transport,
                config_generation: snapshot.config_generation,
                language_settings: snapshot.language_settings.as_ref(),
            },
        };
        let tools = Catalog {
            definitions: request.tools(),
            hosted: request.hosted_tools(),
            choice: request.tool_choice(),
        };
        let mut system = Vec::new();
        let mut counts = BTreeMap::<EvidenceContentKind, (u32, u64)>::new();
        rsi_counters::observe!(Counting);
        for message in request.messages() {
            if matches!(message.role(), MessageRole::System | MessageRole::Developer) {
                system.push(message);
                continue;
            }
            for content in message.content() {
                count(content, &mut counts);
            }
        }
        Ok(Self {
            configuration: rsi_counters::observe!(
                Serialization,
                serde_json::to_string(&configuration)
            )
            .map_err(fatal)?,
            system: rsi_counters::observe!(Serialization, serde_json::to_string(&system))
                .map_err(fatal)?,
            tools: rsi_counters::observe!(Serialization, serde_json::to_string(&tools))
                .map_err(fatal)?,
            manifest: counts
                .into_iter()
                .map(|(kind, (count, bytes))| EvidenceContentCount { kind, count, bytes })
                .collect(),
        })
    }
    pub(super) fn finish(
        self,
        cache: Option<(&SessionId, &Mutex<EvidenceCache>)>,
    ) -> std::result::Result<RequestEvidence, DriveFailure> {
        rsi_counters::observe!(Budgets);
        if self.configuration.len() + self.system.len() + self.tools.len()
            > rsi_agent_session_protocol::MAXIMUM_REQUEST_EVIDENCE_BYTES
        {
            return Ok(RequestEvidence::Unavailable {
                reason: EvidenceUnavailable::Budget,
            });
        }
        let [configuration, system, tools] =
            [self.configuration, self.system, self.tools].map(Candidate::new);
        let mut cache = cache
            .map(|(session, cache)| cache.lock().map(|guard| (session, guard)))
            .transpose()
            .map_err(|_| fatal("evidence cache lock poisoned"))?;
        let mut resolve = |section, candidate| match cache.as_mut() {
            Some((session, cache)) => cache.resolve(session, section, candidate),
            None => candidate.inline(),
        };
        Ok(RequestEvidence::Available {
            configuration: resolve(EvidenceSection::Configuration, configuration),
            system: resolve(EvidenceSection::System, system),
            tools: resolve(EvidenceSection::Tools, tools),
            manifest: self.manifest,
        })
    }
}

fn count(content: &MessageContent, counts: &mut BTreeMap<EvidenceContentKind, (u32, u64)>) {
    let (kind, bytes) = match content {
        MessageContent::Text { text } => (EvidenceContentKind::Text, text.len() as u64),
        MessageContent::Reasoning { text, .. } => {
            (EvidenceContentKind::Reasoning, text.len() as u64)
        }
        MessageContent::ToolCall(call) => {
            (EvidenceContentKind::ToolCall, call.arguments.len() as u64)
        }
        MessageContent::Image(media) => (EvidenceContentKind::Image, media.byte_len()),
        MessageContent::Audio(media) => (EvidenceContentKind::Audio, media.byte_len()),
        MessageContent::File { .. } => (EvidenceContentKind::File, 0),
        MessageContent::ToolResult { content, .. } => {
            for item in content {
                count(item, counts);
            }
            (EvidenceContentKind::ToolResult, 0)
        }
    };
    // LanguageRequest admission already bounds content count, text and declared media bytes.
    let entry = counts.entry(kind).or_default();
    entry.0 += 1;
    entry.1 += bytes;
}

const MAXIMUM_CACHED_SECTION_TEXT_BYTES: usize = 64 * 1024;

enum Candidate {
    Small(String),
    Hashed(EvidencePart),
}

impl Candidate {
    fn new(text: String) -> Self {
        if rsi_counters::observe!(Budgets, text.len() <= MAXIMUM_CACHED_SECTION_TEXT_BYTES) {
            Self::Small(text)
        } else {
            Self::Hashed(EvidencePart::inline(text))
        }
    }

    fn inline(self) -> EvidencePart {
        match self {
            Self::Small(text) => EvidencePart::inline(text),
            Self::Hashed(part) => part,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct EvidenceCache(VecDeque<Metadata>);
#[derive(Debug)]
struct Metadata {
    session: SessionId,
    section: EvidenceSection,
    seq: u64,
    digest: String,
    bytes: u32,
    text: Option<Box<str>>,
}
impl EvidenceCache {
    fn resolve(
        &mut self,
        session: &SessionId,
        section: EvidenceSection,
        candidate: Candidate,
    ) -> EvidencePart {
        if let Candidate::Small(text) = &candidate
            && let Some(index) = self.0.iter().position(|entry| {
                &entry.session == session
                    && entry.section == section
                    && entry.bytes as usize == text.len()
                    && entry.text.as_deref() == Some(text.as_str())
            })
        {
            return self.reference(index);
        }
        let part = candidate.inline();
        if let Some(index) = self.0.iter().position(|entry| {
            &entry.session == session
                && entry.section == section
                && entry.digest == part.sha256()
                && entry.bytes as usize == part.bytes()
        }) {
            let entry = &mut self.0[index];
            if entry.text.is_none()
                && part.bytes() <= MAXIMUM_CACHED_SECTION_TEXT_BYTES
                && let EvidencePart::Inline(inline) = part
            {
                entry.text = Some(inline.into_parts().0.into_boxed_str());
            }
            return self.reference(index);
        }
        part
    }

    fn reference(&mut self, index: usize) -> EvidencePart {
        let entry = self.0.remove(index).expect("matched metadata");
        let reference = EvidencePart::Reference {
            seq: entry.seq,
            section: entry.section,
            sha256: entry.digest.clone(),
            bytes: entry.bytes,
        };
        self.0.push_back(entry);
        reference
    }

    pub(super) fn observe(&mut self, session: &SessionId, fact: &SessionFact) {
        let SessionFactBody::ModelIntent { evidence, .. } = fact.body() else {
            return;
        };
        for (section, part) in evidence.parts() {
            let seq = match part {
                EvidencePart::Inline(_) => fact.seq(),
                EvidencePart::Reference { seq, .. } => *seq,
            };
            let prior = self.0.iter().position(|entry| {
                &entry.session == session
                    && entry.section == section
                    && entry.digest == part.sha256()
            });
            let mut entry = if let Some(index) = prior {
                let mut entry = self.0.remove(index).expect("matched evidence");
                entry.seq = seq;
                entry
            } else {
                rsi_counters::observe!(Budgets);
                if self.0.len() == 64 {
                    self.0.pop_front();
                }
                Metadata {
                    session: session.clone(),
                    section,
                    seq,
                    digest: part.sha256().into(),
                    bytes: u32::try_from(part.bytes()).expect("validated evidence fits 16 MiB"),
                    text: None,
                }
            };
            if entry.text.is_none()
                && let EvidencePart::Inline(inline) = part
            {
                rsi_counters::observe!(Budgets);
                if inline.text().len() <= MAXIMUM_CACHED_SECTION_TEXT_BYTES {
                    entry.text = Some(inline.text().into());
                }
            }
            self.0.push_back(entry);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence_intent(
        seq: u64,
        snapshot: &PreparedCallSnapshot,
        evidence: RequestEvidence,
    ) -> SessionFact {
        SessionFact::new(
            seq,
            1,
            SessionFactBody::ModelIntent {
                turn_id: rsi_agent_session_protocol::TurnId::new("turn").unwrap(),
                effect_id: EffectId::new(format!("model-{seq}")).unwrap(),
                snapshot: snapshot.clone(),
                purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
                price_quote: None,
                evidence,
            },
        )
        .unwrap()
    }

    #[test]
    fn configuration_binds_the_exact_request_controls_and_prepared_metadata() {
        use rsi_ai_protocol::{
            LanguageSettings, PreparedLanguageSettings, ProviderExtension, ResponseFormat,
        };
        let profile = crate::tests::context_test_profile();
        let request = LanguageRequest::new(vec![
            rsi_ai_protocol::Message::user(vec![MessageContent::Text { text: "x".into() }])
                .unwrap(),
        ])
        .unwrap()
        .with_settings(
            LanguageSettings::default()
                .with_sampling(Some(0.1), Some(0.5))
                .unwrap()
                .with_seed(i64::MAX),
        )
        .unwrap()
        .with_response_format(ResponseFormat::JsonSchema {
            name: "summary".into(),
            description: None,
            schema: serde_json::json!({"type":"object","properties":{"title":{"type":"string"}}}),
            strict: true,
        })
        .unwrap()
        .with_extensions(vec![
            ProviderExtension::new("fixture", 1, serde_json::json!({"z":"δ","a":"line\nbreak"}))
                .unwrap(),
        ])
        .unwrap();
        let mut snapshot =
            rsi_ai_testkit::language_context("fixture", "fixture", "model", None, None)
                .snapshot()
                .clone();
        snapshot.language_settings = Some(PreparedLanguageSettings {
            requested_reasoning_effort: None,
            effective_reasoning_effort: None,
            profile: profile
                .clone()
                .with_default_output_tokens(Some(1_000))
                .unwrap(),
        });
        let expected = serde_json::json!({
            "settings": request.settings(),
            "response_format": request.response_format(),
            "extensions": request.extensions(),
            "language_profile": profile,
            "prepared": {
                "deployment": snapshot.deployment_id,
                "model": snapshot.model,
                "endpoint_fingerprint": snapshot.endpoint_fingerprint,
                "provider_family": snapshot.provider_family,
                "protocol": snapshot.protocol,
                "transport": snapshot.transport,
                "config_generation": snapshot.config_generation,
                "language_settings": snapshot.language_settings,
            },
        });
        let evidence = Capture::new(&request, &profile, &snapshot)
            .unwrap()
            .finish(None)
            .unwrap();
        assert_eq!(
            evidence.part(EvidenceSection::Configuration),
            Some(&EvidencePart::inline(expected.to_string())),
        );
    }

    #[test]
    fn inter_session_eviction_keeps_missing_sections_inline_and_repopulates_them() {
        let context = rsi_ai_testkit::language_context("fixture", "fixture", "model", None, None);
        let tool = rsi_ai_protocol::ToolDefinition::new(
            "inspect",
            "Inspect input",
            serde_json::json!({"type":"object","properties":{"subject":{"type":"string"}}}),
        )
        .unwrap();
        let request = LanguageRequest::new(vec![
            rsi_ai_protocol::Message::system_text("large".repeat(20_000)).unwrap(),
            rsi_ai_protocol::Message::user_text("x").unwrap(),
        ])
        .unwrap()
        .with_tools(vec![tool], rsi_ai_protocol::ToolChoice::Auto)
        .unwrap();
        let profile = crate::tests::context_test_profile();
        let capture = || Capture::new(&request, &profile, context.snapshot()).unwrap();
        let original = capture();
        assert_eq!(
            original.tools,
            serde_json::json!({
                "definitions": request.tools(),
                "hosted": request.hosted_tools(),
                "choice": request.tool_choice(),
            })
            .to_string()
        );
        let evidence = original.finish(None).unwrap();
        let intent = |seq, evidence| evidence_intent(seq, context.snapshot(), evidence);
        let original = intent(1, evidence.clone());
        let session = SessionId::new("target").unwrap();
        let mut cache = EvidenceCache::default();
        cache.observe(&session, &original);
        for index in 0..21 {
            cache.observe(
                &SessionId::new(format!("other-{index}")).unwrap(),
                &original,
            );
        }
        assert_eq!(cache.0.len(), 64);
        assert!(cache.0.iter().any(|entry| entry.session == session));
        let cache = Mutex::new(cache);
        let recapture = |cache| capture().finish(Some((&session, cache))).unwrap();
        let partial = recapture(&cache);
        for (section, part) in partial.parts() {
            if section == EvidenceSection::Tools {
                assert!(matches!(part, EvidencePart::Reference { seq: 1, .. }));
            } else {
                assert!(matches!(part, EvidencePart::Inline(_)));
            }
            let source = evidence.part(section).unwrap();
            assert_eq!(
                (part.sha256(), part.bytes()),
                (source.sha256(), source.bytes())
            );
        }
        let tools_text = |cache: &EvidenceCache| {
            cache
                .0
                .iter()
                .find(|entry| entry.session == session && entry.section == EvidenceSection::Tools)
                .unwrap()
                .text
                .as_deref()
                .unwrap()
                .as_ptr()
        };
        let retained = tools_text(&cache.lock().unwrap());
        cache.lock().unwrap().observe(&session, &intent(2, partial));
        assert_eq!(tools_text(&cache.lock().unwrap()), retained);
        let next = recapture(&cache);
        for (section, part) in next.parts() {
            let original_seq = if section == EvidenceSection::Tools {
                1
            } else {
                2
            };
            assert!(matches!(part, EvidencePart::Reference { seq, .. } if *seq == original_seq));
        }
        assert_eq!(cache.lock().unwrap().0.len(), 64);

        // A checkpoint may leave only references in the replayed suffix.
        let replay = Mutex::new(EvidenceCache::default());
        replay
            .lock()
            .unwrap()
            .observe(&session, &intent(3, next.clone()));
        assert_eq!(recapture(&replay), next);
        for entry in &replay.lock().unwrap().0 {
            assert_eq!(
                entry.text.is_some(),
                entry.section != EvidenceSection::System
            );
        }
    }

    #[test]
    fn all_language_content_kinds_survive_capture_and_durable_replay() {
        use rsi_ai_protocol::{
            MediaDescriptor, MediaId, MediaKind, Message, ToolCall, ToolCallKind,
        };
        use rsi_media_protocol::FileRef;

        let file = FileRef::new(MediaId::from_sha256([0xaa; 32]), "notes.txt", 77).unwrap();
        let image = MediaDescriptor::new(
            MediaKind::Image,
            "image/png",
            32,
            MediaId::from_sha256([0xbb; 32]),
        )
        .unwrap();
        let audio = MediaDescriptor::new(
            MediaKind::Audio,
            "audio/wav",
            64,
            MediaId::from_sha256([0xcc; 32]),
        )
        .unwrap();
        let request = LanguageRequest::new(vec![
            Message::user(vec![
                MessageContent::File {
                    file,
                    local_execution: true,
                },
                MessageContent::Image(image),
                MessageContent::Audio(audio),
            ])
            .unwrap(),
            Message::assistant(vec![
                MessageContent::Reasoning {
                    text: "think".into(),
                    evidence: None,
                },
                MessageContent::ToolCall(ToolCall {
                    id: "call".into(),
                    name: "inspect".into(),
                    arguments: "{}".into(),
                    kind: ToolCallKind::Function,
                }),
            ])
            .unwrap(),
            Message::tool_result(
                "call",
                vec![MessageContent::Text { text: "ok".into() }],
                false,
            )
            .unwrap(),
        ])
        .unwrap();
        let context = rsi_ai_testkit::language_context("fixture", "fixture", "model", None, None);
        let capture = Capture::new(
            &request,
            &crate::tests::context_test_profile(),
            context.snapshot(),
        )
        .unwrap();
        assert_eq!(
            capture
                .manifest
                .iter()
                .map(|item| (item.kind, item.count, item.bytes))
                .collect::<Vec<_>>(),
            [
                (EvidenceContentKind::Text, 1, 2),
                (EvidenceContentKind::Reasoning, 1, 5),
                (EvidenceContentKind::ToolCall, 1, 2),
                (EvidenceContentKind::ToolResult, 1, 0),
                (EvidenceContentKind::Image, 1, 32),
                (EvidenceContentKind::Audio, 1, 64),
                (EvidenceContentKind::File, 1, 0),
            ]
        );
        let fact = evidence_intent(1, context.snapshot(), capture.finish(None).unwrap());
        let wire = serde_json::to_vec(&fact).unwrap();
        assert_eq!(serde_json::from_slice::<SessionFact>(&wire).unwrap(), fact);
    }

    #[test]
    fn oversized_optional_evidence_is_omitted_at_capture() {
        let capture = Capture {
            configuration: "{}".into(),
            system: "s".repeat(rsi_agent_session_protocol::MAXIMUM_REQUEST_EVIDENCE_BYTES),
            tools: "[]".into(),
            manifest: vec![],
        };
        assert_eq!(
            capture.finish(None).unwrap(),
            RequestEvidence::Unavailable {
                reason: EvidenceUnavailable::Budget
            }
        );
    }

    #[test]
    fn maximum_admitted_message_content_fits_the_evidence_manifest() {
        let message = rsi_ai_protocol::Message::user(vec![
            MessageContent::Text { text: "x".into() };
            rsi_ai_protocol::MAX_BLOCKS_PER_MESSAGE
        ])
        .unwrap();
        let per_message_bytes = serde_json::to_vec(&message).unwrap().len() + 1;
        let base_overhead = serde_json::to_vec(
            &LanguageRequest::new(vec![rsi_ai_protocol::Message::user_text("x").unwrap()]).unwrap(),
        )
        .unwrap()
        .len();
        let max_admitted_messages = ((rsi_ai_protocol::MAX_REQUEST_BYTES - base_overhead)
            / per_message_bytes)
            .min(rsi_ai_protocol::MAX_MESSAGES);
        assert!(LanguageRequest::new(vec![message.clone(); max_admitted_messages + 1]).is_err());
        let request = LanguageRequest::new(vec![message; max_admitted_messages]).unwrap();
        let context = rsi_ai_testkit::language_context("fixture", "fixture", "model", None, None);
        let capture = Capture::new(
            &request,
            &crate::tests::context_test_profile(),
            context.snapshot(),
        )
        .unwrap();
        assert_eq!(capture.manifest.len(), 1);
        assert_eq!(
            capture.manifest[0].count as usize,
            max_admitted_messages * rsi_ai_protocol::MAX_BLOCKS_PER_MESSAGE
        );
        assert!(
            capture.manifest[0].count as usize
                <= rsi_agent_session_protocol::MAXIMUM_EVIDENCE_CONTENT_COUNT
        );
    }
}
