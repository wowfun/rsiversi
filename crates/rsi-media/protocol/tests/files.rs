use rsi_media_protocol::{FilePublishOptions, FileRef, MediaId};
use serde_json::json;

#[test]
fn verbatim_references_preserve_names_identity_and_empty_files() {
    let id = MediaId::new("a".repeat(64)).unwrap();
    for (name, bytes) in [
        ("报告.pdf", 0),
        ("_CON.txt", 9_007_199_254_740_991),
        ("input.bin", 1024),
    ] {
        let options = FilePublishOptions::new(name).unwrap();
        assert_eq!(
            serde_json::to_value(&options).unwrap(),
            json!({"name":name})
        );
        assert_eq!(options.name(), name);
        let reference = FileRef::new(id.clone(), name, bytes).unwrap();
        assert_eq!(
            FileRef::from_upload(id.clone(), options, bytes).unwrap(),
            reference
        );
        assert_eq!(reference.name(), name);
        assert_eq!(reference.bytes(), bytes);
        assert_eq!(
            serde_json::from_value::<FileRef>(serde_json::to_value(&reference).unwrap()).unwrap(),
            reference
        );
    }
}

#[test]
fn external_file_metadata_cannot_supply_paths_or_unsafe_names() {
    for name in [
        "", ".", "..", "../x", "a/b", "a\\b", "C:x", "x\0", "x.", "x ", "CON", "CON .txt",
        "lpt1.pdf", "COM²", "a|b",
    ] {
        assert!(FilePublishOptions::new(name).is_err());
        assert!(
            serde_json::from_value::<FilePublishOptions>(json!({"name": name})).is_err(),
            "options accepted {name:?}"
        );
        assert!(
            serde_json::from_value::<FileRef>(json!({"id":"a".repeat(64),"name":name,"bytes":0}))
                .is_err(),
            "{name:?}"
        );
    }
    for value in [
        json!({"id":"a".repeat(64),"name":"x".repeat(256),"bytes":0}),
        json!({"id":"a".repeat(64),"name":"file","bytes":9_007_199_254_740_992_u64}),
        json!({"id":"A".repeat(64),"name":"file","bytes":0}),
        json!({"id":"a".repeat(64),"name":"file","bytes":0,"path":"/etc/passwd"}),
    ] {
        assert!(serde_json::from_value::<FileRef>(value).is_err());
    }
}

#[test]
fn upload_and_reference_bound_the_utf8_name_at_255_bytes() {
    let id = MediaId::new("b".repeat(64)).unwrap();
    for (name, valid) in [("界".repeat(85), true), ("界".repeat(85) + "a", false)] {
        assert_eq!(FilePublishOptions::new(&name).is_ok(), valid);
        assert_eq!(
            serde_json::from_value::<FilePublishOptions>(json!({"name":name})).is_ok(),
            valid
        );
        assert_eq!(FileRef::new(id.clone(), name, 0).is_ok(), valid);
    }
}
