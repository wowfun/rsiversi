use super::*;
use rsi_agent_session_protocol::{
    ReferenceReadRequest, SessionResourceRequest, SessionResourceResponse, SessionResourceValue,
};

#[tokio::test]
async fn recorded_fact_reads_use_the_published_session_after_another_writer_changes_the_preset() {
    let (remote, _, handle) = fixture().await;
    let published = header()
        .with_agent_preset_id(AgentPresetId::new("other").unwrap())
        .unwrap();
    let request = ReferenceReadRequest {
        recorded_session_id: published.session_id().clone(),
        fact_seq: 2,
        content_index: 0,
        offset: 0,
        maximum: 8192,
    };
    let target = json!({"session_id":published.session_id(),"header_sha256":published.fingerprint().unwrap()});
    let mut page = json!({
        "recorded":request,"offset":0,"next_offset":4,"text":"fact","has_more":false,
        "reference":{
            "snapshot":{"capture_id":"capture","sha256":"a".repeat(64),"byte_len":512},
            "preview":"fact","metadata":{"target":target,"source":{"kind":"native","binding":target},
                "text_bytes":4,"capture":{"kind":"suffix","interval":{
                    "through_seq":"1","fact_prefix_sha256":"b".repeat(64),"scanned_after_seq":"0",
                    "retained_after_seq":"0","retained_through_seq":"1","scanned_bytes":4,"omissions":[]
                }}}
        }
    });
    remote.reply(&envelope(page.clone()));
    assert_eq!(
        handle
            .read_recorded_reference(request.clone())
            .await
            .unwrap()
            .text,
        "fact"
    );
    page["reference"]["metadata"]["target"]["session_id"] = json!("other-session");
    remote.reply(&envelope(page));
    assert!(handle.read_recorded_reference(request).await.is_err());
}

fn response() -> Value {
    serde_json::to_value(SessionResourceResponse {
        session_id: header().session_id().clone(),
        header_sha256: header().fingerprint().unwrap(),
        composition_sha256: "a".repeat(64),
        request: SessionResourceRequest::Sources,
        value: SessionResourceValue::Sources {
            sources: Vec::new(),
        },
    })
    .unwrap()
}

#[tokio::test]
async fn resource_reads_reject_wrong_target_request_and_digest_before_exposure() {
    let (remote, _, handle) = fixture().await;
    for (field, value) in [
        ("session_id", json!("foreign")),
        ("header_sha256", json!("invalid digest")),
        ("composition_sha256", json!("not-a-digest")),
        ("request", json!({"kind":"list","source":"different"})),
        ("value", json!({"kind":"list","entries":[]})),
    ] {
        let mut bad = response();
        bad[field] = value;
        remote.reply(&envelope(bad));
        assert!(
            handle
                .read_resource(SessionResourceRequest::Sources)
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn resource_retention_follows_last_clone_after_wire_release() {
    let (remote, client, handle) = fixture().await;
    remote.reply(&envelope(response()));
    let result = handle
        .read_resource(SessionResourceRequest::Sources)
        .await
        .unwrap();
    assert_eq!(remote.output.used(), 0);
    assert_eq!(
        client.state.resources.retained_bytes(),
        serde_json::to_vec(result.response()).unwrap().len()
    );
    let clone = result.clone();
    drop(result);
    assert!(client.state.resources.retained_bytes() > 0);
    drop(clone);
    assert_eq!(client.state.resources.retained_bytes(), 0);
}
