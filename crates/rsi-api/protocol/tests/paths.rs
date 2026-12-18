use rsi_api_protocol::{
    CallShape, OperationCall, OperationClass, OperationEffect, OperationId, operations_operation,
};

#[test]
fn all_call_shapes_have_one_canonical_transport_path() {
    for (class, effect, shape) in [
        (
            OperationClass::Control,
            OperationEffect::Read,
            CallShape::Read,
        ),
        (
            OperationClass::Data,
            OperationEffect::Mutation,
            CallShape::Mutation,
        ),
        (
            OperationClass::Subscription,
            OperationEffect::Read,
            CallShape::Stream,
        ),
    ] {
        let mut spec = operations_operation();
        spec.maximum_response_bytes = 1024;
        spec.id = OperationId::new("test", "echo", 1).unwrap();
        spec.class = class;
        spec.effect = effect;
        spec.validate().unwrap();
        let call = spec.call();
        assert_eq!(call.shape, shape);
        let path = spec.to_path();
        assert_eq!(path, call.to_path());
        assert_eq!(OperationCall::from_path(&path).unwrap(), call);
        for bad in [
            format!("{path}/"),
            path.replace("/1/", "/01/"),
            path.replace("/test/", "/../"),
            path.replace("/echo/", "/%65cho/"),
            path.replace("/v2/", "/v1/"),
            path.replace("/rsi-api-protocol/", "/./"),
        ] {
            assert!(OperationCall::from_path(&bad).is_err(), "{bad}");
        }
    }
}

#[test]
fn path_versions_accept_only_the_canonical_spelling_in_their_wire_width() {
    let path = |protocol: &str, operation: &str| {
        format!("/api/v2/owner/{protocol}/test/echo/{operation}/read")
    };
    let longest = path("4294967295", "65535");
    assert_eq!(
        OperationCall::from_path(&longest).unwrap().to_path(),
        longest
    );
    for (protocol, operation) in [
        ("+1", "1"),
        ("1", "+1"),
        ("0001", "1"),
        ("1", "01"),
        ("0", "1"),
        ("1", "0"),
        ("4294967296", "1"),
        ("1", "65536"),
        ("1 ", "1"),
        ("1", "١"),
        ("1", "2a"),
    ] {
        assert!(OperationCall::from_path(&path(protocol, operation)).is_err());
    }
}
