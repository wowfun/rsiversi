//! Frozen monotone child Tool restrictions; never permission grants.
use crate::{Result, SessionError, validate_identifier};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// Maximum persona bytes in a configured role and frozen child policy.
pub const MAXIMUM_DELEGATION_PERSONA_BYTES: usize = 32 * 1024;
/// Maximum exact Tool names in a role or frozen policy.
pub const MAXIMUM_DELEGATION_TOOLS: usize = 1_024;

/// Trusted configuration selected by a model-facing role name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DelegationRole {
    /// Stable configured role identity.
    pub name: String,
    /// Additional frozen instructions, without permission authority.
    pub persona: Option<String>,
    /// None keeps all current names; an empty set keeps no ordinary Tool.
    pub allow: Option<BTreeSet<String>>,
    /// Exact names removed after allow selection.
    #[serde(default)]
    pub deny: BTreeSet<String>,
}
impl DelegationRole {
    /// Validates bounded role configuration before spawn work.
    pub fn validate(&self) -> Result<()> {
        validate_identifier("delegation role", &self.name)?;
        if self.name.len() > 64 {
            return Err(invalid("role name exceeds 64 bytes"));
        }
        validate_persona(self.persona.as_deref())?;
        if let Some(allow) = &self.allow {
            validate_names(allow)?;
        }
        validate_names(&self.deny)
    }

    /// Digest of this normalized inline definition, independent of inherited restrictions.
    pub fn sha256(&self) -> String {
        role_digest(Some(self))
    }
}

/// Durable effective restriction, independent of future configuration changes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DelegationPolicy {
    role: Option<String>,
    persona: Option<String>,
    role_sha256: String,
    tools: BTreeSet<String>,
}
impl<'de> Deserialize<'de> for DelegationPolicy {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            role: Option<String>,
            persona: Option<String>,
            role_sha256: String,
            tools: BTreeSet<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        let value = Self {
            role: wire.role,
            persona: wire.persona,
            role_sha256: wire.role_sha256,
            tools: wire.tools,
        };
        value.validate().map_err(serde::de::Error::custom)?;
        Ok(value)
    }
}
impl DelegationPolicy {
    /// Narrows an inherited policy to a started Tool's actual request without changing its role.
    pub(crate) fn restrict_to(&mut self, offered: &[super::StepToolName]) {
        self.tools
            .retain(|name| offered.iter().any(|item| item.as_str() == name));
    }
    /// Freezes current names after configured and ancestor restrictions.
    /// Unknown configured names are rejected before any child admission.
    pub fn freeze(
        role: Option<&DelegationRole>,
        mut current: BTreeSet<String>,
        parent: Option<&Self>,
    ) -> Result<Self> {
        validate_names(&current)?;
        if let Some(role) = role {
            role.validate()?;
            if role
                .allow
                .iter()
                .flatten()
                .chain(&role.deny)
                .any(|name| !current.contains(name))
            {
                return Err(invalid(
                    "configured delegation Tool is absent from the current catalog",
                ));
            }
        }
        current.remove("ask_user");
        if parent.is_some() || role.is_some() {
            current.retain(|name| {
                parent.is_none_or(|policy| policy.tools.contains(name))
                    && role.is_none_or(|role| {
                        role.allow.as_ref().is_none_or(|allow| allow.contains(name))
                            && !role.deny.contains(name)
                    })
            });
        }
        Ok(Self {
            role: role.map(|role| role.name.clone()),
            persona: role.and_then(|role| role.persona.clone()),
            role_sha256: role_digest(role),
            tools: current,
        })
    }
    /// Checks durable shape and aggregate limits.
    pub fn validate(&self) -> Result<()> {
        if let Some(role) = &self.role {
            validate_identifier("delegation role", role)?;
            if role.len() > 64 {
                return Err(invalid("role name exceeds 64 bytes"));
            }
        }
        validate_persona(self.persona.as_deref())?;
        crate::validate_sha256("delegation role digest", &self.role_sha256)?;
        if self.role.is_none() && self.persona.is_some() {
            return Err(invalid("persona requires a selected role"));
        }
        if self.tools.contains("ask_user") {
            return Err(invalid("only a root Agent may ask the user"));
        }
        validate_names(&self.tools)
    }
    /// Checks a validated request against the frozen role without consulting a changed catalog.
    pub fn matches_role(&self, role: Option<&DelegationRole>) -> bool {
        self.role_sha256 == role_digest(role)
    }
    /// Returns the selected role name.
    pub fn role(&self) -> Option<&str> {
        self.role.as_deref()
    }
    /// Returns frozen instruction text.
    pub fn persona(&self) -> Option<&str> {
        self.persona.as_deref()
    }
    /// Returns the maximum names this child may ever expose.
    pub const fn tools(&self) -> &BTreeSet<String> {
        &self.tools
    }
    /// Returns the normalized requested role digest.
    pub fn role_sha256(&self) -> &str {
        &self.role_sha256
    }
}
fn role_digest(role: Option<&DelegationRole>) -> String {
    rsi_counters::observe!(Fingerprinting);
    rsi_counters::observe!(Serialization);
    rsi_counters::observe!(Hashing);
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &role)
        .expect("role strings and sets serialize to an infallible SHA-256 writer");
    hex::encode(hash.finalize())
}
fn validate_persona(persona: Option<&str>) -> Result<()> {
    if persona
        .is_some_and(|text| text.len() > MAXIMUM_DELEGATION_PERSONA_BYTES || text.contains('\0'))
    {
        return Err(invalid("invalid delegation persona"));
    }
    Ok(())
}
fn validate_names(names: &BTreeSet<String>) -> Result<()> {
    if names.len() > MAXIMUM_DELEGATION_TOOLS
        || names
            .iter()
            .any(|name| rsi_tools_protocol::validate_model_tool_name(name).is_err())
    {
        return Err(invalid("invalid delegation Tool set"));
    }
    Ok(())
}
fn invalid(message: &str) -> SessionError {
    SessionError::Invalid(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn names(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|name| (*name).into()).collect()
    }
    #[test]
    fn role_identity_matches_compact_json_and_checks_real_tool_names() {
        let mut role = DelegationRole {
            name: "reviewer".into(),
            persona: Some("quote \"\n界".into()),
            allow: Some(names(&["a.b", "a-b", "a_b"])),
            deny: names(&["write"]),
        };
        for selected in [Some(&role), None] {
            let bytes = serde_json::to_vec(&selected).unwrap();
            assert_eq!(role_digest(selected), hex::encode(Sha256::digest(bytes)));
        }
        role.validate().unwrap();
        role.deny.insert("not:a-tool".into());
        assert!(role.validate().is_err());
        assert!(DelegationPolicy::freeze(None, role.deny, None).is_err());
    }

    #[test]
    fn root_questions_never_enter_a_child_catalog_or_reopen_through_a_role() {
        let tools = names(&["ask_user", "read"]);
        let role = DelegationRole {
            name: "inspector".into(),
            persona: None,
            allow: Some(tools.clone()),
            deny: BTreeSet::new(),
        };
        for selection in [None, Some(&role)] {
            let child = DelegationPolicy::freeze(selection, tools.clone(), None).unwrap();
            assert_eq!(child.tools(), &names(&["read"]));
            let mut stored = serde_json::to_value(child).unwrap();
            stored["tools"] = serde_json::json!(["ask_user", "read"]);
            assert!(serde_json::from_value::<DelegationPolicy>(stored).is_err());
        }
    }

    #[test]
    fn ancestor_intersection_and_exact_retry_preserve_frozen_meaning() {
        let role = DelegationRole {
            name: "reader".into(),
            persona: Some("Inspect evidence".into()),
            allow: Some(names(&["read", "subagent"])),
            deny: BTreeSet::new(),
        };
        let parent =
            DelegationPolicy::freeze(Some(&role), names(&["read", "write", "subagent"]), None)
                .unwrap();
        let child =
            DelegationPolicy::freeze(None, names(&["read", "write", "new_tool"]), Some(&parent))
                .unwrap();
        assert_eq!(child.tools(), &names(&["read"]));
        let mut inherited = parent.clone();
        inherited
            .restrict_to(&["read", "new_tool"].map(|name| crate::StepToolName::new(name).unwrap()));
        assert_eq!(inherited.tools(), &names(&["read"]));
        assert_eq!(inherited.persona(), parent.persona());
        assert!(inherited.matches_role(Some(&role)));
        assert!(parent.matches_role(Some(&role)));
        let changed = DelegationRole {
            persona: Some("changed".into()),
            ..role.clone()
        };
        assert!(!parent.matches_role(Some(&changed)));
        assert_eq!(
            serde_json::from_slice::<DelegationPolicy>(&serde_json::to_vec(&parent).unwrap())
                .unwrap(),
            parent
        );
        assert!(DelegationPolicy::freeze(Some(&role), names(&["read"]), None).is_err());
        let empty = DelegationRole {
            allow: Some(BTreeSet::new()),
            ..role
        };
        assert!(
            DelegationPolicy::freeze(Some(&empty), names(&["read"]), None)
                .unwrap()
                .tools()
                .is_empty()
        );
    }
}
