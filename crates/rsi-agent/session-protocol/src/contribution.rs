//! Durable provenance for pre-start business decisions.

use super::{
    ContributionId, MAXIMUM_AGENT_DIAGNOSTIC_BYTES, Result, SessionError, validate_safe_text,
};
use rsi_approval_protocol::{ApprovalDecision, ApprovalOutcome};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// Maximum combined UTF-8 bytes of a Step's current system instructions.
pub const MAXIMUM_STEP_INSTRUCTION_BYTES: usize = 64 * 1024;
/// Maximum UTF-8 bytes in any single assembled system prompt section.
pub const MAXIMUM_ASSEMBLED_PROMPT_SECTION_BYTES: usize = 256 * 1024;
/// Maximum combined UTF-8 bytes across all assembled system prompt sections.
pub const MAXIMUM_ASSEMBLED_PROMPT_BYTES: usize = 1024 * 1024;

/// One producer's current Step guidance, separate from historical input messages.
#[derive(schemars::JsonSchema, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepInstruction {
    /// Framework-assigned registered producer identity.
    pub producer: ContributionId,
    /// Nonempty bounded current system guidance.
    pub text: String,
}

/// Resolved system prompt with explicit ownership of immutable Header defaults.
#[derive(schemars::JsonSchema, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum StepPrompt {
    /// Complete prompt, including any defaults chosen by the assembler.
    Assembled {
        /// Ordered resolved sections; empty clears the system prompt.
        sections: Vec<StepInstruction>,
        /// SHA-256 digests of attributed prompt contributions (at most 64 entries).
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        attributed_digests: std::collections::BTreeMap<ContributionId, String>,
    },
    /// Guidance appended to the immutable Header and delegation persona.
    AppendToHeader {
        /// Ordered guidance; empty retains only Header defaults.
        sections: Vec<StepInstruction>,
    },
}

impl Default for StepPrompt {
    fn default() -> Self {
        Self::AppendToHeader {
            sections: Vec::new(),
        }
    }
}

impl StepPrompt {
    /// Constructs an assembled prompt with empty attribution map.
    #[must_use]
    pub fn assembled(sections: Vec<StepInstruction>) -> Self {
        Self::Assembled {
            sections,
            attributed_digests: std::collections::BTreeMap::new(),
        }
    }

    /// Constructs an assembled prompt with explicit per-contributor SHA-256 digests.
    #[must_use]
    pub fn assembled_with_digests(
        sections: Vec<StepInstruction>,
        attributed_digests: std::collections::BTreeMap<ContributionId, String>,
    ) -> Self {
        Self::Assembled {
            sections,
            attributed_digests,
        }
    }

    /// Constructs an assembled prompt and computes SHA-256 attribution digests per contributor.
    #[must_use]
    #[allow(clippy::missing_panics_doc)]
    pub fn assembled_attributed(
        sections: Vec<StepInstruction>,
        external_producers: &[(String, ContributionId)],
    ) -> Self {
        use sha2::{Digest as _, Sha256};
        let mut hashers: std::collections::BTreeMap<ContributionId, Sha256> =
            std::collections::BTreeMap::new();
        let default_owner =
            ContributionId::new("rsi.prompt-assembly").expect("static contribution id");
        for section in &sections {
            let owner = external_producers
                .iter()
                .find_map(|(name, producer)| {
                    (name == section.producer.as_str()).then(|| producer.clone())
                })
                .unwrap_or_else(|| {
                    if matches!(section.producer.as_str(), "rsi.header" | "rsi.delegation") {
                        default_owner.clone()
                    } else {
                        section.producer.clone()
                    }
                });
            let hasher = hashers.entry(owner).or_default();
            hasher.update((section.producer.as_str().len() as u64).to_le_bytes());
            hasher.update(section.producer.as_str().as_bytes());
            hasher.update((section.text.len() as u64).to_le_bytes());
            hasher.update(section.text.as_bytes());
        }
        let attributed_digests = hashers
            .into_iter()
            .map(|(owner, hasher)| (owner, format!("{:x}", hasher.finalize())))
            .collect();
        Self::Assembled {
            sections,
            attributed_digests,
        }
    }

    /// Borrows the resolved sections without discarding their ownership tag.
    pub fn sections(&self) -> &[StepInstruction] {
        match self {
            Self::Assembled { sections, .. } | Self::AppendToHeader { sections } => sections,
        }
    }

    /// Borrows attributed contribution SHA-256 digests when in [`Self::Assembled`] mode.
    pub const fn attributed_digests(
        &self,
    ) -> Option<&std::collections::BTreeMap<ContributionId, String>> {
        match self {
            Self::Assembled {
                attributed_digests, ..
            } => Some(attributed_digests),
            Self::AppendToHeader { .. } => None,
        }
    }

    /// Checks the durable representation at its owning boundary.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::AppendToHeader { sections } => validate_step_instructions(sections),
            Self::Assembled {
                sections,
                attributed_digests,
            } => {
                if attributed_digests.len() > 64 {
                    return Err(SessionError::Invalid(
                        "too many attributed prompt digests".into(),
                    ));
                }
                for digest in attributed_digests.values() {
                    super::validate_sha256("attributed prompt digest", digest)?;
                }
                validate_sections(
                    sections,
                    66,
                    MAXIMUM_ASSEMBLED_PROMPT_SECTION_BYTES,
                    MAXIMUM_ASSEMBLED_PROMPT_BYTES,
                    false,
                    "System prompt",
                )
            }
        }
    }
}

/// Validates a complete ordered Step instruction assembly.
///
/// # Errors
/// Rejects duplicate producers, empty sections or the aggregate byte bound.
pub fn validate_step_instructions(sections: &[StepInstruction]) -> Result<()> {
    validate_sections(
        sections,
        64,
        MAXIMUM_STEP_INSTRUCTION_BYTES,
        MAXIMUM_STEP_INSTRUCTION_BYTES,
        true,
        "Step instructions",
    )
}

fn validate_sections(
    sections: &[StepInstruction],
    maximum_sections: usize,
    maximum_section_bytes: usize,
    maximum_bytes: usize,
    reject_blank: bool,
    label: &str,
) -> Result<()> {
    let mut producers = std::collections::BTreeSet::new();
    let mut bytes = 0_usize;
    if sections.len() > maximum_sections {
        return Err(SessionError::Invalid(format!("too many {label} sections")));
    }
    for section in sections {
        validate_safe_text(label, &section.text, maximum_section_bytes, false)?;
        if (reject_blank && section.text.trim().is_empty()) || !producers.insert(&section.producer)
        {
            return Err(SessionError::Invalid(format!(
                "empty or duplicate {label} section"
            )));
        }
        bytes = bytes
            .checked_add(section.text.len())
            .ok_or_else(|| SessionError::Invalid(format!("{label} size overflow")))?;
    }
    if bytes > maximum_bytes {
        return Err(SessionError::Invalid(format!("{label} budget exceeded")));
    }
    Ok(())
}

/// A Tool call was refused before any intent or external execution was admitted.
#[derive(schemars::JsonSchema, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolRejection {
    /// The exact live approval request was denied.
    ApprovalDenied {
        /// Bounded decision and answerer provenance; must contain Deny.
        outcome: ApprovalOutcome,
    },
    /// One pinned business policy denied this call.
    PolicyDenied {
        /// Stable identity of the deciding contribution.
        contribution_id: ContributionId,
        /// Bounded nonempty explanation preserved for model and human replay.
        reason: String,
    },
}

impl ToolRejection {
    /// Checks the denial and its durable diagnostic bounds.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::ApprovalDenied { outcome } => {
                outcome
                    .validate()
                    .map_err(|error| SessionError::Invalid(error.to_string()))?;
                if outcome.decision != ApprovalDecision::Deny {
                    return Err(SessionError::Invalid(
                        "Tool rejection requires denied approval".into(),
                    ));
                }
                Ok(())
            }
            Self::PolicyDenied { reason, .. } => validate_safe_text(
                "Tool policy rejection",
                reason,
                MAXIMUM_AGENT_DIAGNOSTIC_BYTES,
                false,
            ),
        }
    }

    /// Returns the durable explanation without consulting a live policy or approval service.
    pub fn message(&self) -> Cow<'_, str> {
        match self {
            Self::ApprovalDenied { outcome } => outcome.reason.as_ref().map_or(
                Cow::Borrowed("Live approval denied the Tool call; it was not executed."),
                |reason| Cow::Owned(format!("Live approval denied the Tool call: {reason}")),
            ),
            Self::PolicyDenied { reason, .. } => Cow::Borrowed(reason),
        }
    }
}
