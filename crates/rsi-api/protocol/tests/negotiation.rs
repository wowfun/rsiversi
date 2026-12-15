use rsi_api_protocol::{
    OperationCatalog, OperationClass, OperationId, describe_operation, operation_operation,
    operations_operation,
};

#[test]
fn admission_lanes_keep_their_order_after_wire_round_trip() {
    for (index, class, wire) in [
        (0, OperationClass::Control, "\"control\""),
        (1, OperationClass::Data, "\"data\""),
        (2, OperationClass::Subscription, "\"subscription\""),
    ] {
        assert_eq!(serde_json::to_string(&class).unwrap(), wire);
        let decoded: OperationClass = serde_json::from_str(wire).unwrap();
        assert_eq!(decoded, class);
        assert_eq!(decoded.lane(), index);
    }
}

#[test]
fn catalogs_validate_descriptors_duplicates_and_entry_bound_during_decode() {
    let mut entries = vec![
        describe_operation(),
        operation_operation(),
        operations_operation(),
    ];
    let encoded = serde_json::to_vec(&entries).unwrap();
    assert_eq!(
        serde_json::from_slice::<OperationCatalog>(&encoded)
            .unwrap()
            .operations(),
        entries
    );
    entries.push(describe_operation());
    assert!(
        serde_json::from_slice::<OperationCatalog>(&serde_json::to_vec(&entries).unwrap()).is_err()
    );
    entries.pop();
    entries[0].maximum_response_bytes = 128 * 1024 + 1;
    assert!(
        serde_json::from_slice::<OperationCatalog>(&serde_json::to_vec(&entries).unwrap()).is_err()
    );
    let mut entries = Vec::new();
    for index in 0..2048 {
        let mut spec = describe_operation();
        spec.id = OperationId::new("test", format!("operation-{index}"), 1).unwrap();
        entries.push(spec);
    }
    let encoded = serde_json::to_vec(&entries).unwrap();
    assert_eq!(
        serde_json::from_slice::<OperationCatalog>(&encoded)
            .unwrap()
            .operations()
            .len(),
        2048
    );
    entries.push(operations_operation());
    assert!(
        serde_json::from_slice::<OperationCatalog>(&serde_json::to_vec(&entries).unwrap()).is_err()
    );
}

#[test]
fn identities_keep_their_exact_width_and_lowercase_hex_wire_form() {
    use rsi_api_protocol::{DeviceId, LocalCompatibilityKey};

    let device = DeviceId::from_bytes([0x0a; 16]);
    assert_eq!(device.as_str(), "0a".repeat(16));
    let encoded = serde_json::to_string(&device).unwrap();
    assert_eq!(encoded, format!(r#""{}""#, device.as_str()));
    assert_eq!(serde_json::from_str::<DeviceId>(&encoded).unwrap(), device);
    assert!(serde_json::from_str::<LocalCompatibilityKey>(&encoded).is_err());
    let key = LocalCompatibilityKey::from_bytes([0xfa; 32]);
    assert_eq!(LocalCompatibilityKey::parse(key.as_str()).unwrap(), key);
    for invalid in [
        "a".repeat(31),
        "a".repeat(33),
        "A".repeat(32),
        "x".repeat(32),
        "é".repeat(16),
    ] {
        assert!(DeviceId::parse(&invalid).is_err());
        assert!(serde_json::from_value::<DeviceId>(serde_json::json!(invalid)).is_err());
    }
}

#[tokio::test]
async fn explicit_close_retires_once_before_drain() {
    use rsi_api_protocol::{ApiRegistration, RegistrationControl};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[derive(Debug, Default)]
    struct Control(AtomicUsize);
    #[async_trait::async_trait]
    impl RegistrationControl for Control {
        fn retire(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        async fn drain(&self) {
            assert_eq!(self.0.load(Ordering::Relaxed), 1);
        }
    }
    let control = Arc::new(Control::default());
    ApiRegistration::new(control.clone()).close().await;
    assert_eq!(control.0.load(Ordering::Relaxed), 1);
}
