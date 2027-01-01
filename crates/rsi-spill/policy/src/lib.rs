//! Text retention with an explicit token budget and recoverable output locator.
#![deny(unsafe_code)]
#![warn(missing_docs)]

use rsi_spill::{SpillRef, retrieval_notice, retrieval_notice_len};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// Optional retention budget; omission disables policy registration.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpillPolicyConfig {
    /// Maximum estimated inline tokens, including framing and retrieval notice.
    #[serde(default)]
    pub max_inline_tokens: Option<usize>,
}

fn text_tokens(scalars: usize) -> usize {
    4 + scalars.div_ceil(4)
}

#[cfg(test)]
fn estimated_text_tokens(text: &str) -> usize {
    text_tokens(text.chars().count())
}

/// Selects an ordered UTF-8 head/tail within the budget, or declines replacement.
/// Callers have already saved the complete text; the canonical value is unrelated.
pub fn retain_text(text: &str, reference: &SpillRef, maximum_tokens: usize) -> Option<String> {
    let available = preview_capacity(maximum_tokens, retrieval_notice_len(reference.bytes))?;
    let preview = if text.len() <= available
        || (text.len().div_ceil(4) <= available && text.chars().count() <= available)
    {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(shorten(text, available))
    };
    let notice = retrieval_notice(reference);
    Some(if preview.is_empty() {
        notice
    } else {
        format!("{preview}\n\n{notice}")
    })
}

fn preview_capacity(maximum: usize, notice_len: usize) -> Option<usize> {
    let scalars = maximum.saturating_sub(4).saturating_mul(4);
    Some(scalars.checked_sub(notice_len)?.saturating_sub(2))
}

/// The caller established that the original exceeds the scalar allowance.
fn shorten(text: &str, available: usize) -> String {
    const GAP: &str = "\n\n[... omitted ...]\n\n";
    if available <= GAP.len() {
        return String::new();
    }
    let keep = available - GAP.len();
    let head = keep.div_ceil(2);
    let tail = keep / 2;
    let mut middle = text.chars();
    middle.nth(head - 1);
    let head_end = text.len() - middle.as_str().len();
    if tail > 0 {
        middle.nth_back(tail - 1);
    }
    let tail_start = head_end + middle.as_str().len();
    let mut preview = String::with_capacity(head_end + GAP.len() + text.len() - tail_start);
    preview.push_str(&text[..head_end]);
    preview.push_str(GAP);
    preview.push_str(&text[tail_start..]);
    preview
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_spill::{SpillLocator, SpillScope};
    #[test]
    fn an_exact_fit_does_not_pay_for_an_omission_marker() {
        let text = "界✨🦀";
        let reference = SpillRef {
            locator: SpillLocator::new(&SpillScope::new("session", "fixture"), [1; 16]),
            bytes: text.len() as u64,
        };
        let complete = format!("{text}\n\n{}", retrieval_notice(&reference));
        let budget = estimated_text_tokens(&complete);
        assert_eq!(retain_text(text, &reference, budget).unwrap(), complete);
        assert_eq!(retain_text(text, &reference, usize::MAX).unwrap(), complete);
    }
    #[test]
    fn unicode_budget_preserves_order_and_the_complete_locator() {
        let text = format!("HEAD{}TAIL", "中🦀".repeat(10000));
        let reference = SpillRef {
            locator: SpillLocator::new(&SpillScope::new("session", "fixture"), [0xab; 16]),
            bytes: text.len() as u64,
        };
        let notice = retrieval_notice(&reference);
        assert!(retain_text(&text, &reference, estimated_text_tokens(&notice) - 1).is_none());
        for budget in [estimated_text_tokens(&notice), 100, 250, 2000] {
            let retained = retain_text(&text, &reference, budget).unwrap();
            assert!(estimated_text_tokens(&retained) <= budget);
            assert!(retained.ends_with(&notice));
            if budget >= 100 {
                assert!(retained.starts_with("HEAD"));
                assert!(retained.contains("TAIL\n\n"));
            }
        }
        assert_eq!(estimated_text_tokens("中🦀ab"), 5);
        assert_eq!(
            serde_json::from_str::<SpillPolicyConfig>("{}")
                .unwrap()
                .max_inline_tokens,
            None
        );
    }
}

mod plugin;
pub use plugin::SpillPolicyFactory;
