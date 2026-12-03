use rsi_ai_protocol::TokenUsage;
use rsi_ai_transport::ChatCompletionsUsage;
use serde::Deserialize;

/// Endpoint-declared input accounting; aliases never determine this policy.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageAccounting {
    /// Prompt tokens include the disjoint cache subsets.
    #[default]
    Inclusive,
    /// Prompt tokens exclude both required cache subsets.
    Exclusive,
}

pub(crate) fn normalize(
    wire: ChatCompletionsUsage,
    accounting: UsageAccounting,
) -> Result<TokenUsage, String> {
    let mut read = None;
    for value in [
        wire.prompt_cache_hit_tokens,
        wire.cache_read_input_tokens,
        wire.prompt_tokens_details.and_then(|v| v.cached_tokens),
    ]
    .into_iter()
    .flatten()
    {
        if read.is_some_and(|known| known != value) {
            return Err("provider cache-read aliases disagree".into());
        }
        read = Some(value);
    }
    let input = match accounting {
        UsageAccounting::Inclusive => wire.prompt_tokens,
        UsageAccounting::Exclusive => {
            let read = read.ok_or("exclusive usage requires a cache-read counter")?;
            let write = wire
                .cache_creation_input_tokens
                .ok_or("exclusive usage requires cache_creation_input_tokens")?;
            wire.prompt_tokens
                .checked_add(read)
                .and_then(|v| v.checked_add(write))
                .ok_or("exclusive input usage overflows")?
        }
    };
    TokenUsage::new(
        input,
        wire.completion_tokens,
        read,
        wire.cache_creation_input_tokens,
        wire.completion_tokens_details
            .and_then(|v| v.reasoning_tokens),
    )
    .map_err(|error| error.to_string())
}

pub(crate) fn merge_cumulative(
    previous: Option<TokenUsage>,
    next: TokenUsage,
) -> Result<TokenUsage, &'static str> {
    let Some(prev) = previous else {
        return Ok(next);
    };
    let merge_floor = |old: Option<u64>, cur: Option<u64>| -> Result<Option<u64>, &'static str> {
        match (old, cur) {
            (None, other) => Ok(other),
            // R37: Omitted optional subsets in a later cumulative SSE chunk retain their
            // previously observed floor rather than failing as a counter decrease.
            (Some(a), None) => Ok(Some(a)),
            (Some(a), Some(b)) if b >= a => Ok(Some(b)),
            (Some(_), Some(_)) => Err("provider cumulative usage counters decreased across chunks"),
        }
    };
    if next.input_tokens() < prev.input_tokens() || next.output_tokens() < prev.output_tokens() {
        return Err("provider cumulative usage counters decreased across chunks");
    }
    let cache_read = merge_floor(prev.cache_read_tokens(), next.cache_read_tokens())?;
    let cache_write = merge_floor(prev.cache_write_tokens(), next.cache_write_tokens())?;
    let reasoning = merge_floor(prev.reasoning_tokens(), next.reasoning_tokens())?;
    TokenUsage::new(
        next.input_tokens(),
        next.output_tokens(),
        cache_read,
        cache_write,
        reasoning,
    )
    .map_err(|_| "provider cumulative usage counters exceeded parent totals")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accounting_is_declared_and_aliases_must_agree() {
        let wire = json!({"prompt_tokens":10,"completion_tokens":4,"cache_read_input_tokens":3,"cache_creation_input_tokens":2});
        assert_eq!(
            normalize(
                serde_json::from_value(wire.clone()).unwrap(),
                UsageAccounting::Inclusive
            )
            .unwrap()
            .input_tokens(),
            10
        );
        assert_eq!(
            normalize(
                serde_json::from_value(wire.clone()).unwrap(),
                UsageAccounting::Exclusive
            )
            .unwrap()
            .input_tokens(),
            15
        );
        let mut conflict = wire;
        conflict["prompt_cache_hit_tokens"] = json!(4);
        assert!(
            normalize(
                serde_json::from_value(conflict).unwrap(),
                UsageAccounting::Inclusive
            )
            .is_err()
        );
        let absent = json!({"prompt_tokens":10,"completion_tokens":4});
        assert_eq!(
            normalize(
                serde_json::from_value(absent.clone()).unwrap(),
                UsageAccounting::Inclusive
            )
            .unwrap()
            .cache_read_tokens(),
            None
        );
        assert!(
            normalize(
                serde_json::from_value(absent).unwrap(),
                UsageAccounting::Exclusive
            )
            .is_err()
        );
    }

    #[test]
    fn exclusive_accounting_accepts_each_read_alias_and_requires_write_evidence() {
        for read in [
            json!({"prompt_cache_hit_tokens": 3}),
            json!({"cache_read_input_tokens": 3}),
            json!({"prompt_tokens_details": {"cached_tokens": 3}}),
        ] {
            let mut wire =
                json!({"prompt_tokens":10,"completion_tokens":4,"cache_creation_input_tokens":2});
            wire.as_object_mut()
                .unwrap()
                .extend(read.as_object().unwrap().clone());
            let usage = normalize(
                serde_json::from_value(wire.clone()).unwrap(),
                UsageAccounting::Exclusive,
            )
            .unwrap();
            assert_eq!(usage.input_tokens(), 15);
            assert_eq!(usage.cache_read_tokens(), Some(3));
            wire.as_object_mut()
                .unwrap()
                .remove("cache_creation_input_tokens");
            assert!(
                normalize(
                    serde_json::from_value(wire).unwrap(),
                    UsageAccounting::Exclusive
                )
                .is_err()
            );
        }
    }

    #[test]
    fn exclusive_zero_cache_activity_requires_explicit_zero_counters() {
        let wire = serde_json::json!({
            "prompt_tokens": 10, "completion_tokens": 4,
            "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0,
        });
        let usage = normalize(
            serde_json::from_value(wire.clone()).unwrap(),
            UsageAccounting::Exclusive,
        )
        .unwrap();
        assert_eq!(usage.input_tokens(), 10);
        assert_eq!(usage.cache_read_tokens(), Some(0));
        assert_eq!(usage.cache_write_tokens(), Some(0));
        for field in ["cache_read_input_tokens", "cache_creation_input_tokens"] {
            for absent in [true, false] {
                let mut unknown = wire.clone();
                if absent {
                    unknown.as_object_mut().unwrap().remove(field);
                } else {
                    unknown[field] = serde_json::Value::Null;
                }
                assert!(
                    normalize(
                        serde_json::from_value(unknown).unwrap(),
                        UsageAccounting::Exclusive,
                    )
                    .is_err()
                );
            }
        }
    }

    #[test]
    fn impossible_subsets_and_overflows_are_rejected() {
        for wire in [
            json!({"prompt_tokens":1,"completion_tokens":1,"cache_read_input_tokens":2}),
            json!({"prompt_tokens":1,"completion_tokens":1,"completion_tokens_details":{"reasoning_tokens":2}}),
            json!({"prompt_tokens":u64::MAX,"completion_tokens":1}),
        ] {
            assert!(
                normalize(
                    serde_json::from_value(wire).unwrap(),
                    UsageAccounting::Inclusive
                )
                .is_err()
            );
        }
    }

    #[test]
    fn cumulative_sse_preserves_floor_for_omitted_optional_subsets_and_rejects_decreases() {
        let chunk1 = TokenUsage::new(100, 9, Some(40), Some(10), Some(5)).unwrap();
        let chunk2_omitted = TokenUsage::new(100, 12, None, None, None).unwrap();
        let merged = merge_cumulative(Some(chunk1), chunk2_omitted).unwrap();
        assert_eq!(merged.input_tokens(), 100);
        assert_eq!(merged.output_tokens(), 12);
        assert_eq!(merged.cache_read_tokens(), Some(40));
        assert_eq!(merged.cache_write_tokens(), Some(10));
        assert_eq!(merged.reasoning_tokens(), Some(5));

        let chunk2_decreased = TokenUsage::new(100, 12, Some(39), Some(10), Some(5)).unwrap();
        assert!(merge_cumulative(Some(chunk1), chunk2_decreased).is_err());
    }
}
