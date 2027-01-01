use crate::{SpillPolicyConfig, preview_capacity, shorten, text_tokens};
#[cfg(test)]
use crate::{estimated_text_tokens, retrieval_notice};
use async_trait::async_trait;
use rsi_agent_composition_protocol::{
    ContributionKind, ContributionRegistrarContract, ContributionRegistration,
    ToolAroundContributor, ToolContinuation,
};
use rsi_agent_session_protocol::ContributionId;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_spill::{SpillRef, SpillScope, SpillStore, SpillStoreContract, retrieval_notice_len};
use rsi_tools_protocol::{ToolContent, ToolExecutionSession, ToolResult};
use std::{borrow::Cow, sync::Arc};

/// Optional ordinary Agent text retention contribution.
#[derive(Clone, Debug, Default)]
pub struct SpillPolicyFactory;
#[async_trait]
impl PluginFactory for SpillPolicyFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config: SpillPolicyConfig = if desired.is_null() {
            SpillPolicyConfig::default()
        } else {
            serde::Deserialize::deserialize(desired)
                .map_err(|e| MetaError::InvalidInput(e.to_string()))?
        };
        let prepared = PreparedActivation::unchanged_with_state(
            config,
            std::mem::size_of::<SpillPolicyConfig>(),
        );
        Ok(if config.max_inline_tokens.is_some() {
            prepared
                .requiring_local::<SpillStoreContract>()
                .requiring_local::<ContributionRegistrarContract>()
        } else {
            prepared
        })
    }
    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<SpillPolicyConfig>()?;
        let Some(maximum) = config.max_inline_tokens else {
            return Ok(());
        };
        let policy = Policy {
            store: plan.local::<SpillStoreContract>()?,
            maximum,
        };
        let lease = plan
            .local::<ContributionRegistrarContract>()?
            .register(
                &plan.context().registration_context()?,
                ContributionRegistration::new(
                    ContributionId::new("rsi.spill.policy").expect("static identity"),
                    0,
                    ContributionKind::ToolAround(Arc::new(policy)),
                ),
            )
            .map_err(|e| MetaError::Activation(e.to_string()))?;
        plan.defer(
            "withdraw text retention",
            Box::new(move || {
                Box::pin(async move {
                    drop(lease);
                    Ok(())
                })
            }),
        )
    }
}
#[derive(Debug)]
struct Policy {
    store: Arc<dyn SpillStore>,
    maximum: usize,
}
#[async_trait]
impl ToolAroundContributor for Policy {
    async fn execute(&self, next: ToolContinuation<'_>) -> rsi_tools_protocol::Result<ToolResult> {
        if next.name() == "output_read" {
            return next.run().await;
        }
        let session = next.execution().extension::<ToolExecutionSession>();
        let result = next.run().await?;
        self.retain(session.as_ref().map(|session| &session.scope), result)
            .await
    }
}

/// Returns the original byte count and preview allowance only when shortening.
fn retention_sizes(
    content: &[ToolContent],
    spills: &[SpillRef],
    maximum: usize,
) -> Option<(usize, usize)> {
    let mut bytes = 0;
    let mut upper = 0;
    for item in content {
        let ToolContent::Text { text } = item else {
            return None;
        };
        bytes += text.len();
        upper += text_tokens(text.len());
    }
    if upper <= maximum {
        return None;
    }
    // Partial stream references cannot replace the complete rendered text.
    let notices = retrieval_notice_len(bytes as u64)
        + spills
            .iter()
            .map(|reference| retrieval_notice_len(reference.bytes) + 2)
            .sum::<usize>();
    let available = preview_capacity(maximum, notices)?;
    if bytes <= available {
        return None;
    }

    // Each scalar occupies 1–4 bytes. Only ambiguous cases need exact counts.
    if bytes.div_ceil(16) <= maximum {
        let mut tokens = 0;
        let mut scalars = 0;
        for item in content {
            if let ToolContent::Text { text } = item {
                let count = text.chars().count();
                tokens += text_tokens(count);
                scalars += count;
            }
        }
        if tokens <= maximum || scalars <= available {
            return None;
        }
    }
    Some((bytes, available))
}

impl Policy {
    async fn retain(
        &self,
        scope: Option<&SpillScope>,
        mut result: ToolResult,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        if result.spills.len() >= rsi_tools_protocol::MAXIMUM_TOOL_CONTENT_ITEMS {
            return Ok(result);
        }
        let fallback;
        let content = if result.content.is_empty() {
            fallback = [ToolContent::Text {
                text: serde_json::to_string(&result.value).expect("validated JSON value"),
            }];
            fallback.as_slice()
        } else {
            result.content.as_slice()
        };
        let Some((bytes, available)) = retention_sizes(content, &result.spills, self.maximum)
        else {
            return Ok(result);
        };
        let text = if let [ToolContent::Text { text }] = content {
            Cow::Borrowed(text.as_str())
        } else {
            let mut joined = String::with_capacity(bytes);
            for item in content {
                if let ToolContent::Text { text } = item {
                    joined.push_str(text);
                }
            }
            Cow::Owned(joined)
        };
        let preview = shorten(&text, available);
        let scope = scope
            .cloned()
            .unwrap_or_else(|| self.store.generation_scope());
        let Ok(Ok(reference)) = tokio::time::timeout(
            rsi_spill::PUBLICATION_WAIT,
            self.store.save_text(scope, &text),
        )
        .await
        else {
            return Ok(result);
        };
        result.replace_content(vec![ToolContent::Text { text: preview }])?;
        result.push_spill(reference)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_spill::SpillReader as _;
    #[derive(Debug)]
    struct NoWrites;
    #[async_trait]
    impl rsi_spill::SpillReader for NoWrites {
        async fn read(
            &self,
            _: &rsi_spill::SpillLocator,
            _: u64,
            _: usize,
        ) -> rsi_spill::Result<rsi_spill::SpillPage> {
            panic!("retention must not read");
        }
    }
    #[async_trait]
    impl SpillStore for NoWrites {
        fn scope(&self, _: SpillScope) -> Arc<dyn rsi_spill::CaptureSink> {
            panic!("ineligible results must not create cache objects");
        }
        fn generation_scope(&self) -> SpillScope {
            panic!("ineligible results must not acquire storage")
        }
        fn fence(&self, _: &SpillScope) {
            panic!("unexpected fence");
        }
        async fn cleanup(&self, _: &SpillScope) -> rsi_spill::Result<()> {
            panic!("unexpected cleanup");
        }
        async fn is_clean(&self, _: &SpillScope) -> rsi_spill::Result<bool> {
            panic!("unexpected lookup");
        }
    }

    #[test]
    fn byte_shortcuts_match_per_block_pricing_and_joined_unicode_length() {
        for line in ["a", "é", "界", "🦀", "abc界🦀"] {
            for blocks in [1, 2, 128] {
                let text = line.repeat(1001);
                let bytes = blocks * text.len();
                let content = vec![ToolContent::Text { text: text.clone() }; blocks];
                let price = blocks * estimated_text_tokens(&text);
                let scalars = blocks * text.chars().count();
                let notice = retrieval_notice(&rsi_spill::SpillRef {
                    locator: rsi_spill::SpillLocator::new(
                        &SpillScope::new("session", "size"),
                        [0; 16],
                    ),
                    bytes: bytes as u64,
                });
                for budget in [0, 1, 52, 97, price - 1, price, price + 1, usize::MAX] {
                    let available = preview_capacity(budget, notice.chars().count());
                    let expected = available.filter(|&n| price > budget && scalars > n);
                    assert_eq!(
                        retention_sizes(&content, &[], budget),
                        expected.map(|n| (bytes, n))
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn exact_unicode_fit_and_a_full_reference_list_never_write() {
        let scope = SpillScope::new("session", "exact-fit");
        let mut result = ToolResult::new(
            serde_json::Value::Null,
            vec![
                ToolContent::Text {
                    text: "🦀".repeat(32001),
                },
                ToolContent::Text {
                    text: "中".repeat(31999),
                },
            ],
            false,
        )
        .unwrap();
        let mut policy = Policy {
            store: Arc::new(NoWrites),
            maximum: 4 + 8001 + 4 + 8000,
        };
        assert_eq!(
            policy.retain(Some(&scope), result.clone()).await.unwrap(),
            result
        );
        for _ in 0..rsi_tools_protocol::MAXIMUM_TOOL_CONTENT_ITEMS {
            result
                .push_spill(rsi_spill::SpillRef {
                    locator: rsi_spill::SpillLocator::new(&scope, [1; 16]),
                    bytes: 10,
                })
                .unwrap();
        }
        policy.maximum -= 1;
        assert_eq!(
            policy.retain(Some(&scope), result.clone()).await.unwrap(),
            result
        );
    }

    #[tokio::test]
    async fn per_block_framing_cannot_expand_a_maximum_legal_result() {
        let original = ToolResult::new(
            serde_json::json!({}),
            vec![
                ToolContent::Text {
                    text: "x".repeat(16384)
                };
                256
            ],
            false,
        )
        .unwrap();
        let policy = Policy {
            store: Arc::new(NoWrites),
            maximum: 1_049_000,
        };
        assert_eq!(
            policy.retain(None, original.clone()).await.unwrap(),
            original
        );
    }

    #[tokio::test]
    async fn partial_stream_references_do_not_authorize_losing_rendered_output() {
        let root = tempfile::tempdir().unwrap();
        let mut config = rsi_spill_local::SpillLocalConfig::new(root.path().join("spill"));
        config.minimum_free_bytes = 0;
        let store = rsi_spill_local::LocalSpillStore::open(config)
            .await
            .unwrap();
        let scope = SpillScope::new("session", "partial");
        let reference = store.save_text(scope.clone(), "stderr only").await.unwrap();
        let text = "stdout content".repeat(10_000);
        let mut original = ToolResult::new(
            serde_json::json!({}),
            vec![ToolContent::Text { text: text.clone() }],
            false,
        )
        .unwrap();
        original.push_spill(reference.clone()).unwrap();
        let policy = Policy {
            store: store.clone(),
            maximum: 12_500,
        };
        let retained = policy.retain(Some(&scope), original.clone()).await.unwrap();
        let rendered = retained
            .content
            .iter()
            .map(|item| match item {
                ToolContent::Text { text } => text.clone(),
                ToolContent::Image { .. } => unreachable!(),
            })
            .chain(retained.spills.iter().map(retrieval_notice))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        assert!(estimated_text_tokens(&rendered) <= policy.maximum);
        assert_eq!(retained.spills.len(), 2);
        assert_eq!(retained.spills[0], reference);
        let saved = &retained.spills[1];
        let mut bytes = Vec::new();
        while bytes.len() < text.len() {
            bytes.extend(
                store
                    .read(&saved.locator, bytes.len() as u64, 65_536)
                    .await
                    .unwrap()
                    .bytes,
            );
        }
        assert_eq!(bytes, text.as_bytes());
        store.shutdown().await;
        assert_eq!(
            policy.retain(Some(&scope), original.clone()).await.unwrap(),
            original
        );
    }

    #[tokio::test]
    async fn images_mixed_results_and_impossible_notices_never_write() {
        let policy = Policy {
            store: Arc::new(NoWrites),
            maximum: 1,
        };
        let image: ToolContent = serde_json::from_value(serde_json::json!({
            "type":"image", "media":{"id":"a".repeat(64),"mime":"image/png","bytes":4,"width":1,"height":1}
        })).unwrap();
        let text = ToolContent::Text {
            text: "界🦀".repeat(1000),
        };
        for content in [vec![image.clone()], vec![text.clone(), image], vec![text]] {
            let original =
                ToolResult::new(serde_json::json!({"canonical":42}), content, false).unwrap();
            let result = policy.retain(None, original.clone()).await.unwrap();
            assert_eq!(result, original);
        }
    }

    #[tokio::test]
    async fn missing_budget_registers_nothing_and_needs_no_store_or_registrar() {
        let runtime = rsi_meta::Runtime::default();
        runtime
            .root()
            .apply(
                rsi_meta::ResolvedFactory::linked(
                    "spill",
                    "test",
                    rsi_meta::UpdateMode::Replayable,
                    Arc::new(SpillPolicyFactory),
                ),
                serde_json::json!({}),
            )
            .await
            .unwrap();
        assert!(runtime.shutdown().await.is_clean());
    }
    #[tokio::test]
    async fn empty_content_budgets_the_context_json_fallback_without_changing_value() {
        let root = tempfile::tempdir().unwrap();
        let mut config = rsi_spill_local::SpillLocalConfig::new(root.path().join("spill"));
        config.minimum_free_bytes = 0;
        let store = rsi_spill_local::LocalSpillStore::open(config)
            .await
            .unwrap();
        let policy = Policy {
            store: store.clone(),
            maximum: 12_500,
        };
        let original = ToolResult::new(
            serde_json::json!({"value":"中🦀\"\\".repeat(15_000)}),
            vec![],
            false,
        )
        .unwrap();
        let expected = serde_json::to_string(&original.value).unwrap();
        let result = policy
            .retain(
                Some(&SpillScope::new("session", "fallback")),
                original.clone(),
            )
            .await
            .unwrap();
        assert_eq!(result.value, original.value);
        assert_eq!(result.spills.len(), 1);
        let [ToolContent::Text { text }] = result.content.as_slice() else {
            panic!("bounded text");
        };
        assert!(estimated_text_tokens(text) <= 12_500);
        let mut bytes = Vec::new();
        while bytes.len() < expected.len() {
            bytes.extend_from_slice(
                &store
                    .read(&result.spills[0].locator, bytes.len() as u64, 65_536)
                    .await
                    .unwrap()
                    .bytes,
            );
        }
        assert_eq!(bytes, expected.as_bytes());
        store.shutdown().await;
        assert_eq!(
            policy
                .retain(
                    Some(&SpillScope::new("session", "fallback")),
                    original.clone()
                )
                .await
                .unwrap(),
            original
        );
    }
    #[tokio::test]
    async fn multiple_text_blocks_retrieve_verbatim_and_keep_canonical_value() {
        let root = tempfile::tempdir().unwrap();
        let mut config = rsi_spill_local::SpillLocalConfig::new(root.path().join("spill"));
        config.minimum_free_bytes = 0;
        let store = rsi_spill_local::LocalSpillStore::open(config)
            .await
            .unwrap();
        let policy = Policy {
            store: store.clone(),
            maximum: 12_500,
        };
        let text = format!("HEAD{}TAIL", "中🦀".repeat(30_000));
        let split = text.char_indices().nth(30_001).unwrap().0;
        let original = ToolResult::new(
            serde_json::json!({"canonical":text}),
            vec![
                ToolContent::Text {
                    text: text[..split].into(),
                },
                ToolContent::Text {
                    text: text[split..].into(),
                },
            ],
            false,
        )
        .unwrap();
        let result = policy
            .retain(
                Some(&SpillScope::new("session", "fixture")),
                original.clone(),
            )
            .await
            .unwrap();
        assert_eq!(result.value, original.value);
        assert_eq!(result.spills.len(), 1);
        let ToolContent::Text { text: preview } = &result.content[0] else {
            panic!("text");
        };
        assert!(estimated_text_tokens(preview) <= 12_500);
        assert!(preview.starts_with("HEAD"));
        assert!(preview.contains("TAIL"));
        let reference = &result.spills[0];
        let mut copied = Vec::new();
        while (copied.len() as u64) < reference.bytes {
            copied.extend_from_slice(
                &store
                    .read(&reference.locator, copied.len() as u64, 65_536)
                    .await
                    .unwrap()
                    .bytes,
            );
        }
        assert_eq!(copied, text.as_bytes());
        // Partial references cannot authorize further truncation after storage closes.
        store.shutdown().await;
        let mut captured = original.clone();
        captured.push_spill(reference.clone()).unwrap();
        let reused = policy
            .retain(
                Some(&SpillScope::new("session", "fixture")),
                captured.clone(),
            )
            .await
            .unwrap();
        assert_eq!(reused, captured);
        let fallback = policy
            .retain(
                Some(&SpillScope::new("session", "fixture")),
                original.clone(),
            )
            .await
            .unwrap();
        assert_eq!(fallback, original);
    }
}
