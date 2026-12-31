use std::sync::Arc;

use rsi_ai_transport::{
    HttpRequest, JsonBase64Replacement, MAX_JSON_BASE64_REPLACEMENTS, json_base64_body,
};
use serde_json::json;

const TEST_BODY_LIMIT: usize = 1024 * 1024;

#[test]
fn text_only_json_is_buffered_while_media_json_is_streamed() {
    let buffered =
        json_base64_body(&json!({"text":"hello"}), Vec::new(), TEST_BODY_LIMIT).expect("buffered");
    assert!(format!("{buffered:?}").contains("streaming: false"));

    let owner: Arc<[u8]> = Arc::from([1, 2, 3]);
    let media = bytes::Bytes::from_owner(owner.clone());
    let streamed = json_base64_body(
        &json!({"media":null}),
        vec![JsonBase64Replacement::new(
            "/media",
            "data:application/octet-stream;base64,",
            media.clone(),
        )],
        TEST_BODY_LIMIT,
    )
    .expect("streamed");
    assert!(format!("{streamed:?}").contains("streaming: true"));
    assert_eq!(Arc::strong_count(&owner), 2);
    drop(media);
    assert_eq!(Arc::strong_count(&owner), 2);
    drop(streamed);
    assert_eq!(Arc::strong_count(&owner), 1);
}

#[tokio::test]
async fn media_slots_preserve_caller_keys_values_and_escaped_quotes() {
    let mut data = json!({
        "media":[null, null],
        "caller":[{"\0rsi-media-0-0\0":"\0rsi-media-0-1\0"}, "embedded\"\0rsi-media-0-2\0", "\0rsi-media-1-0\0"],
    });
    let template = data.clone();
    let replacements = vec![
        JsonBase64Replacement::new("/media/1", "url:", bytes::Bytes::from_static(&[1, 2, 3])),
        JsonBase64Replacement::new("/media/0", "", bytes::Bytes::from_static(&[4])),
    ];
    data["media"] = json!(["BA==", "url:AQID"]);
    let expected = serde_json::to_vec(&data).unwrap();
    let body = json_base64_body(&template, replacements.clone(), expected.len())
        .expect("the exact compact body fits");
    let bytes = HttpRequest::new(http::Method::POST, "https://provider.invalid")
        .unwrap()
        .json_body(body)
        .take_json_bytes()
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), expected);
    assert_eq!(
        json_base64_body(&template, replacements, expected.len() - 1)
            .expect_err("caller strings must not affect insertion sizing")
            .code(),
        "http.request_body_too_large"
    );
}

#[test]
fn replacement_slots_must_exist_and_be_null() {
    let bytes: bytes::Bytes = bytes::Bytes::copy_from_slice(&[1, 2, 3]);
    for result in [
        json_base64_body(
            &json!({"media":null}),
            vec![
                JsonBase64Replacement::new("/media", "", bytes.clone()),
                JsonBase64Replacement::new("/media", "", bytes.clone()),
            ],
            TEST_BODY_LIMIT,
        ),
        json_base64_body(
            &json!({"media":null}),
            vec![JsonBase64Replacement::new("/missing", "", bytes.clone())],
            TEST_BODY_LIMIT,
        ),
        json_base64_body(
            &json!({"media":"occupied"}),
            vec![JsonBase64Replacement::new("/media", "", bytes.clone())],
            TEST_BODY_LIMIT,
        ),
    ] {
        let error = result.expect_err("invalid replacement slot");
        assert_eq!(error.code(), "http.invalid_body_template");
    }
}

#[test]
fn request_body_debug_never_contains_binary_media() {
    let secret = b"sensitive-media-bytes";
    let replacement = JsonBase64Replacement::new(
        "/media",
        "data:audio/wav;base64,",
        bytes::Bytes::copy_from_slice(secret.as_slice()),
    );
    let replacement_debug = format!("{replacement:?}");
    assert!(!replacement_debug.contains("sensitive-media-bytes"));
    assert!(replacement_debug.contains(&secret.len().to_string()));

    let body =
        json_base64_body(&json!({"media":null}), vec![replacement], TEST_BODY_LIMIT).expect("body");
    assert!(!format!("{body:?}").contains("sensitive-media-bytes"));
}

#[test]
fn projected_json_body_limit_is_exact_before_streaming() {
    let replacement =
        || JsonBase64Replacement::new("/media", "", bytes::Bytes::copy_from_slice(&[1_u8, 2, 3]));
    json_base64_body(&json!({"media":null}), vec![replacement()], 16)
        .expect("exact projected length");
    let error = json_base64_body(&json!({"media":null}), vec![replacement()], 15)
        .expect_err("one byte over projected body limit");
    assert_eq!(error.code(), "http.request_body_too_large");

    let buffered = serde_json::to_vec(&json!({"text":"hello"})).expect("template");
    json_base64_body(&json!({"text":"hello"}), Vec::new(), buffered.len())
        .expect("exact buffered length");
    assert_eq!(
        json_base64_body(&json!({"text":"hello"}), Vec::new(), buffered.len() - 1,)
            .expect_err("buffered body over limit")
            .code(),
        "http.request_body_too_large"
    );
}

#[test]
fn replacement_count_is_bounded_at_the_transport_seam() {
    let template = json!({
        "media": vec![serde_json::Value::Null; MAX_JSON_BASE64_REPLACEMENTS + 1]
    });
    let replacements = (0..=MAX_JSON_BASE64_REPLACEMENTS)
        .map(|index| {
            JsonBase64Replacement::new(
                format!("/media/{index}"),
                "",
                bytes::Bytes::copy_from_slice(&[0_u8]),
            )
        })
        .collect();
    let error = json_base64_body(&template, replacements, TEST_BODY_LIMIT)
        .expect_err("replacement count overflow");
    assert_eq!(error.code(), "http.too_many_media_replacements");
}

#[tokio::test]
async fn escaped_slots_and_prefixes_stream_in_document_order_across_chunk_boundaries() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let mut data = json!({
        "unused":null,
        "media/~":[null, {"~":null}, null, null],
        "values":[true, false, serde_json::from_str::<serde_json::Value>("1.12345678901234567890123456e150").unwrap()]
    });
    let template = data.clone();
    let mut slots = Vec::new();
    for (pointer, len) in [
        ("/media~1~0/3", 0),
        ("/media~1~0/1/~0", 48 * 1024 + 1),
        ("/media~1~0/0", 48 * 1024 - 1),
    ] {
        let raw = bytes::Bytes::from(vec![0xff; len]);
        let prefix = "界\t\"\\\n";
        *data.pointer_mut(pointer).unwrap() = json!(format!("{prefix}{}", STANDARD.encode(&raw)));
        slots.push(JsonBase64Replacement::new(pointer, prefix, raw));
    }
    let expected = serde_json::to_vec(&data).unwrap();
    assert_eq!(
        json_base64_body(&template, slots.clone(), expected.len() - 1)
            .unwrap_err()
            .code(),
        "http.request_body_too_large"
    );
    let body = json_base64_body(&template, slots, expected.len()).unwrap();
    let bytes = HttpRequest::new(http::Method::POST, "https://provider.invalid")
        .unwrap()
        .json_body(body)
        .take_json_bytes()
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), expected);
}

#[tokio::test]
async fn a_root_slot_replaces_the_entire_template() {
    let body = json_base64_body(
        &json!(null),
        vec![JsonBase64Replacement::new(
            "",
            "",
            bytes::Bytes::from_static(b"ab"),
        )],
        6,
    )
    .unwrap();
    let bytes = HttpRequest::new(http::Method::POST, "https://provider.invalid")
        .unwrap()
        .json_body(body)
        .take_json_bytes()
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), br#""YWI=""#);
}
