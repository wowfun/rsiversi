use rsi_agent_session_protocol::{DomainStateValue, ProjectionValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One model-declared task state; completion is not independent verification.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub enum TodoStatus {
    /// Work has not started.
    Pending,
    /// Work is active, possibly alongside other active items.
    InProgress,
    /// The model reports this work as finished.
    Completed,
}

const MAXIMUM_CONTENT_BYTES: usize = 512;
const MAXIMUM_ITEMS: usize = 64;
const MAXIMUM_LIST_BYTES: usize = 64 * 1024;

/// One bounded task line.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct TodoItem {
    content: String,
    status: TodoStatus,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire<S> {
    content: S,
    status: TodoStatus,
}

fn valid_content(content: &str) -> bool {
    content.len() <= MAXIMUM_CONTENT_BYTES
        && !content.trim().is_empty()
        && !content.chars().any(char::is_control)
}

impl TodoItem {
    /// Creates a nonempty single-line task with at most 512 UTF-8 bytes.
    ///
    /// # Errors
    /// Rejects empty content, control characters and oversized text.
    pub fn new(content: String, status: TodoStatus) -> Result<Self, String> {
        if !valid_content(&content) {
            return Err("Todo content must be one nonempty line of at most 512 UTF-8 bytes".into());
        }
        Ok(Self { content, status })
    }
    /// Returns the human-readable task.
    pub fn content(&self) -> &str {
        &self.content
    }
    /// Returns its declared status.
    pub const fn status(&self) -> TodoStatus {
        self.status
    }
}
impl<'de> Deserialize<'de> for TodoItem {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let wire = Wire::<String>::deserialize(d)?;
        Self::new(wire.content, wire.status).map_err(serde::de::Error::custom)
    }
}

/// A complete authoritative list, empty when cleared or freshly forked.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(transparent)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct TodoList(Vec<TodoItem>);
impl TodoList {
    /// Validates one complete replacement (64 items and 64 KiB encoded maximum).
    ///
    /// # Errors
    /// Rejects a list exceeding either bound.
    pub fn new(items: Vec<TodoItem>) -> Result<Self, String> {
        if items.len() > MAXIMUM_ITEMS {
            return Err("Todo list exceeds 64 items".into());
        }
        if !Self::fits(&items) {
            return Err("Todo state exceeds 64 KiB".into());
        }
        Ok(Self(items))
    }

    fn fits(items: &[impl Serialize]) -> bool {
        // Only quotes and backslashes escape. Each item contributes one delimiter.
        const MAXIMUM_ROW_BYTES: usize =
            r#",{"content":"","status":"in_progress"}"#.len() + 2 * MAXIMUM_CONTENT_BYTES;
        items.len() * MAXIMUM_ROW_BYTES < MAXIMUM_LIST_BYTES
            || rsi_agent_session_protocol::compact_json_len(items)
                .is_ok_and(|len| len <= MAXIMUM_LIST_BYTES)
    }

    // The borrowed codec checks the same fields as the owned one. Positional
    // items, reversed fields and unit objects need ordinary normalization.
    fn canonical_rows(value: &Value) -> Option<&[Value]> {
        let items = value.as_array()?;
        (items.len() <= MAXIMUM_ITEMS
            && items.iter().all(|row| {
                row.as_object()
                    .and_then(|fields| fields.keys().next())
                    .is_some_and(|first| first == "content")
                    && row["status"].is_string()
                    && Wire::<&str>::deserialize(row).is_ok_and(|item| valid_content(item.content))
            }))
        .then_some(items)
    }

    pub(super) fn canonical_input(value: &Value) -> bool {
        Self::canonical_rows(value).is_some_and(Self::fits)
    }

    pub(super) fn project(state: &DomainStateValue) -> Result<ProjectionValue, String> {
        let projection = if Self::canonical_rows(state.value()).is_some() {
            ProjectionValue::try_from(state.clone())
        } else {
            let list = Self::deserialize(state.value()).map_err(|error| error.to_string())?;
            ProjectionValue::from_bounded(&list)
        };
        projection.map_err(|error| error.to_string())
    }

    /// Returns task order as supplied by the model.
    pub fn items(&self) -> &[TodoItem] {
        &self.0
    }
}
impl<'de> Deserialize<'de> for TodoList {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::new(Vec::<TodoItem>::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_shares_canonical_rows_and_normalizes_other_accepted_representations() {
        use serde_json::json;
        let canonical = json!([{"content":"done", "status":"completed"}]);
        for input in [json!([]), canonical.clone()] {
            let state = DomainStateValue::new(input).unwrap();
            let view = TodoList::project(&state).unwrap();
            assert!(std::ptr::eq(view.value(), state.value()));
        }
        for input in [
            json!([{"content":"done", "status":{"completed":null}}]),
            json!([{"status":"completed", "content":"done"}]),
            json!([["done", "completed"]]),
        ] {
            let state = DomainStateValue::new(input).unwrap();
            let view = TodoList::project(&state).unwrap();
            assert_eq!(view.value().to_string(), canonical.to_string());
        }
        for invalid in [
            json!([{"content":"  ", "status":"pending"}]),
            json!([{"content":"text", "status":"unknown"}]),
            json!([{"content":"text", "status":"pending", "extra":1}]),
            json!(vec![&canonical[0]; 65]),
            json!(vec![
                json!({"content":"\\".repeat(512),"status":"pending"});
                64
            ]),
        ] {
            let state = DomainStateValue::new(invalid).unwrap();
            assert!(TodoList::project(&state).is_err());
        }
    }

    #[test]
    fn typed_decode_preserves_parallel_work_and_clear() {
        let list: TodoList = serde_json::from_str(r#"[{"content":"first","status":"in_progress"},{"content":"second","status":"in_progress"}]"#).unwrap();
        assert_eq!(list.items().len(), 2);
        assert_eq!(
            serde_json::from_str::<TodoList>("[]").unwrap(),
            TodoList::default()
        );
        for value in [
            r#"[{"content":"","status":"pending"}]"#,
            r#"[{"content":"line\nline","status":"pending"}]"#,
            r#"[{"content":"valid","status":"unknown"}]"#,
            r#"[{"content":"valid","status":"pending","extra":true}]"#,
        ] {
            assert!(serde_json::from_str::<TodoList>(value).is_err());
        }
    }
    #[test]
    fn encoded_bound_agrees_with_serde_for_escaped_and_multibyte_items() {
        for status in [
            TodoStatus::Pending,
            TodoStatus::InProgress,
            TodoStatus::Completed,
        ] {
            for content in [
                "x".repeat(512),
                "字".repeat(170),
                "\\\"".repeat(256),
                format!("x{}", "\u{2028}".repeat(170)),
            ] {
                let item = TodoItem::new(content, status).unwrap();
                for count in 0..=65 {
                    let items = vec![item.clone(); count];
                    let expected =
                        count <= 64 && serde_json::to_vec(&items).unwrap().len() <= 64 * 1024;
                    assert_eq!(TodoList::new(items).is_ok(), expected);
                }
            }
        }
    }
    #[test]
    fn escaped_list_can_fill_the_exact_wire_limit() {
        let task = |content| TodoItem::new(content, TodoStatus::InProgress).unwrap();
        let mut items = vec![task("\\".repeat(512)); 62];
        let over = serde_json::to_vec(&items).unwrap().len() - MAXIMUM_LIST_BYTES;
        for extra in 0..=1 {
            let plain = over - extra;
            items[0] = task("a".repeat(plain) + &"\\".repeat(512 - plain));
            let wire = serde_json::to_vec(&items).unwrap();
            assert_eq!(wire.len(), MAXIMUM_LIST_BYTES + extra);
            assert_eq!(
                serde_json::from_slice::<TodoList>(&wire).is_ok(),
                extra == 0
            );
            let value = serde_json::from_slice(&wire).unwrap();
            assert_eq!(TodoList::canonical_input(&value), extra == 0);
            let state = DomainStateValue::new(value).unwrap();
            assert_eq!(TodoList::project(&state).is_ok(), extra == 0);
        }
    }

    #[test]
    fn item_utf8_list_count_and_encoded_bytes_are_independent_bounds() {
        assert!(TodoItem::new("字".repeat(171), TodoStatus::Pending).is_err());
        let item = TodoItem::new("x".repeat(512), TodoStatus::Pending).unwrap();
        assert!(TodoList::new(vec![item.clone(); 64]).is_ok());
        assert!(TodoList::new(vec![item; 65]).is_err());
        let escaping = TodoItem::new("\\".repeat(512), TodoStatus::Pending).unwrap();
        assert!(TodoList::new(vec![escaping; 64]).is_err());
    }
}
