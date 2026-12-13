use super::{
    ActionInput, ActionTarget, BoxFuture, Context, Result, SourceRef, UiAction, UiElement, UiError,
    UiView, controller,
};
use rsi_session_protocol::{RecordedToolContract, RecordedToolRead, RecordedToolResult};

pub(super) fn button(intent: SourceRef, result: SourceRef) -> UiElement {
    UiElement::Button {
        action: "tool-contract".into(),
        label: "Recorded result".into(),
        value: serde_json::to_value(RecordedToolRead { intent, result })
            .expect("source coordinates"),
    }
}
fn unavailable() -> UiError {
    UiError::Invalid("Recorded tool result is unavailable".into())
}

fn view(RecordedToolResult { contract, raw }: RecordedToolResult) -> UiView {
    let mut elements = Vec::new();
    match contract {
        RecordedToolContract::Matched {
            id,
            version,
            fields,
        } => {
            elements.push(UiElement::Field {
                label: "Result contract".into(),
                value: format!("{id} · version {version}"),
            });
            elements.extend(
                fields
                    .into_iter()
                    .map(|(label, value)| UiElement::Field { label, value }),
            );
        }
        RecordedToolContract::Mismatch => elements.push(UiElement::Text {
            text: "The recorded value does not match its saved contract. Raw result follows."
                .into(),
        }),
        RecordedToolContract::Opaque => elements.push(UiElement::Text {
            text: "Opaque JSON · no recorded output declaration.".into(),
        }),
        RecordedToolContract::Error => elements.push(UiElement::Text {
            text: "Tool reported an error. Raw result follows.".into(),
        }),
        RecordedToolContract::Unavailable => elements.push(UiElement::Text {
            text: "The recorded output declaration is unavailable. Raw result follows.".into(),
        }),
    }
    elements.push(UiElement::Code { text: raw.text });
    if raw.more {
        elements.push(UiElement::Text {
            text: "Preview shortened. Use Result in Tool details for complete pages.".into(),
        });
    }
    UiView {
        title: "Recorded tool result".into(),
        elements,
    }
}

async fn recorded(target: &Context, entry: RecordedToolRead) -> Result<UiView> {
    controller(target)?
        .session_handle()
        .recorded_tool(entry)
        .await
        .map(view)
        .map_err(|_| unavailable())
}

#[derive(Debug)]
pub(super) struct Read;
impl UiAction for Read {
    fn invoke(
        &self,
        target: ActionTarget,
        input: ActionInput,
    ) -> BoxFuture<'static, Result<UiView>> {
        Box::pin(async move {
            if !input.fields.is_empty() {
                return Err(unavailable());
            }
            let entry = serde_json::from_value(input.value).map_err(|_| unavailable())?;
            tokio::select! { biased;
                () = target.cancelled() => Err(UiError::Retired),
                () = target.view_closed() => Err(UiError::Retired),
                result = recorded(target.context(), entry) => result,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_conversation::FieldWindow;
    use serde_json::json;

    #[test]
    fn every_recorded_contract_keeps_literal_json_visible() {
        for contract in [
            RecordedToolContract::Matched {
                id: "fixture.echo".into(),
                version: 1,
                fields: vec![(
                    "Generation label".into(),
                    "中文 <script>literal</script>".into(),
                )],
            },
            RecordedToolContract::Mismatch,
            RecordedToolContract::Opaque,
            RecordedToolContract::Unavailable,
            RecordedToolContract::Error,
        ] {
            let raw = FieldWindow::json(&json!("中文"), 0, 100).unwrap();
            let card = view(RecordedToolResult { contract, raw });
            card.validate().unwrap();
            assert!(card.elements.iter().any(
                |element| matches!(element, UiElement::Code { text } if text.contains("中文"))
            ));
        }
    }
}
