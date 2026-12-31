use rsi_media_protocol::{
    MAXIMUM_IMAGE_DESCRIPTOR_BYTES, MAXIMUM_IMAGE_DIMENSION, MediaId, MediaRef,
};

#[test]
fn valid_descriptors_and_references_round_trip_at_inclusive_bounds() {
    use rsi_media_protocol::{MAXIMUM_AUDIO_DESCRIPTOR_BYTES, MediaDescriptor, MediaKind};
    for bytes in [1, MAXIMUM_IMAGE_DESCRIPTOR_BYTES] {
        let descriptor = MediaDescriptor::new(
            MediaKind::Image,
            "image/png",
            bytes,
            MediaId::from_sha256([0xaa; 32]),
        )
        .unwrap()
        .with_image_dimensions(MAXIMUM_IMAGE_DIMENSION, 1)
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<MediaDescriptor>(&serde_json::to_vec(&descriptor).unwrap())
                .unwrap(),
            descriptor
        );
        let reference: MediaRef = serde_json::from_value(serde_json::json!({"id":"a".repeat(64),"mime":"image/png","bytes":bytes,"width":MAXIMUM_IMAGE_DIMENSION,"height":1})).unwrap();
        assert_eq!(
            serde_json::from_slice::<MediaRef>(&serde_json::to_vec(&reference).unwrap()).unwrap(),
            reference
        );
    }
    let audio = MediaDescriptor::new(
        MediaKind::Audio,
        "audio/ogg",
        MAXIMUM_AUDIO_DESCRIPTOR_BYTES,
        MediaId::from_sha256([0xbb; 32]),
    )
    .unwrap()
    .with_audio_duration_ms(u64::MAX)
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<MediaDescriptor>(&serde_json::to_vec(&audio).unwrap()).unwrap(),
        audio
    );
    assert!(
        MediaDescriptor::new(
            MediaKind::Image,
            "image/图像",
            1,
            MediaId::from_sha256([0xaa; 32])
        )
        .is_err()
    );
}

#[test]
fn descriptor_updates_and_wire_inputs_apply_the_same_metadata_bounds() {
    use rsi_media_protocol::{MediaDescriptor, MediaKind};

    let image = MediaDescriptor::new(
        MediaKind::Image,
        "image/webp",
        1,
        MediaId::from_sha256([0xbb; 32]),
    )
    .unwrap();
    let audio = MediaDescriptor::new(
        MediaKind::Audio,
        "audio/wav",
        1,
        MediaId::from_sha256([0xcc; 32]),
    )
    .unwrap();
    for (width, height) in [(0, 1), (MAXIMUM_IMAGE_DIMENSION + 1, 1), (10000, 10001)] {
        assert!(image.clone().with_image_dimensions(width, height).is_err());
        let mut wire = serde_json::to_value(&image).unwrap();
        wire["width"] = width.into();
        wire["height"] = height.into();
        assert!(serde_json::from_value::<MediaDescriptor>(wire).is_err());
    }
    assert!(audio.clone().with_audio_duration_ms(0).is_err());
    assert!(audio.with_image_dimensions(1, 1).is_err());
    assert!(image.with_audio_duration_ms(1).is_err());
}

#[test]
fn image_references_bind_metadata_at_construction_and_share_it_with_descriptors() {
    let id = MediaId::new("a".repeat(64)).unwrap();
    for (mime, bytes, width, height) in [
        ("image/bmp", 1, 1, 1),
        ("image/png", 0, 1, 1),
        ("image/jpeg", MAXIMUM_IMAGE_DESCRIPTOR_BYTES + 1, 1, 1),
        ("image/gif", 1, 0, 1),
        ("image/webp", 1, 1, MAXIMUM_IMAGE_DIMENSION + 1),
        ("image/webp", 1, 10_000, 10_001),
    ] {
        assert!(MediaRef::new(id.clone(), mime, bytes, width, height).is_err());
        let wire = serde_json::json!({"id": id, "mime":mime, "bytes":bytes, "width":width, "height":height});
        assert!(serde_json::from_value::<MediaRef>(wire).is_err());
    }
    for mime in ["image/png", "image/webp", "image/jpeg", "image/gif"] {
        let image = MediaRef::new(id.clone(), mime, 128, 2, 3).unwrap();
        let descriptor = image.descriptor();
        assert_eq!(descriptor.dimensions(), Some((2, 3)));
        assert_eq!(descriptor.byte_len(), image.bytes());
        assert!(std::ptr::eq(image.id().as_str(), descriptor.sha256()));
        assert!(std::ptr::eq(image.mime(), descriptor.mime_type()));
        let expected = serde_json::json!({"id": id, "mime":mime, "bytes":128,"width":2,"height":3});
        assert_eq!(serde_json::to_value(&image).unwrap(), expected);
        assert_eq!(serde_json::from_value::<MediaRef>(expected).unwrap(), image);
    }
}

#[test]
fn durable_media_descriptors_require_canonical_lowercase_mime_types() {
    let descriptor = format!(
        r#"{{"kind":"image","mime_type":"image/PNG","byte_len":1,"sha256":"{}","width":null,"height":null,"duration_ms":null}}"#,
        "a".repeat(64)
    );

    assert!(serde_json::from_str::<rsi_media_protocol::MediaDescriptor>(&descriptor).is_err());
}

#[test]
fn durable_media_identity_and_reference_revalidate_constructor_invariants() {
    assert!(serde_json::from_str::<MediaId>(r#""short""#).is_err());
    assert!(serde_json::from_str::<MediaId>(&format!(r#""{}""#, "A".repeat(64))).is_err());

    let invalid_reference = format!(
        r#"{{"id":"{}","mime":"image/jpeg","bytes":0,"width":0,"height":0}}"#,
        "a".repeat(64)
    );
    assert!(serde_json::from_str::<MediaRef>(&invalid_reference).is_err());
}

#[test]
fn durable_media_reference_uses_the_same_image_body_bound_as_descriptors() {
    let oversized = format!(
        r#"{{"id":"{}","mime":"image/png","bytes":{},"width":1,"height":1}}"#,
        "a".repeat(64),
        MAXIMUM_IMAGE_DESCRIPTOR_BYTES + 1
    );
    assert!(serde_json::from_str::<MediaRef>(&oversized).is_err());
}

#[test]
fn durable_media_reference_enforces_each_dimension_bound() {
    let oversized = format!(
        r#"{{"id":"{}","mime":"image/png","bytes":1,"width":{},"height":1}}"#,
        "a".repeat(64),
        MAXIMUM_IMAGE_DIMENSION + 1
    );
    assert!(serde_json::from_str::<MediaRef>(&oversized).is_err());
}
#[test]
fn occurrence_metadata_preserves_publisher_names_and_bounds_source_dimensions() {
    use rsi_media_protocol::ImagePresentation;
    use serde_json::{from_value, json, to_value};
    let name = "界".repeat(255);
    let wire = json!({"name": name, "original_dimensions": {"width": 8012, "height": 5100}});
    assert_eq!(
        to_value(from_value::<ImagePresentation>(wire.clone()).unwrap()).unwrap(),
        wire
    );
    let longest = "😀".repeat(127) + "a";
    assert_eq!(
        from_value::<ImagePresentation>(json!({"name":longest}))
            .unwrap()
            .name(),
        Some(longest.as_str())
    );
    for invalid in [
        json!({"name":"bad\u{7f}file"}),
        json!({"name":"folder\\image.jpg"}),
        json!({"name":"界".repeat(256)}),
        json!({"name":"folder/image.jpg"}),
        json!({"name":"😀".repeat(128)}),
        json!({"original_dimensions":{"width":0,"height":14}}),
    ] {
        assert!(from_value::<ImagePresentation>(invalid).is_err());
    }
}

#[test]
fn typed_sha256_identity_matches_only_the_exact_digest() {
    let digest = [0xbb; 32];
    let id = MediaId::from_sha256(digest);
    assert_eq!(id.as_str(), "bb".repeat(32));
    assert!(id.matches_sha256(digest));
    let mut different = digest;
    different[31] ^= 1;
    assert!(!id.matches_sha256(different));
    assert_eq!(MediaId::new(id.as_str()).unwrap(), id);
    assert!(MediaId::new(id.as_str().to_uppercase()).is_err());
}
