use super::{AgentSessionDraft, LocalSessionService, Result, SessionError};

impl LocalSessionService {
    pub(super) fn initialize_team(&self, draft: &mut AgentSessionDraft) -> Result<()> {
        if self.frozen.is_none()
            && draft
                .composition()
                .domains()
                .contains(rsi_agent_team::DOMAIN)
            && self.settings.team_default_enabled()?
        {
            rsi_agent_team::enable_draft(draft)
                .map_err(|e| SessionError::Backend(e.to_string()))?;
        }
        Ok(())
    }
}

/// Leave room for the addressed response envelope, even for an escaped Session ID.
/// A single Team description occupies at most 16,384 six-byte JSON escapes.
pub(super) fn page<'a>(rows: impl Iterator<Item = Option<&'a str>>) -> Vec<Option<String>> {
    let mut available = 126 * 1024;
    let mut descriptions = Vec::with_capacity(rows.size_hint().0);
    for row in rows {
        let bytes = row.map_or(5, |text| {
            // Avoid measuring short descriptions. All 16 fit even if fully escaped.
            if text.len() <= 1024 {
                text.len() * 6 + 3
            } else {
                rsi_agent_session_protocol::compact_json_len(text)
                    .expect("a string encodes as JSON")
                    + 1
            }
        });
        if bytes > available {
            break;
        }
        available -= bytes;
        descriptions.push(row.map(str::to_owned));
    }
    descriptions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_page_preserves_order_and_progress_with_large_encoded_descriptions() {
        let plain = "x".repeat(16_384);
        let wide = "🦀".repeat(16_384);
        let escaped = "\0".repeat(16_384);
        let page = page([Some(plain.as_str()), None, Some(&wide), Some(&escaped)].into_iter());
        assert_eq!(page.len(), 3);
        assert_eq!(page[1], None);
        assert_eq!(page[2].as_deref(), Some(wide.as_str()));
        let page = super::page(std::iter::repeat_n(Some(escaped.as_str()), 16));
        assert_eq!(page.len(), 1);
        let reply = serde_json::json!({"target":"\\".repeat(256),"body":page});
        assert!(serde_json::to_vec(&reply).unwrap().len() <= 128 * 1024);
    }
}
