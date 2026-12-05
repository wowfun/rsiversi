use rsi_api_protocol::{CallShape, OperationCall, OperationId, OperationKey, connection_protocol};

#[test]
fn all_call_shapes_have_one_canonical_transport_path() {
    for shape in [CallShape::Read, CallShape::Mutation, CallShape::Stream] {
        let call = OperationCall {
            key: OperationKey {
                protocol: connection_protocol(),
                id: OperationId::new("test", "echo", 1).unwrap(),
            },
            shape,
        };
        assert_eq!(OperationCall::from_path(&call.to_path()).unwrap(), call);
        for bad in [
            call.to_path() + "/",
            call.to_path().replace("/1/", "/01/"),
            call.to_path().replace("/test/", "/../"),
            call.to_path().replace("/echo/", "/%65cho/"),
            call.to_path().replace("/v2/", "/v1/"),
            call.to_path().replace("/rsi-api-protocol/", "/./"),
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
