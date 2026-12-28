//! Per-operation model choices. The task graph has one optional shared route.
use rsi_agent_session_protocol::ModelSelection;
use rsi_ai_protocol::{ModelRef, ReasoningEffortId, ReasoningEffortProfile};
use rsi_settings_protocol::{
    SettingsApply, SettingsError, SettingsMetadata, SettingsSpec, ValidateWith,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// Operations which can select an auxiliary model.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Task {
    /// Short title for the first human input.
    SessionTitle,
    /// Permission decision for a prepared Tool.
    AutoReview,
    /// On-demand report of visible activity.
    TimelineReport,
    /// Translation of explicitly selected text.
    Translation,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Primary,
    Auxiliary,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Target {
    Source(Source),
    Fixed(ModelRef),
}

fn explicit<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    decoder: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(decoder).map(Some)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Choice {
    #[serde(deserialize_with = "explicit")]
    model: Option<Target>,
    #[serde(deserialize_with = "explicit")]
    reasoning_effort: Option<ReasoningEffortId>,
}

/// A single snapshot of the registered settings, never a mutable Session preference.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preferences {
    #[serde(default, deserialize_with = "explicit")]
    model: Option<ModelRef>,
    #[serde(default, deserialize_with = "explicit")]
    reasoning_effort: Option<ReasoningEffortId>,
    pub(super) generate_titles: bool,
    #[serde(default)]
    session_title: Choice,
    #[serde(default)]
    auto_review: Choice,
    #[serde(default)]
    timeline_report: Choice,
    #[serde(default)]
    translation: Choice,
}

impl Preferences {
    pub(super) fn reviews_with_primary(&self) -> bool {
        matches!(
            self.auto_review.model,
            None | Some(Target::Source(Source::Primary))
        ) && self.auto_review.reasoning_effort.is_none()
    }

    /// Chooses an exact deployment before inspecting any model capabilities.
    /// A protected Session cannot send its data to another deployment.
    #[must_use]
    pub fn route<'a>(
        &'a self,
        task: Task,
        primary: &'a ModelRef,
        protected: bool,
    ) -> Option<Route<'a>> {
        let choice = match task {
            Task::SessionTitle => &self.session_title,
            Task::AutoReview => &self.auto_review,
            Task::TimelineReport => &self.timeline_report,
            Task::Translation => &self.translation,
        };
        let (model, inherited) = match choice.model.as_ref() {
            Some(Target::Fixed(model)) => (model, None),
            Some(Target::Source(Source::Primary)) => (primary, None),
            None if task == Task::AutoReview => (primary, None),
            Some(Target::Source(Source::Auxiliary)) | None => (
                self.model.as_ref().unwrap_or(primary),
                self.reasoning_effort.as_ref(),
            ),
        };
        if protected && model.deployment() != primary.deployment() {
            return None;
        }
        Some(Route {
            task,
            model,
            explicit: choice.reasoning_effort.as_ref(),
            inherited,
        })
    }
}

/// Resolution against the selected deployment's capabilities.
#[derive(Debug)]
pub struct Route<'a> {
    task: Task,
    /// No provider fallback is permitted once a target has been selected.
    pub model: &'a ModelRef,
    explicit: Option<&'a ReasoningEffortId>,
    inherited: Option<&'a ReasoningEffortId>,
}
impl Route<'_> {
    /// Resolves an explicit level strictly. Unsupported inherited levels use the route default.
    #[must_use]
    pub fn select(&self, efforts: &ReasoningEffortProfile) -> Option<ModelSelection> {
        let reasoning_effort = if let Some(level) = self.explicit {
            efforts.resolve(Some(level)).ok()?
        } else if matches!(self.task, Task::SessionTitle | Task::Translation) {
            efforts.supported().first().cloned()
        } else {
            self.inherited
                .filter(|level| efforts.supported().contains(level))
                .cloned()
        };
        Some(ModelSelection {
            model: self.model.clone(),
            reasoning_effort,
        })
    }
}

pub(super) fn settings() -> SettingsSpec {
    let model = json!({"type":"object","additionalProperties":false,"required":["deployment","model"],
        "properties":{"deployment":{"type":"string"},"model":{"type":"string"}}});
    let effort = json!({"type":"string","minLength":1,"maxLength":32,"pattern":"^[A-Za-z0-9_-]+$"});
    let task = json!({"type":"object","additionalProperties":false,"properties":{
        "model":{"oneOf":[{"enum":["primary","auxiliary"]},model]},"reasoning_effort":effort
    }});
    SettingsSpec {
        namespace: "rsi.auxiliary-models".into(),
        defaults: json!({"generate_titles":true}),
        base: json!({}),
        metadata: SettingsMetadata {
            applies: SettingsApply::Live,
            description: concat!(
                "Choose models for session titles and tool review. Timeline reports and ",
                "translations use these preferences when a caller requests them. Protected ",
                "sessions stay on their primary deployment. Requests can incur charges and ",
                "send content to the selected provider."
            )
            .into(),
            sensitive_fields: vec![],
            schema: json!({"type":"object","additionalProperties":false,"properties":{
                "generate_titles":{"type":"boolean","default":true},
                "model":model, "reasoning_effort":effort,
                "session_title":task, "auto_review":task, "timeline_report":task, "translation":task
            }}),
        },
        validator: Arc::new(ValidateWith(|value: &Value| {
            Preferences::deserialize(value)
                .map(|_| ())
                .map_err(|error| SettingsError::InvalidInput(error.to_string()))
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels() -> ReasoningEffortProfile {
        ReasoningEffortProfile::new(
            ["low", "medium"]
                .map(|name| ReasoningEffortId::new(name).unwrap())
                .to_vec(),
            None,
        )
        .unwrap()
    }

    #[test]
    fn task_defaults_and_protection_follow_the_live_primary() {
        let prefs = Preferences::deserialize(&json!({
            "generate_titles":true, "model":{"deployment":"second","model":"fast"},
            "reasoning_effort":"medium"
        }))
        .unwrap();
        let primary = ModelRef::new("first", "main").unwrap();
        assert!(prefs.reviews_with_primary());
        for task in [
            Task::SessionTitle,
            Task::Translation,
            Task::TimelineReport,
            Task::AutoReview,
        ] {
            let route = prefs
                .route(task, &primary, false)
                .unwrap()
                .select(&levels())
                .unwrap();
            let (deployment, effort) = match task {
                Task::AutoReview => ("first", None),
                Task::TimelineReport => ("second", Some("medium")),
                Task::SessionTitle | Task::Translation => ("second", Some("low")),
            };
            assert_eq!(route.model.deployment(), deployment);
            assert_eq!(
                route
                    .reasoning_effort
                    .as_ref()
                    .map(ReasoningEffortId::as_str),
                effort
            );
            assert_eq!(
                prefs.route(task, &primary, true).is_some(),
                task == Task::AutoReview
            );
        }
    }

    #[test]
    fn explicit_task_overrides_are_strict_and_shared_effort_is_advisory() {
        let prefs = Preferences::deserialize(&json!({
            "generate_titles":false, "reasoning_effort":"unsupported",
            "auto_review":{"model":"auxiliary"},
            "session_title":{"model":"primary","reasoning_effort":"unsupported"},
            "translation":{"model":{"deployment":"first","model":"fast"},"reasoning_effort":"medium"}
        })).unwrap();
        let primary = ModelRef::new("first", "main").unwrap();
        assert!(!prefs.reviews_with_primary());
        let pick = |task| prefs.route(task, &primary, true).unwrap().select(&levels());
        assert!(pick(Task::SessionTitle).is_none());
        assert!(pick(Task::AutoReview).unwrap().reasoning_effort.is_none());
        assert_eq!(pick(Task::Translation).unwrap().model.model(), "fast");
        assert!(
            Preferences::deserialize(
                &json!({"generate_titles":true,"auto_review":{"model":"session_title"}})
            )
            .is_err()
        );
    }

    #[test]
    fn each_task_honors_the_primary_boundary_even_for_a_fixed_override() {
        let primary = ModelRef::new("first", "main").unwrap();
        for (key, task) in [
            ("session_title", Task::SessionTitle),
            ("translation", Task::Translation),
            ("timeline_report", Task::TimelineReport),
            ("auto_review", Task::AutoReview),
        ] {
            let preferences = |model: Value| {
                Preferences::deserialize(&json!({
                    "generate_titles":true,
                    (key): {"model":model,"reasoning_effort":"medium"}
                }))
                .unwrap()
            };
            for model in [json!("auxiliary"), json!("primary")] {
                let selected = preferences(model)
                    .route(task, &primary, true)
                    .unwrap()
                    .select(&levels())
                    .unwrap();
                assert_eq!(selected.model, primary);
                assert_eq!(selected.reasoning_effort.unwrap().as_str(), "medium");
            }
            let local = preferences(json!({"deployment":"first","model":"fast"}));
            let selected = local
                .route(task, &primary, true)
                .unwrap()
                .select(&levels())
                .unwrap();
            assert_eq!(selected.model, ModelRef::new("first", "fast").unwrap());
            assert_eq!(selected.reasoning_effort.unwrap().as_str(), "medium");
            let remote = preferences(json!({"deployment":"second","model":"fast"}));
            assert!(remote.route(task, &primary, true).is_none());
            assert_eq!(
                remote
                    .route(task, &primary, false)
                    .unwrap()
                    .model
                    .deployment(),
                "second"
            );
        }
    }

    #[test]
    fn only_absent_choices_can_inherit_the_default_route_or_effort() {
        for invalid in [
            json!({"generate_titles":true, "model":null}),
            json!({"generate_titles":true, "reasoning_effort":null}),
            json!({"generate_titles":true, "session_title":{"model":null}}),
            json!({"generate_titles":true, "auto_review":{"reasoning_effort":null}}),
        ] {
            assert!(Preferences::deserialize(&invalid).is_err());
        }
    }
}
