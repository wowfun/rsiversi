use rsi_settings_protocol::{
    MAXIMUM_SETTINGS_NAMESPACE_BYTES, MAXIMUM_SETTINGS_SECTION_BYTES, validate_namespace,
    validate_section,
};
use serde_json::json;

#[test]
fn namespace_validation_enforces_syntax_and_encoded_byte_bound() {
    assert!(validate_namespace("product.feature-1").is_ok());
    assert!(validate_namespace("").is_err());
    assert!(validate_namespace("contains/slash").is_err());
    assert!(validate_namespace(&"x".repeat(MAXIMUM_SETTINGS_NAMESPACE_BYTES + 1)).is_err());
}

#[test]
fn section_validation_measures_encoded_json_bytes() {
    assert_eq!(validate_section(&json!({"enabled": true})).unwrap(), 16);
    let exact = json!("\\".repeat((MAXIMUM_SETTINGS_SECTION_BYTES - 2) / 2));
    assert_eq!(
        validate_section(&exact).unwrap(),
        MAXIMUM_SETTINGS_SECTION_BYTES
    );
    assert!(validate_section(&json!("\\".repeat(MAXIMUM_SETTINGS_SECTION_BYTES / 2))).is_err());
    assert!(
        validate_section(&json!({
            "value": "x".repeat(MAXIMUM_SETTINGS_SECTION_BYTES)
        }))
        .is_err()
    );
}

#[test]
fn shared_sections_preserve_json_identity_and_cannot_bypass_the_limit() {
    use rsi_settings_protocol::SettingsSection;
    for value in [
        json!(null),
        json!(""),
        json!(17),
        json!([{}]),
        json!({"a":true}),
    ] {
        let section = SettingsSection::try_from(value.clone()).unwrap();
        let second = section.clone();
        assert!(std::ptr::eq(&raw const *section, &raw const *second));
        assert_eq!(serde_json::to_value(&section).unwrap(), value);
        assert_eq!(
            serde_json::from_value::<SettingsSection>(value).unwrap(),
            section
        );
    }
    assert!(SettingsSection::try_from(json!("x".repeat(MAXIMUM_SETTINGS_SECTION_BYTES))).is_err());
}

#[test]
fn overlay_size_evidence_never_changes_json_or_section_equality() {
    use rsi_settings_protocol::SettingsSection;
    let section = |v| SettingsSection::try_from(v).unwrap();
    let defaults = section(json!({"outer":{"a":1,"b":2},"list":[1,2]}));
    let base = section(json!({"outer":{"a":null},"list":[3]}));
    let user = section(json!({"outer":{"b":"界","c":"\n"}}));
    let merged = defaults.overlay(Some(&base), Some(&user)).unwrap();
    let expected = json!({"outer":{"a":null,"b":"界","c":"\n"},"list":[3]});
    assert_eq!(
        serde_json::to_vec(&merged).unwrap(),
        serde_json::to_vec(&expected).unwrap()
    );
    assert_eq!(merged, section(expected));
    assert_eq!(merged, defaults.overlay(Some(&merged), None).unwrap());
    assert_eq!(defaults["outer"]["a"], 1);
}

#[test]
fn replacing_an_object_hides_earlier_keys_even_if_the_user_supplies_an_object() {
    use rsi_settings_protocol::SettingsSection;
    let defaults = SettingsSection::try_from(json!({"style":{"old":1},"theme":"light"})).unwrap();
    let base = SettingsSection::try_from(json!({"style":[]})).unwrap();
    let user = SettingsSection::try_from(json!({"style":{"new":2}})).unwrap();
    let merged = defaults.overlay(Some(&base), Some(&user)).unwrap();
    assert_eq!(
        merged.into_value(),
        json!({"style":{"new":2},"theme":"light"})
    );
}

#[test]
fn projected_versions_validate_identity_and_preserve_exact_revision_numbers() {
    use rsi_settings_protocol::{SettingsScopeId, SettingsVersion};
    for value in [
        String::new(),
        "a".repeat(31),
        "a".repeat(33),
        "A".repeat(32),
        "g".repeat(32),
    ] {
        assert!(serde_json::from_value::<SettingsScopeId>(serde_json::json!(value)).is_err());
    }
    let version = SettingsVersion {
        scope_id: SettingsScopeId::parse("0123456789abcdef".repeat(2)).unwrap(),
        revision: u64::MAX,
    };
    let encoded = serde_json::to_vec(&version).unwrap();
    assert_eq!(
        serde_json::from_slice::<SettingsVersion>(&encoded).unwrap(),
        version
    );
}
