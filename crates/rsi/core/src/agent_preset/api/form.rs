//! Project only direct literal declarations. The Profile compiler owns semantics.
use rsi_configuration_api::agent_presets::{
    AgentPresetControl, AgentPresetDraft, AgentPresetEditError, AgentPresetForm,
};
use std::collections::BTreeMap;
use toml_edit::{DocumentMut, Item, TableLike, Value};

fn invalid(reason: &str) -> AgentPresetEditError {
    AgentPresetEditError::Invalid {
        reason: reason.into(),
    }
}

pub(super) fn controls(content: &str) -> Vec<AgentPresetControl> {
    // A broken source remains available for repair in the TOML editor.
    render(content, BTreeMap::new(), true)
        .map(|form| form.controls)
        .unwrap_or_default()
}

pub(super) fn project(draft: AgentPresetDraft) -> Result<AgentPresetForm, AgentPresetEditError> {
    render(&draft.content, draft.changes, true)
}

pub(super) fn proposal(draft: AgentPresetDraft) -> Result<String, AgentPresetEditError> {
    if draft.changes.is_empty() {
        return Ok(draft.content);
    }
    render(&draft.content, draft.changes, false).map(|form| form.content.unwrap_or(draft.content))
}

fn render(
    content: &str,
    mut changes: BTreeMap<String, bool>,
    show_controls: bool,
) -> Result<AgentPresetForm, AgentPresetEditError> {
    let mut document = content
        .parse::<DocumentMut>()
        .map_err(|_| invalid("Invalid TOML"))?;
    let mut controls = Vec::new();
    let mut changed = false;
    let mut visit = |step: &mut dyn TableLike| {
        if step.get("kind").and_then(Item::as_str) != Some("plugin")
            || step.contains_key("enabled_rhai")
        {
            return;
        }
        let (Some(id), Some(plugin)) = (
            step.get("id").and_then(Item::as_str),
            step.get("plugin").and_then(Item::as_str),
        ) else {
            return;
        };
        let current = match step.get("enabled") {
            None => true,
            Some(item) => match item.as_bool() {
                Some(value) => value,
                None => return,
            },
        };
        let enabled = changes.remove(id).unwrap_or(current);
        if show_controls {
            controls.push(AgentPresetControl {
                id: id.into(),
                plugin: plugin.into(),
                enabled,
            });
        }
        if enabled != current {
            changed = true;
            if let Some(Item::Value(value)) = step.get_mut("enabled") {
                let mut next = Value::from(enabled);
                *next.decor_mut() = std::mem::take(value.decor_mut());
                *value = next;
            } else {
                step.insert("enabled", toml_edit::value(enabled));
            }
        }
    };
    match document.get_mut("steps") {
        Some(Item::ArrayOfTables(steps)) => {
            for step in steps.iter_mut() {
                visit(step);
            }
        }
        Some(Item::Value(Value::Array(steps))) => {
            for step in steps.iter_mut().filter_map(Value::as_inline_table_mut) {
                visit(step);
            }
        }
        _ => {}
    }
    if !changes.is_empty() {
        return Err(invalid("Unknown or nonliteral plugin switch"));
    }
    Ok(AgentPresetForm {
        content: changed.then(|| document.to_string()),
        controls,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_steps_keep_comments_and_never_edit_dynamic_or_included_declarations() {
        let text = r#"format = 1
# 注释
[[steps]]
kind = "plugin"
id = 'one'
plugin = 'first'

[[steps]]
kind = "plugin"
id = 'two'
plugin = 'second'
enabled = false  # 留下

[[steps]]
kind = "plugin"
id = 'expression'
plugin = 'third'
enabled_rhai = "defines.enabled"

[[steps]]
kind = "include"
path = "other.toml"
"#;
        let initial = controls(text);
        assert_eq!(initial.len(), 2);
        assert!(initial[0].enabled);
        assert!(!initial[1].enabled);
        let edit = |id: &str| AgentPresetDraft {
            content: text.into(),
            changes: BTreeMap::from([("one".into(), false), (id.into(), true)]),
        };
        let form = project(edit("two")).unwrap();
        assert!(!form.controls[0].enabled);
        assert!(form.controls[1].enabled);
        let source = form.content.unwrap();
        assert_eq!(source, proposal(edit("two")).unwrap());
        assert_eq!(
            source,
            text.replace("enabled = false", "enabled = true")
                .replace("plugin = 'first'", "plugin = 'first'\nenabled = false")
        );
        assert!(proposal(edit("expression")).is_err());
        assert!(proposal(edit("missing")).is_err());
    }

    #[test]
    fn inline_steps_round_trip_and_unedited_toml_stays_byte_exact() {
        let content = "format=1\r\nsteps = [{kind='plugin',id='one',plugin='first'}]\r\n";
        let mut draft = AgentPresetDraft {
            content: content.into(),
            changes: BTreeMap::new(),
        };
        assert!(
            project(AgentPresetDraft {
                content: content.into(),
                changes: BTreeMap::new()
            })
            .unwrap()
            .content
            .is_none()
        );
        draft.changes.insert("one".into(), false);
        assert!(!controls(&proposal(draft).unwrap())[0].enabled);
        let raw = AgentPresetDraft {
            content: content.into(),
            changes: BTreeMap::new(),
        };
        assert_eq!(proposal(raw).unwrap(), content);
        assert!(controls("[").is_empty());
    }
}
