//! Explicitly saved repository authorities in the ordinary Settings document.
use super::{Failure, LaunchRepository, root, validate};
use rsi_settings_protocol::{
    SettingsApply, SettingsError, SettingsMetadata, SettingsScope, SettingsSpec, SettingsVersion,
    ValidateWith,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sources: Vec<LaunchRepository>,
}

pub(super) fn spec() -> SettingsSpec {
    SettingsSpec {
        namespace: "rsi.market".into(),
        defaults: json!({}),
        base: json!({}),
        metadata: SettingsMetadata {
            description: "Saved signing authorities for Discover.".into(),
            applies: SettingsApply::Live,
            schema: json!({
                "type":"object","additionalProperties":false,
                "properties":{"sources":{"type":"array","maxItems":rsi_packages::MAX_REPOSITORIES,
                    "items":{"type":"object","additionalProperties":false,
                        "required":["name","url","public_key"],
                        "properties":{"name":{"type":"string"},"url":{"type":"string"},"public_key":{"type":"string"}}
                    }}}
            }),
            sensitive_fields: vec![],
        },
        validator: Arc::new(ValidateWith(validate_sources)),
    }
}

fn validate_sources(value: &Value) -> rsi_settings_protocol::Result<()> {
    let invalid =
        || SettingsError::InvalidInput("invalid or duplicate repository authority".into());
    let saved = Saved::deserialize(value).map_err(|_| invalid())?;
    let mut names = BTreeSet::new();
    if saved.sources.len() > rsi_packages::MAX_REPOSITORIES
        || saved.sources.iter().any(|source| {
            !names.insert(&source.name) || validate(source).is_err() || root(&source.url).is_err()
        })
    {
        return Err(invalid());
    }
    Ok(())
}

fn failure(error: &SettingsError) -> Failure {
    match error {
        SettingsError::Conflict { .. } | SettingsError::ConcurrentDocumentChange => {
            Failure::SourcesChanged
        }
        SettingsError::InvalidInput(_) => Failure::Invalid,
        _ => Failure::Failed,
    }
}

pub(super) fn read(
    scope: &dyn SettingsScope,
) -> Result<(SettingsVersion, Vec<LaunchRepository>), Failure> {
    let snapshot = scope.get().map_err(|error| failure(&error))?;
    let saved = Saved::deserialize(&*snapshot.value).map_err(|_| Failure::Failed)?;
    Ok((snapshot.version(), saved.sources))
}

pub(super) async fn update(
    scope: &dyn SettingsScope,
    expected: SettingsVersion,
    id: &str,
    replacement: Option<&LaunchRepository>,
) -> Result<(), Failure> {
    let (version, mut sources) = read(scope)?;
    if version != expected {
        return Err(Failure::SourcesChanged);
    }
    let index = sources.iter().position(|source| source.name == id);
    match (index, replacement) {
        (Some(i), Some(source)) if &sources[i] == source => return Ok(()),
        (Some(i), Some(source)) => sources[i] = source.clone(),
        (None, Some(source)) => sources.push(source.clone()),
        (Some(i), None) => {
            sources.remove(i);
        }
        (None, None) => return Err(Failure::SourcesChanged),
    }
    if sources.is_empty() {
        scope
            .clear(version.revision)
            .await
            .map_err(|error| failure(&error))?;
    } else {
        scope
            .replace(version.revision, json!(Saved { sources }))
            .await
            .map_err(|error| failure(&error))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_absent_and_duplicate_or_unsafe_saved_sources_are_rejected() {
        let source = json!({"name":"first","url":"https://example.test/repository","public_key":"a".repeat(64)});
        validate_sources(&json!({})).unwrap();
        assert_eq!(json!(Saved { sources: vec![] }), json!({}));
        validate_sources(&json!({"sources":[source]})).unwrap();
        assert!(validate_sources(&json!({"sources":[source, source]})).is_err());
        let mut unsafe_source = source;
        unsafe_source["url"] = json!("http://example.test/untrusted");
        assert!(validate_sources(&json!({"sources":[unsafe_source]})).is_err());
    }
}
