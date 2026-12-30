use rsi_agent_session_protocol::{MAXIMUM_AGENT_TREE_DEPTH, MAXIMUM_DURABLE_AGENT_TREE_NODES};
use rsi_ai_protocol::ModelRef;
use serde::Deserialize;

/// One live subagent Settings snapshot. The owner validates it at registration and mutation.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubagentModelPolicy {
    /// Maximum depth of a new child.
    pub max_depth: usize,
    /// Maximum concurrent descendants across the tree.
    pub max_live: usize,
    #[serde(default)]
    enabled: bool,
    #[serde(default, deserialize_with = "present")]
    allow_parent_model: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    /// Child default when neither caller nor role names a model.
    pub default_model: Option<ModelRef>,
    #[serde(default)]
    allowed_models: Vec<ModelRef>,
}

fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
}

impl SubagentModelPolicy {
    /// Embeddings without live Settings inherit the protocol limits and parent route.
    pub const DEFAULT: Self = Self {
        max_depth: MAXIMUM_AGENT_TREE_DEPTH,
        max_live: MAXIMUM_DURABLE_AGENT_TREE_NODES - 1,
        enabled: false,
        allow_parent_model: None,
        default_model: None,
        allowed_models: Vec::new(),
    };

    /// Check one externally supplied settings document at the owning boundary.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.max_depth > MAXIMUM_AGENT_TREE_DEPTH {
            return Err("max_depth exceeds the tree depth limit");
        }
        if !(1..MAXIMUM_DURABLE_AGENT_TREE_NODES).contains(&self.max_live) {
            return Err("max_live is outside the tree size limit");
        }
        if self.enabled && self.allow_parent_model.is_none() && self.allowed_models.is_empty() {
            return Err("Choose a child model or set allow_parent_model");
        }
        if self.allowed_models.len() > 64 {
            return Err("allowed_models accepts at most 64 entries");
        }
        let mut seen = std::collections::BTreeSet::new();
        if self.allowed_models.iter().any(|model| !seen.insert(model)) {
            return Err("allowed_models entries must be unique");
        }
        Ok(())
    }

    /// Explicit routes admitted by this snapshot. Automatic and manual grants may overlap.
    pub fn routes<'a>(
        &'a self,
        parent: &'a ModelRef,
        protected: Option<&'a str>,
    ) -> impl Iterator<Item = &'a ModelRef> {
        let fixed = self.allow_parent_model.and(self.default_model.as_ref());
        let include_parent = self
            .allow_parent_model
            .is_some_and(|allow| allow || fixed.is_none());
        self.allowed_models
            .iter()
            .chain(fixed)
            .chain(include_parent.then_some(parent))
            .filter(move |model| {
                self.enabled && protected.is_none_or(|deployment| model.deployment() == deployment)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn explicit_routes_obey_all_seven_rows_and_overlap() {
        let parent = ModelRef::new("p", "parent").unwrap();
        let manual = ModelRef::new("p", "manual").unwrap();
        let fixed = ModelRef::new("q", "fixed").unwrap();
        for (enabled, allow, default, protected, expected) in [
            (false, Some(true), Some(&fixed), None, vec![]),
            (true, None, Some(&fixed), None, vec![&manual]),
            (true, Some(false), None, None, vec![&manual, &parent]),
            (true, Some(true), None, None, vec![&manual, &parent]),
            (true, Some(false), Some(&fixed), None, vec![&manual, &fixed]),
            (
                true,
                Some(true),
                Some(&fixed),
                None,
                vec![&manual, &fixed, &parent],
            ),
            (
                true,
                Some(true),
                Some(&fixed),
                Some("p"),
                vec![&manual, &parent],
            ),
        ] {
            let policy = SubagentModelPolicy {
                enabled,
                allow_parent_model: allow,
                default_model: default.cloned(),
                allowed_models: vec![manual.clone()],
                ..SubagentModelPolicy::DEFAULT
            };
            policy.validate().unwrap();
            assert_eq!(
                policy.routes(&parent, protected).collect::<Vec<_>>(),
                expected
            );
        }
        let mut policy: SubagentModelPolicy =
            serde_json::from_value(json!({"max_depth":1,"max_live":1,"enabled":true})).unwrap();
        assert!(policy.validate().is_err());
        policy.allow_parent_model = Some(false);
        policy.validate().unwrap();
        assert_eq!(policy.routes(&parent, None).collect::<Vec<_>>(), [&parent]);
        policy.allowed_models = vec![parent.clone()];
        assert!(policy.routes(&parent, None).all(|r| r == &parent));
        policy.allowed_models.push(parent);
        assert!(policy.validate().is_err());
    }
}
