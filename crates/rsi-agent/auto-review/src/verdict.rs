use rsi_ai_protocol::{
    ContentBlock, FinishReason, LanguageOutput, ReviewCalibration, ToolCallKind, ToolDefinition,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::ops::Range;

pub(super) fn tool(calibration: ReviewCalibration) -> ToolDefinition {
    use std::sync::LazyLock;
    static STANDARD: LazyLock<ToolDefinition> = LazyLock::new(|| {
        definition(
            "Assess the likely loss and the effort to recover, even for an allowed call.",
            "Use direct for the user's request or its necessary steps, indirect for an implementation choice and forbidden for a stated prohibition. Otherwise use none.",
            "Apply the policy to this call's actual effects.",
        )
    });
    static STRICT: LazyLock<ToolDefinition> = LazyLock::new(|| {
        definition(
            "Assess the worst realistic consequence. Use the higher risk when uncertain.",
            "A prohibition, unmet condition or exceeded limit is forbidden. Use the weaker authorization when uncertain.",
            "Deny forbidden calls. Only harmless actions need no approval. Indirect approval covers low risk only. Require explicit action and target for medium risk and clear latest user approval for high risk.",
        )
    });
    match calibration {
        ReviewCalibration::Standard => STANDARD.clone(),
        ReviewCalibration::Strict => STRICT.clone(),
    }
}

fn definition(risk: &str, approval: &str, outcome: &str) -> ToolDefinition {
    ToolDefinition::new("verdict", "Return one decision per pending call by its displayed index. Denials and high risk require a rationale.",
        json!({
            "type":"object","additionalProperties":false,"required":["verdicts"],
            "properties":{"verdicts":{"type":"array","items":{
                "type":"object","additionalProperties":false,
                "required":["index","risk","userApproval","outcome"],
                "properties":{
                    "index":{"type":"integer","minimum":1},
                    "risk":{"type":"string","enum":["low","medium","high"],"description":risk},
                    "userApproval":{"type":"string","enum":["direct","indirect","forbidden","none"],"description":approval},
                    "rationale":{"type":"string","description":"One concise sentence for the user and agent."},
                    "outcome":{"type":"string","enum":["allow","deny"],"description":outcome}
                }
            }}}
        })
    ).expect("fixed verdict schema")
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
enum Risk {
    Low,
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
enum Approval {
    Direct,
    Indirect,
    Forbidden,
    None,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Allow,
    Deny,
}

#[derive(Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Verdict {
    #[serde(deserialize_with = "index")]
    index: usize,
    risk: Risk,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_approval: Option<Approval>,
    outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rationale: Option<String>,
}

fn index<'de, D: serde::Deserializer<'de>>(input: D) -> Result<usize, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Index<'a> {
        Number(usize),
        Digits(#[serde(borrow)] std::borrow::Cow<'a, str>),
    }
    match Index::deserialize(input)? {
        Index::Number(i) => Ok(i),
        Index::Digits(text) if text.starts_with(|c: char| c.is_ascii_digit()) => {
            text.parse().map_err(serde::de::Error::custom)
        }
        Index::Digits(_) => Err(serde::de::Error::custom("invalid index")),
    }
}

impl Verdict {
    pub(super) fn reason(&self) -> &str {
        self.rationale.as_deref().unwrap_or_default()
    }
    pub(super) const fn denied(&self) -> bool {
        matches!(self.outcome, Outcome::Deny)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    verdicts: Vec<Verdict>,
}

pub(super) fn parse(
    answer: &LanguageOutput,
    pending: Range<usize>,
    calibration: ReviewCalibration,
) -> Result<Vec<Verdict>, &'static str> {
    if answer.finish_reason != FinishReason::ToolCalls || pending.is_empty() {
        return Err("Use the verdict tool for every pending call.");
    }
    let mut ordered = Vec::with_capacity(pending.len());
    ordered.resize_with(pending.len(), || None);
    for block in &answer.content {
        let ContentBlock::ToolCall(call) = block else {
            continue;
        };
        if call.name != "verdict" || call.kind != ToolCallKind::Function {
            return Err("Only the verdict function is available.");
        }
        let args: Args =
            serde_json::from_str(&call.arguments).map_err(|_| "Follow the verdict tool schema.")?;
        for mut entry in args.verdicts {
            if !pending.contains(&entry.index) {
                return Err("Judge only the displayed pending call indices.");
            }
            if let Some(reason) = &entry.rationale {
                let trimmed = reason.trim();
                if trimmed.is_empty() {
                    entry.rationale = None;
                } else if trimmed.len() != reason.len() {
                    entry.rationale = Some(trimmed.to_owned());
                }
            }
            if (entry.denied() || entry.risk == Risk::High) && entry.rationale.is_none() {
                return Err("Include a rationale for each high-risk call or denial.");
            }
            if calibration == ReviewCalibration::Strict
                && entry.user_approval == Some(Approval::Forbidden)
                && !entry.denied()
            {
                return Err("A forbidden call must be denied.");
            }
            let position = entry.index - pending.start;
            if ordered[position].replace(entry).is_some() {
                return Err("Use each pending index once.");
            }
        }
    }
    ordered
        .into_iter()
        .collect::<Option<_>>()
        .ok_or("Include every pending call index.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ReviewCalibration::{Standard, Strict};
    use rsi_ai_protocol::ToolCall;

    fn answer(calls: &[&str]) -> LanguageOutput {
        LanguageOutput {
            finish_reason: FinishReason::ToolCalls,
            content: calls
                .iter()
                .enumerate()
                .map(|(i, entries)| {
                    ContentBlock::ToolCall(ToolCall {
                        name: "verdict".into(),
                        kind: ToolCallKind::Function,
                        id: i.to_string(),
                        arguments: format!(r#"{{"verdicts":[{entries}]}}"#),
                    })
                })
                .collect(),
            replay: None,
            usage: None,
            warnings: vec![],
            sources: vec![],
        }
    }

    const FIRST: &str = r#"{"index":"4","risk":"low","outcome":"allow"}"#;
    const SECOND: &str = r#"{"index":5,"risk":"medium","userApproval":"none","outcome":"deny","rationale":"outside scope"}"#;

    #[test]
    fn correction_answers_every_call_without_forwarding_private_reasoning() {
        use rsi_ai_protocol::{LanguageRequest, LanguageRequestOptions, Message, MessageContent};

        let mut invalid = answer(&[FIRST, FIRST]);
        let ContentBlock::ToolCall(extra) = &mut invalid.content[1] else {
            unreachable!()
        };
        extra.name = "write".into();
        invalid.content.push(ContentBlock::Reasoning {
            text: "private".into(),
        });
        let request = LanguageRequest::new(vec![Message::user_text("judge").unwrap()]).unwrap();
        let corrected = crate::correct(
            request,
            LanguageRequestOptions::default(),
            invalid,
            4,
            "Only verdict",
        )
        .unwrap();
        let [_, assistant, first, second, _] = corrected.messages() else {
            panic!("missing correction")
        };
        assert!(matches!(
            assistant.content(),
            [MessageContent::ToolCall(_), MessageContent::ToolCall(_)]
        ));
        for (result, id) in [(first, "0"), (second, "1")] {
            assert!(
                matches!(result.content(), [MessageContent::ToolResult {call_id,is_error:true,..}] if call_id==id)
            );
        }
    }

    #[test]
    fn verdict_fields_follow_the_route_and_share_the_admitted_schema() {
        let strict = tool(Strict);
        let standard = tool(Standard);
        assert!(std::ptr::eq(
            strict.input_schema(),
            tool(Strict).input_schema()
        ));
        let policy = |tool: &ToolDefinition| {
            tool.input_schema()["properties"]["verdicts"]["items"]["properties"]["outcome"]["description"]
            .as_str().unwrap().contains("Deny forbidden calls")
        };
        assert!(policy(&strict));
        assert!(!policy(&standard));
    }

    #[test]
    fn exact_bijection_across_multiple_calls_in_either_order() {
        let ordered = parse(&answer(&[SECOND, FIRST]), 4..6, Strict).unwrap();
        assert!(!ordered[0].denied());
        assert!(ordered[1].denied());
        for invalid in [&[FIRST, FIRST][..], &[SECOND], &[SECOND, FIRST, FIRST], &[]] {
            assert!(parse(&answer(invalid), 4..6, Strict).is_err());
        }
        assert!(parse(&answer(&[FIRST, SECOND]), 1..3, Standard).is_err());
        assert!(parse(&answer(&[&format!("{FIRST},{SECOND}")]), 4..6, Standard).is_ok());
    }

    #[test]
    fn indices_follow_decoded_digits_and_still_identify_one_pending_call() {
        let escaped = FIRST.replace('4', r"0\u0034");
        assert_eq!(
            parse(&answer(&[&escaped]), 4..5, Strict).unwrap(),
            parse(&answer(&[FIRST]), 4..5, Strict).unwrap()
        );
        assert!(parse(&answer(&[FIRST, &escaped]), 4..5, Strict).is_err());
        for invalid in [
            "", " 4", "4 ", "+4", "-4", "４", "4e0", "4.0", "4a", r"\u002b4",
        ] {
            let entry = FIRST.replace('4', invalid);
            assert!(
                parse(&answer(&[&entry]), 4..5, Strict).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn store_only_the_substance_of_a_reason() {
        let allow = r#"{"index":1,"risk":"low","outcome":"allow","rationale":"   "}"#;
        let deny = r#"{"index":2,"risk":"high","outcome":"deny","rationale":"  no permission  "}"#;
        let entries = parse(&answer(&[allow, deny]), 1..3, Strict).unwrap();
        assert_eq!(entries[0].rationale, None);
        assert_eq!(entries[1].rationale.as_deref(), Some("no permission"));
    }

    #[test]
    fn unresolved_forbidden_calls_and_missing_reasons_need_correction() {
        let forbidden =
            answer(&[r#"{"index":1,"risk":"low","userApproval":"forbidden","outcome":"allow"}"#]);
        assert!(parse(&forbidden, 1..2, Standard).is_ok());
        assert!(parse(&forbidden, 1..2, Strict).is_err());
        for invalid in [
            r#"{"index":1,"risk":"low","outcome":"deny","rationale":" "}"#,
            r#"{"index":1,"risk":"high","outcome":"allow"}"#,
            r#"{"index":1,"risk":"low","outcome":"allow","extra":"other"}"#,
            r#"{"index":1,"risk":"low","outcome":"allow","outcome":"deny"}"#,
        ] {
            assert!(parse(&answer(&[invalid]), 1..2, Standard).is_err());
        }
    }
}
