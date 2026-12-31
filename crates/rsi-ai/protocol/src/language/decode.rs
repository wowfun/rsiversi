//! Decode into the final payload type without buffering an untyped copy of
//! every event. Members may precede the discriminator on persisted input.

use super::{
    AiError, ContentDelta, ContentStart, FinishReason, LanguageEvent, ProviderExtension, Source,
    TokenUsage, Warning,
};
use serde::{
    Deserialize, Deserializer,
    de::{Error, MapAccess, Visitor},
};
use std::borrow::Cow;

impl<'de> Deserialize<'de> for LanguageEvent {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(EventVisitor)
    }
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum Field {
    Type,
    Index,
    Replay,
    Content,
    Delta,
    Source,
    Warning,
    Usage,
    Reason,
    Error,
}

#[derive(Deserialize)]
struct Tag<'a>(#[serde(borrow)] Cow<'a, str>);

enum Payload {
    Content(ContentStart),
    Delta(ContentDelta),
    Source(Source),
    Warning(Warning),
    Usage(TokenUsage),
    Reason(FinishReason),
    Error(AiError),
}

struct EventVisitor;

impl<'de> Visitor<'de> for EventVisitor {
    type Value = LanguageEvent;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a language event")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<LanguageEvent, M::Error> {
        let mut tag = None;
        let mut index = None;
        let mut payload = None;
        // Only terminal events accept this field, including an explicit null.
        let mut replay: Option<Option<ProviderExtension>> = None;
        while let Some(field) = map.next_key()? {
            match field {
                Field::Type if tag.is_none() => tag = Some(map.next_value::<Tag<'_>>()?.0),
                Field::Index if index.is_none() => index = Some(map.next_value()?),
                Field::Replay if replay.is_none() => replay = Some(map.next_value()?),
                Field::Type | Field::Index | Field::Replay => {
                    return Err(M::Error::custom("duplicate language event field"));
                }
                _ if payload.is_some() => {
                    return Err(M::Error::custom("multiple language event payloads"));
                }
                Field::Content => payload = Some(Payload::Content(map.next_value()?)),
                Field::Delta => payload = Some(Payload::Delta(map.next_value()?)),
                Field::Source => payload = Some(Payload::Source(map.next_value()?)),
                Field::Warning => payload = Some(Payload::Warning(map.next_value()?)),
                Field::Usage => payload = Some(Payload::Usage(map.next_value()?)),
                Field::Reason => payload = Some(Payload::Reason(string_enum(&mut map)?)),
                Field::Error => payload = Some(Payload::Error(map.next_value()?)),
            }
        }
        let tag = tag.ok_or_else(|| M::Error::missing_field("type"))?;
        Ok(match (tag.as_ref(), index, payload, replay) {
            ("content_started", Some(index), Some(Payload::Content(content)), None) => {
                LanguageEvent::ContentStarted { index, content }
            }
            ("content_delta", Some(index), Some(Payload::Delta(delta)), None) => {
                LanguageEvent::ContentDelta { index, delta }
            }
            ("content_finished", Some(index), None, None) => {
                LanguageEvent::ContentFinished { index }
            }
            ("source", None, Some(Payload::Source(source)), None) => {
                LanguageEvent::Source { source }
            }
            ("warning", None, Some(Payload::Warning(warning)), None) => {
                LanguageEvent::Warning { warning }
            }
            ("usage", None, Some(Payload::Usage(usage)), None) => LanguageEvent::Usage { usage },
            ("finished", None, Some(Payload::Reason(reason)), replay) => LanguageEvent::Finished {
                reason,
                replay: replay.flatten(),
            },
            ("failed", None, Some(Payload::Error(error)), replay) => LanguageEvent::Failed {
                error,
                replay: replay.flatten(),
            },
            _ => return Err(M::Error::custom("invalid language event fields")),
        })
    }
}

// A unit enum variant would discard extra members after the tag.
impl<'de> Deserialize<'de> for ContentStart {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(StartVisitor)
    }
}

struct StartVisitor;

impl<'de> Visitor<'de> for StartVisitor {
    type Value = ContentStart;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a language content start")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<ContentStart, M::Error> {
        #[derive(Deserialize)]
        #[serde(field_identifier, rename_all = "lowercase")]
        enum Key {
            Type,
            Id,
            Name,
            Kind,
        }

        let (mut tag, mut id, mut name, mut kind) = (None, None, None, None);
        while let Some(field) = map.next_key()? {
            match field {
                Key::Type if tag.is_none() => tag = Some(map.next_value::<Tag<'_>>()?.0),
                Key::Id if id.is_none() => id = Some(map.next_value()?),
                Key::Name if name.is_none() => name = Some(map.next_value()?),
                Key::Kind if kind.is_none() => kind = Some(string_enum(&mut map)?),
                _ => return Err(M::Error::custom("duplicate content start field")),
            }
        }
        match (tag.as_deref(), id, name, kind) {
            (Some("text"), None, None, None) => Ok(ContentStart::Text),
            (Some("reasoning"), None, None, None) => Ok(ContentStart::Reasoning),
            (Some("tool_call"), Some(id), Some(name), Some(kind)) => {
                Ok(ContentStart::ToolCall { id, name, kind })
            }
            _ => Err(M::Error::custom("invalid content start fields")),
        }
    }
}

// The wire uses string names, never externally tagged objects.
fn string_enum<'de, T: serde::de::DeserializeOwned, M: MapAccess<'de>>(
    map: &mut M,
) -> Result<T, M::Error> {
    let Tag(tag) = map.next_value()?;
    T::deserialize(serde::de::value::StrDeserializer::new(&tag))
}
