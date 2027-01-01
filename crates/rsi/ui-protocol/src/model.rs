use crate::{
    MAXIMUM_MODEL_REFERENCES, MAXIMUM_VIEW_BYTES, ProtocolError, Result, UiElement, UiReference,
    UiView, bounded, name_valid,
};
use rsi_api_protocol::{ByteReservation, RetainedBytes};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// A schema address understood by the selected renderer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSchema {
    /// Stable nominal schema name.
    pub name: String,
    /// Explicit positive version, independently of the renderer ABI.
    pub version: u16,
}
/// An action explicitly exposed by the current model.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelAction {
    /// Bundle-local operation name.
    pub name: String,
    /// Plain accessible label.
    pub title: String,
}
/// A source address interpreted only by the exact model owner.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSource {
    /// Model-local source identity; never a filesystem path or executable address.
    pub name: String,
    /// Plain accessible label.
    pub title: String,
    /// Declared content type for bounded byte reads.
    pub media_type: String,
}
/// Renderer-neutral snapshot payload produced by a contribution.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiModel {
    /// Stable renderer identity, resolved through the owner's admitted manifest.
    pub renderer: String,
    /// Nominal model schema.
    pub schema: ModelSchema,
    /// Bounded domain data; never executed by the host.
    pub data: Value,
    /// Explicit displayed action membership.
    pub actions: Vec<ModelAction>,
    /// Explicit source-read membership.
    pub sources: Vec<ModelSource>,
    /// Optional standard declarative presentation.
    pub standard_view: Option<UiView>,
}
impl UiModel {
    /// Assembles a candidate for validation at the owning publication boundary.
    pub fn standard(view: UiView) -> Self {
        let mut actions = BTreeMap::new();
        for element in &view.elements {
            if let UiElement::Button { action, label, .. } = element {
                actions.entry(action).or_insert(label);
            }
        }
        Self {
            renderer: "rsi.standard".into(),
            schema: ModelSchema {
                name: "rsi.standard.view".into(),
                version: 1,
            },
            data: Value::Null,
            actions: actions
                .into_iter()
                .map(|(name, title)| ModelAction {
                    name: name.clone(),
                    title: title.clone(),
                })
                .collect(),
            sources: Vec::new(),
            standard_view: Some(view),
        }
    }
    /// Validates complete model data before publication.
    pub fn validate(&self) -> Result<()> {
        self.validate_semantics()?;
        bounded(self, MAXIMUM_VIEW_BYTES)
    }
    fn validate_semantics(&self) -> Result<()> {
        let invalid = || ProtocolError("invalid model identity or references".into());
        if !name_valid(&self.renderer)
            || !name_valid(&self.schema.name)
            || self.schema.version == 0
            || self.actions.len() > MAXIMUM_MODEL_REFERENCES
            || self.sources.len() > MAXIMUM_MODEL_REFERENCES
        {
            return Err(invalid());
        }
        let mut names = BTreeSet::new();
        for action in &self.actions {
            if !name_valid(&action.name) || action.title.len() > 256 || !names.insert(&action.name)
            {
                return Err(invalid());
            }
        }
        if let Some(view) = &self.standard_view {
            view.validate_semantics()?;
            for element in &view.elements {
                if let UiElement::Button { action, .. } = element
                    && !names.contains(action)
                {
                    return Err(ProtocolError(
                        "standard view action is absent from model".into(),
                    ));
                }
            }
        }
        names.clear();
        for source in &self.sources {
            if !name_valid(&source.name)
                || source.title.len() > 256
                || source.media_type.is_empty()
                || source.media_type.len() > 128
                || !source.media_type.bytes().all(|b| b.is_ascii_graphic())
                || !names.insert(&source.name)
            {
                return Err(invalid());
            }
        }
        Ok(())
    }
}
/// An exact live presentation, independently of contribution and target lifetimes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresentationIdentity {
    /// Exact registry, target and contribution generation that produced the model.
    pub reference: UiReference,
    /// Fresh presentation epoch assigned by the owner.
    pub epoch: String,
}
/// One immutable model revision; old readers retain their snapshot's admission.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSnapshot {
    /// Exact live presentation identity.
    pub presentation: PresentationIdentity,
    /// Presentation-local monotonic counter, unrelated to Facts and Profile revisions.
    pub revision: u64,
    /// Complete bounded model.
    pub model: UiModel,
}
impl ModelSnapshot {
    /// Validates the full wire envelope, not merely its inner model.
    pub fn validate(&self) -> Result<()> {
        self.validate_semantics()?;
        bounded(self, MAXIMUM_VIEW_BYTES)
    }
    /// Validates the snapshot and encodes it within both the reservation and the view limit.
    pub fn encode(&self, mut storage: ByteReservation) -> Result<RetainedBytes> {
        self.validate_semantics()?;
        storage
            .shrink(storage.bytes().min(MAXIMUM_VIEW_BYTES))
            .and_then(|()| storage.encode(self))
            .map_err(|error| ProtocolError(format!("could not encode UI snapshot: {error}")))
    }
    fn validate_semantics(&self) -> Result<()> {
        let reference = &self.presentation.reference;
        if self.revision == 0
            || !name_valid(&self.presentation.epoch)
            || [
                &reference.application,
                &reference.target,
                &reference.contribution,
                &reference.name,
            ]
            .iter()
            .any(|name| !name_valid(name))
        {
            return Err(ProtocolError("invalid presentation identity".into()));
        }
        self.model.validate_semantics()
    }
}
/// Invocation address fenced by the displayed presentation and snapshot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresentationAction {
    /// Exact presentation epoch.
    pub presentation: PresentationIdentity,
    /// Exact displayed revision.
    pub revision: u64,
    /// Action explicitly exposed by that revision.
    pub action: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_api_protocol::ByteBudget;

    fn snapshot(view: UiView) -> ModelSnapshot {
        ModelSnapshot {
            presentation: PresentationIdentity {
                reference: UiReference {
                    application: "app".into(),
                    target: "target".into(),
                    contribution: "bundle".into(),
                    name: "panel".into(),
                },
                epoch: "epoch".into(),
            },
            revision: 1,
            model: UiModel::standard(view),
        }
    }
    #[test]
    fn standard_candidates_keep_the_first_label_in_action_name_order() {
        let snapshot = snapshot(UiView {
            title: "Choices".into(),
            elements: [("read", "First"), ("back", "Previous"), ("read", "Second")]
                .into_iter()
                .map(|(name, label)| UiElement::Button {
                    action: name.into(),
                    label: label.into(),
                    value: Value::Null,
                })
                .collect(),
        });
        snapshot.validate().unwrap();
        let names: Vec<_> = snapshot
            .model
            .actions
            .iter()
            .map(|a| (a.name.as_str(), a.title.as_str()))
            .collect();
        assert_eq!(names, [("back", "Previous"), ("read", "First")]);
    }
    #[test]
    fn defaults_and_each_button_match_the_complete_escaped_action_envelope() {
        use crate::{ActionInput, MAXIMUM_INPUT_BYTES};
        for value in [
            Value::Null,
            Value::from(1),
            Value::from(""),
            serde_json::json!({"q":"\"\u{1}雪"}),
        ] {
            let mut action = ActionInput {
                value: value.clone(),
                fields: BTreeMap::from([("field".into(), "雪\n\u{2}".into())]),
            };
            let size = serde_json::to_vec(&action).unwrap().len();
            let mut defaults = action.clone();
            defaults.value = Value::Null;
            let padding =
                MAXIMUM_INPUT_BYTES - size.max(serde_json::to_vec(&defaults).unwrap().len());
            for extra in [0, 1] {
                let text = format!("雪\n\u{2}{}", "a".repeat(padding + extra));
                defaults.fields.insert("field".into(), text.clone());
                action.fields.clone_from(&defaults.fields);
                let fits = defaults.validate().is_ok() && action.validate().is_ok();
                assert_eq!(fits, extra == 0);
                let candidate = snapshot(UiView {
                    title: "Form".into(),
                    elements: vec![
                        UiElement::Button {
                            action: "send".into(),
                            label: "Empty".into(),
                            value: Value::Null,
                        },
                        UiElement::Button {
                            action: "send".into(),
                            label: "Send".into(),
                            value: value.clone(),
                        },
                        UiElement::Input {
                            name: "field".into(),
                            label: "Text".into(),
                            value: text,
                            multiline: true,
                        },
                    ],
                });
                assert_eq!(
                    candidate
                        .model
                        .standard_view
                        .as_ref()
                        .unwrap()
                        .validate()
                        .is_ok(),
                    fits
                );
                assert_eq!(candidate.model.validate().is_ok(), fits);
                assert_eq!(candidate.validate().is_ok(), fits);
                let pool = ByteBudget::default();
                let output = candidate.encode(pool.reserve(MAXIMUM_VIEW_BYTES).unwrap());
                assert_eq!(output.is_ok(), fits);
                if fits {
                    assert_eq!(&*output.unwrap(), serde_json::to_vec(&candidate).unwrap());
                }
                assert_eq!(pool.used(), 0);
            }
        }
    }
    #[test]
    fn snapshot_encoding_bounds_escaped_bytes_and_releases_unused_capacity() {
        let mut snapshot = snapshot(UiView::default());
        let pool = ByteBudget::default();
        let encode =
            |candidate: &ModelSnapshot, limit| candidate.encode(pool.reserve(limit).unwrap());
        let expected = serde_json::to_vec(&snapshot).unwrap();
        assert!(encode(&snapshot, expected.len() - 1).is_err());
        for limit in [expected.len(), MAXIMUM_VIEW_BYTES] {
            let bytes = encode(&snapshot, limit).unwrap();
            assert_eq!(&*bytes, expected);
            assert_eq!(pool.used(), expected.len());
        }
        snapshot.model.data = Value::String(String::new());
        let available = MAXIMUM_VIEW_BYTES - serde_json::to_vec(&snapshot).unwrap().len();
        for extra in [0, 1] {
            snapshot.model.data =
                Value::String("\u{1}".repeat(available / 6) + &"x".repeat(available % 6 + extra));
            assert_eq!(snapshot.validate().is_ok(), extra == 0);
            let result = encode(&snapshot, MAXIMUM_VIEW_BYTES + 1);
            assert_eq!(result.is_ok(), extra == 0);
            if let Ok(bytes) = result {
                assert_eq!(bytes.len(), MAXIMUM_VIEW_BYTES);
                assert_eq!(pool.used(), MAXIMUM_VIEW_BYTES);
            }
        }
        snapshot.model.data = Value::Null;
        snapshot.revision = 0;
        assert!(encode(&snapshot, MAXIMUM_VIEW_BYTES).is_err());
        assert_eq!(pool.used(), 0);
    }
    #[test]
    fn model_membership_and_full_escaped_envelope_are_bounded() {
        let view = UiView {
            title: "Actions".into(),
            elements: vec![UiElement::Button {
                action: "save".into(),
                label: "Save".into(),
                value: Value::Null,
            }],
        };
        let mut model = UiModel::standard(view);
        model.actions.clear();
        assert!(model.validate().is_err());
        model.standard_view = None;
        model.data = Value::String("\u{0001}".repeat(MAXIMUM_VIEW_BYTES / 6));
        assert!(model.validate().is_err());
        model.data = Value::Null;
        model.actions = vec![
            ModelAction {
                name: "save".into(),
                title: "Save".into()
            };
            2
        ];
        assert!(model.validate().is_err());
    }
}
