use rsi_api_protocol::{ApiError, ByteAccumulator, ByteBudget, OperationId};
use serde::Serialize;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn finite_conversion_preserves_reservation_and_measured_delivery_lifetimes() {
    use rsi_api_protocol::{ApiResponseCapacity, FiniteResponseCapacity};
    let budget = ByteBudget::new(16).unwrap();
    let capacity = ApiResponseCapacity::Finite(budget.reserve(16).unwrap().into())
        .into_finite()
        .unwrap();
    assert_eq!(budget.used(), 16);
    let bytes = capacity.encode(&true).unwrap();
    let copy = bytes.clone();
    drop(bytes);
    assert!(budget.used() > 0);
    drop(copy);
    assert_eq!(budget.used(), 0);
    let measured = ApiResponseCapacity::Finite(FiniteResponseCapacity::Measured {
        budget: budget.clone(),
        maximum: 16,
    })
    .into_finite()
    .unwrap();
    assert_eq!(budget.used(), 0);
    let bytes = measured.encode(&true).unwrap();
    assert_eq!(budget.used(), 4);
    drop(bytes);
    assert!(matches!(
        ApiResponseCapacity::Subscription {
            budget: budget.clone(),
            maximum: 16
        }
        .into_finite(),
        Err(ApiError::Backend(_))
    ));
    assert_eq!(budget.used(), 0);
}

#[test]
fn attached_count_admission_survives_last_transport_slice() {
    let budget = ByteBudget::new(8).unwrap();
    let guard = std::sync::Arc::new(());
    let weak = std::sync::Arc::downgrade(&guard);
    let bytes = budget.copy(b"payload").unwrap().with_retention(guard);
    let wire = bytes.slice(1..4).unwrap().into_bytes();
    drop(bytes);
    assert!(weak.upgrade().is_some());
    assert_eq!(budget.used(), 7);
    assert_eq!(wire.as_ref(), b"ayl");
    drop(wire);
    assert!(weak.upgrade().is_none());
    assert_eq!(budget.used(), 0);
}

#[test]
fn empty_slice_does_not_retain_admission_but_sibling_payload_does() {
    let budget = ByteBudget::new(8).unwrap();
    let guard = std::sync::Arc::new(());
    let weak = std::sync::Arc::downgrade(&guard);
    let bytes = budget.copy(b"payload").unwrap().with_retention(guard);
    let sibling = bytes.clone();
    let empty = bytes.slice(3..3).unwrap();
    drop(bytes);
    assert!(weak.upgrade().is_some());
    assert_eq!(budget.used(), 7);
    drop(sibling);
    assert!(weak.upgrade().is_none());
    assert_eq!(budget.used(), 0);
    assert!(empty.is_empty());
}

#[test]
fn growing_payloads_share_receiving_capacity_and_transfer_last_slice_ownership() {
    let receiving = ByteBudget::new(7).unwrap();
    let retained = ByteBudget::new(7).unwrap();
    let mut first = ByteAccumulator::new(&receiving, 40).unwrap();
    let mut second = ByteAccumulator::new(&receiving, 40).unwrap();
    assert_eq!(receiving.used(), 0);
    first.append(b"ab").unwrap();
    second.append(b"xyz").unwrap();
    assert_eq!(receiving.used(), 6);
    // Doubling the first allocation would not fit, but its exact next byte does.
    first.append(b"c").unwrap();
    assert_eq!(receiving.used(), 7);
    assert_eq!(first.append(b"d").unwrap_err(), ApiError::Capacity);
    assert_eq!(receiving.used(), 7);
    let bytes = first.finish_into(&retained).unwrap();
    assert_eq!(
        bytes.as_bytes(),
        b"abc",
        "rejected append never copied input"
    );
    let slice = bytes.slice(1..2).unwrap();
    drop(bytes);
    assert_eq!(retained.used(), 3);
    second.append(b"w").unwrap();
    let bytes = second.finish_into(&retained).unwrap();
    assert_eq!(bytes.as_bytes(), b"xyzw");
    assert_eq!(receiving.used(), 0);
    assert_eq!(retained.used(), 7);
    drop(slice);
    drop(bytes);
    assert_eq!(retained.used(), 0);
}

#[test]
fn growing_payload_bounds_and_failed_transfer_release_only_their_owners() {
    let receiving = ByteBudget::new(8).unwrap();
    let retained = ByteBudget::new(4).unwrap();
    let held = retained.copy(b"old").unwrap();
    let mut incoming = ByteAccumulator::new(&receiving, 3).unwrap();
    incoming.append(b"ab").unwrap();
    assert!(matches!(incoming.append(b"cd"), Err(ApiError::Invalid(_))));
    assert_eq!(receiving.used(), 2);
    assert_eq!(
        incoming.finish_into(&retained).unwrap_err(),
        ApiError::Capacity
    );
    assert_eq!(receiving.used(), 0);
    assert_eq!(retained.used(), 3);
    assert_eq!(held.as_bytes(), b"old");
    drop(held);
    let mut incoming = ByteAccumulator::new(&receiving, 8).unwrap();
    incoming.append(b"partial").unwrap();
    drop(incoming);
    assert_eq!(receiving.used(), 0);
    assert_eq!(retained.used(), 0);
}

#[test]
fn native_allocations_transfer_without_copy_and_keep_unused_capacity() {
    let budget = ByteBudget::new(16).unwrap();
    let reservation = budget.reserve(16).unwrap();
    let mut source = Vec::with_capacity(16);
    source.extend_from_slice(b"private");
    let pointer = source.as_ptr();
    let retained = reservation.retain_vec(source).unwrap();
    assert_eq!(retained.as_bytes().as_ptr(), pointer);
    let slice = retained.into_bytes().slice(1..2);
    assert_eq!(budget.used(), 16);
    assert!(budget.reserve(1).is_err());
    drop(slice);
    assert_eq!(budget.used(), 0);
    let reservation = budget.reserve(1).unwrap();
    assert!(reservation.retain_vec(Vec::with_capacity(2)).is_err());
    assert_eq!(budget.used(), 0);
}

#[test]
fn sharing_a_cached_vector_charges_its_capacity_only_to_each_reader() {
    use std::sync::Arc;
    let mut source = Vec::with_capacity(16);
    source.extend_from_slice(b"hello");
    let source = Arc::new(source);
    let budget = ByteBudget::new(32).unwrap();
    assert!(
        budget
            .reserve(5)
            .unwrap()
            .retain_shared_vec(source.clone())
            .is_err()
    );
    let reader = budget
        .reserve(32)
        .unwrap()
        .retain_shared_vec(source.clone())
        .unwrap();
    assert_eq!(source.as_ptr(), reader.as_bytes().as_ptr());
    assert_eq!(reader.allocation_weight(), 16);
    let slice = reader.into_bytes().slice(0..1);
    assert_eq!(budget.used(), 16);
    drop(slice);
    assert_eq!(budget.used(), 0);
    assert_eq!(Arc::strong_count(&source), 1);
}

#[test]
fn slices_and_clones_retain_the_original_allocation_until_its_last_owner_drops() {
    let budget = ByteBudget::new(8).unwrap();
    let bytes = budget.copy(b"private!").unwrap();
    let slice = bytes.slice(2..4).unwrap();
    let clone = slice.clone();
    assert_eq!(slice.as_bytes(), b"iv");
    assert!(!format!("{bytes:?}").contains("private"));
    drop(bytes);
    drop(slice);
    assert_eq!(budget.used(), 8);
    assert!(matches!(budget.copy(b"x"), Err(ApiError::Capacity)));
    drop(clone);
    assert_eq!(budget.used(), 0);
    assert_eq!(budget.copy(b"next").unwrap().as_bytes(), b"next");
    assert_eq!(budget.used(), 0);
}

#[test]
fn reservation_failure_and_invalid_ranges_release_exactly_their_own_bytes() {
    let budget = ByteBudget::new(8).unwrap();
    let mut reserved = budget.reserve(8).unwrap();
    assert!(budget.reserve(1).is_err());
    assert!(reserved.shrink(9).is_err());
    assert_eq!(budget.used(), 8);
    reserved.shrink(3).unwrap();
    assert_eq!(budget.used(), 3);
    assert!(reserved.copy(b"oversize").is_err());
    assert_eq!(budget.used(), 0);
    let bytes = budget.copy(b"abc").unwrap();
    for (start, end) in [(4, 5), (2, 1), (0, usize::MAX)] {
        let range = start..end;
        assert!(bytes.slice(range).is_err());
    }
    assert_eq!(budget.used(), 3);
    drop(bytes);
    assert_eq!(budget.used(), 0);
}

struct ChangingValue(AtomicUsize);
impl Serialize for ChangingValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            "a"
        } else {
            "grows between count and encoding"
        })
    }
}

#[test]
fn frame_charge_includes_the_tag_and_survives_the_stack_buffer_boundary() {
    for prefix in [&[][..], &[0xa5], &[0, 0xff, 3]] {
        for len in [0, 4093, 4094, 4095, 4096, 8195, 100_000] {
            let value = "x".repeat(len);
            let mut expected = prefix.to_vec();
            serde_json::to_writer(&mut expected, &value).unwrap();
            let size = expected.len();
            let pool = ByteBudget::new(size).unwrap();

            assert!(pool.encode_frame(prefix, &value, size - 1).is_err());
            let other = pool.reserve(1).unwrap();
            assert!(matches!(
                pool.encode_frame(prefix, &value, size),
                Err(ApiError::Capacity)
            ));
            assert_eq!(pool.used(), 1);
            drop(other);

            let (frame, reservation) = pool.encode_frame(prefix, &value, size).unwrap();
            assert_eq!(&*frame, expected);
            assert_eq!(pool.used(), size);
            drop((frame, reservation));
            assert_eq!(pool.used(), 0);
        }
    }
    let pool = ByteBudget::new(1024).unwrap();
    let value = ChangingValue(AtomicUsize::default());
    assert!(pool.encode_frame(b"tag", &value, 2).is_err());
    let (frame, _hold) = pool.encode_frame(b"tag", &value, 1024).unwrap();
    assert_eq!(value.0.load(Ordering::SeqCst), 1);
    assert_eq!(&*frame, br#"tag"a""#);
    assert_eq!(pool.used(), frame.len());
}

#[test]
fn encoding_is_single_pass_caps_working_capacity_and_preserves_exact_json_numbers() {
    let budget = ByteBudget::new(300).unwrap();
    let single_pass = ChangingValue(AtomicUsize::new(0));
    let single_encoded = budget.encode(&single_pass, 128).unwrap();
    assert_eq!(single_pass.0.load(Ordering::SeqCst), 1);
    assert_eq!(single_encoded.as_bytes(), br#""a""#);
    assert_eq!(budget.used(), single_encoded.allocation_weight());
    drop(single_encoded);
    assert_eq!(budget.used(), 0);

    let overflow_payload = "x".repeat(200);
    assert!(budget.encode(&overflow_payload, 128).is_err());
    assert_eq!(budget.used(), 0);

    // Non-power-of-two maximum (`300`, unlike 256/512 geometric growth) with many small elements:
    let many_small: Vec<u8> = (0..95).collect();
    let many_bytes = budget.encode(&many_small, 300).unwrap();
    assert_eq!(many_bytes.len(), 276);
    assert!(budget.used() <= 300);
    assert_eq!(budget.used(), many_bytes.allocation_weight());
    drop(many_bytes);
    assert_eq!(budget.used(), 0);

    let value: serde_json::Value = serde_json::from_str(
        r#"{"large":18446744073709551615,"exact":123456789012345678901234567890}"#,
    )
    .unwrap();
    let bytes = budget.encode(&value, 128).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(bytes.as_bytes()).unwrap(),
        value
    );
    assert_eq!(budget.used(), bytes.allocation_weight());
    assert!(budget.encode(&"too large", 2).is_err());
    assert_eq!(budget.used(), bytes.allocation_weight());
    drop(bytes);
    assert_eq!(budget.used(), 0);
}

#[test]
fn json_admission_preserves_order_across_spills_and_releases_failed_encodings() {
    let pool = ByteBudget::default();
    for size in [4093, 4094, 4095, 8190, 100_000] {
        let text = "x".repeat(size);
        let fields = [text.as_str(), "a\nb", text.as_str(), "\"", "last"];
        let expected = serde_json::to_vec(&fields).unwrap();
        let limit = expected.len();
        for reserved in [false, true] {
            let encode = |max| {
                if reserved {
                    pool.reserve(max).unwrap().encode(&fields)
                } else {
                    pool.encode(&fields, max)
                }
            };
            assert!(matches!(encode(limit - 1), Err(ApiError::Invalid(_))));
            assert_eq!(pool.used(), 0);
            let bytes = encode(limit).unwrap();
            assert_eq!(bytes.as_bytes(), expected);
            assert_eq!(pool.used(), limit);
        }
        assert_eq!(pool.used(), 0);
    }
}

#[test]
fn busy_json_output_groups_small_writes_when_only_exact_growth_fits() {
    use serde::ser::SerializeSeq;
    use std::cell::Cell;

    const N: usize = 10_000;
    struct Fragments<'a> {
        pool: &'a ByteBudget,
        growths: Cell<usize>,
    }
    impl Serialize for Fragments<'_> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut seq = serializer.serialize_seq(Some(N))?;
            let mut last = self.pool.used();
            for _ in 0..N {
                seq.serialize_element("\u{1}")?;
                let used = self.pool.used();
                if used != last {
                    self.growths.set(self.growths.get() + 1);
                    last = used;
                }
            }
            seq.end()
        }
    }
    let expected = serde_json::to_vec(&vec!["\u{1}"; N]).unwrap();
    let pool = ByteBudget::new(128 * 1024).unwrap();
    let other = pool.reserve(pool.limit() - expected.len()).unwrap();
    let fragments = Fragments {
        pool: &pool,
        growths: Cell::new(0),
    };
    let encoded = pool.encode(&fragments, pool.limit()).unwrap();
    assert_eq!(encoded.as_bytes(), expected);
    assert!(fragments.growths.get() <= expected.len().div_ceil(4096));
    assert_eq!(pool.used(), pool.limit());
    drop(encoded);
    let one = pool.reserve(1).unwrap();
    assert_eq!(
        pool.encode(&fragments, pool.limit()).unwrap_err(),
        ApiError::Capacity
    );
    assert_eq!(pool.used(), other.bytes() + one.bytes());
}

#[test]
fn capacity_rejection_does_not_begin_a_second_serialization_pass() {
    let budget = ByteBudget::new(2).unwrap();
    let value = ChangingValue(AtomicUsize::new(0));
    assert_eq!(budget.encode(&value, 128).unwrap_err(), ApiError::Capacity);
    assert_eq!(value.0.load(Ordering::SeqCst), 1);
    assert_eq!(budget.used(), 0);
}

#[test]
fn operation_identity_is_closed_and_has_no_transport_or_build_identity() {
    let valid = OperationId::new("workspace", "list", 1).unwrap();
    assert_eq!(
        serde_json::from_value::<OperationId>(serde_json::to_value(&valid).unwrap()).unwrap(),
        valid
    );
    for value in [
        serde_json::json!({"domain":"session","name":"create","version":0}),
        serde_json::json!({"domain":"../session","name":"create","version":1}),
        serde_json::json!({"domain":"session","name":"CREATE","version":1}),
        serde_json::json!({"domain":"session","name":"create","version":1,"build":"foreign"}),
    ] {
        assert!(serde_json::from_value::<OperationId>(value).is_err());
    }
}

#[test]
fn receiving_and_splitting_keep_capacity_owned_through_transport_clones() {
    use std::io::Write as _;

    let budget = ByteBudget::new(12).unwrap();
    let mut all = budget.reserve(12).unwrap();
    let metadata = all.split(4).unwrap().encode(&true).unwrap();
    let mut receiver = all.receive();
    receiver.append(b"ab").unwrap();
    assert!(receiver.append(b"too large").is_err());
    assert!(receiver.write_all(b"too large").is_err());
    assert_eq!(receiver.write(b"c").unwrap(), 1);
    receiver.write_all(b"d").unwrap();
    assert_eq!(budget.used(), 12);
    let binary = receiver.finish().into_bytes();
    assert_eq!(binary.as_ref(), b"abcd");
    let slice = binary.slice(1..2);
    drop(metadata);
    drop(binary);
    assert_eq!(
        budget.used(),
        8,
        "short body retains its admitted allocation"
    );
    drop(slice);
    assert_eq!(budget.used(), 0);
}

#[test]
fn completed_receiver_transfers_compacted_capacity_until_last_transport_slice_drops() {
    let receiving = ByteBudget::new(1024).unwrap();
    let retained = ByteBudget::new(4).unwrap();
    let mut receiver = receiving.reserve(1024).unwrap().receive();
    receiver.append(b"data").unwrap();
    assert_eq!(receiving.used(), 1024);
    let bytes = receiver.finish_into(&retained).unwrap().into_bytes();
    assert_eq!(receiving.used(), 0);
    assert_eq!(retained.used(), 4);
    let next_receive = receiving.reserve(1024).unwrap();
    let slice = bytes.slice(1..2);
    drop(bytes);
    assert_eq!(slice.as_ref(), b"a");
    assert_eq!(retained.used(), 4);
    drop(slice);
    drop(next_receive);
    assert_eq!(retained.used(), 0);
    assert_eq!(receiving.used(), 0);
}

#[test]
fn failed_transfer_releases_source_but_preserves_existing_destination_owners() {
    let receiving = ByteBudget::new(8).unwrap();
    let retained = ByteBudget::new(4).unwrap();
    let previous = retained.copy(b"old").unwrap();
    let mut receiver = receiving.reserve(8).unwrap().receive();
    receiver.append(b"new").unwrap();
    assert_eq!(
        receiver.finish_into(&retained).unwrap_err(),
        ApiError::Capacity
    );
    assert_eq!(receiving.used(), 0);
    assert_eq!(retained.used(), 3);
    assert_eq!(previous.as_bytes(), b"old");
    drop(previous);
    assert_eq!(retained.used(), 0);

    let mut receiver = receiving.reserve(8).unwrap().receive();
    receiver.append(b"x").unwrap();
    // A shared destination cannot reuse the source lease before acquiring its own.
    assert_eq!(
        receiver.finish_into(&receiving).unwrap_err(),
        ApiError::Capacity
    );
    assert_eq!(receiving.used(), 0);
}

#[test]
fn pre_reserved_encoding_charges_actual_retained_capacity() {
    let budget = ByteBudget::new(128).unwrap();
    let reserved = budget.reserve(128).unwrap();
    let encoded = reserved.encode(&true).unwrap();
    assert_eq!(encoded.as_bytes(), b"true");
    assert_eq!(budget.used(), encoded.allocation_weight());
    assert_eq!(budget.used(), 4);
    drop(encoded);
    assert_eq!(budget.used(), 0);

    // Above the 4 KiB stack buffer, small geometric slack stays charged until dropped.
    let big = ByteBudget::new(8192).unwrap();
    let reserved = big.reserve(8192).unwrap();
    let payload = "x".repeat(5000);
    let encoded = reserved.encode(&payload).unwrap();
    assert_eq!(encoded.len(), 5002);
    assert_eq!(big.used(), encoded.allocation_weight());
    assert!(big.used() >= 5002 && big.used() <= 8192);
    drop(encoded);
    assert_eq!(big.used(), 0);
}

#[test]
fn deployment_generation_and_device_identities_reject_noncanonical_wire_values() {
    use rsi_api_protocol::{DeviceId, EndpointId, HostEpoch, LocalCompatibilityKey};
    let endpoint = EndpointId::from_bytes([0xab; 16]);
    let epoch = HostEpoch::from_bytes([0xcd; 16]);
    let device = DeviceId::from_bytes([0xef; 16]);
    assert_eq!(endpoint.as_str(), "ab".repeat(16));
    assert_eq!(epoch.as_str(), "cd".repeat(16));
    assert_eq!(device.as_str(), "ef".repeat(16));
    let local = LocalCompatibilityKey::from_bytes([0xab; 32]);
    assert_eq!(local.as_str(), "ab".repeat(32));
    assert!(serde_json::from_str::<EndpointId>(&serde_json::to_string(&local).unwrap()).is_err());
    for value in [
        "a".repeat(32),
        "A".repeat(64),
        "g".repeat(64),
        "0".repeat(65),
    ] {
        assert!(
            serde_json::from_value::<LocalCompatibilityKey>(serde_json::Value::String(value))
                .is_err()
        );
    }
    for value in ["", "a", &"A".repeat(32), &"g".repeat(32), &"0".repeat(33)] {
        let json = serde_json::to_string(value).unwrap();
        assert!(serde_json::from_str::<EndpointId>(&json).is_err());
        assert!(serde_json::from_str::<HostEpoch>(&json).is_err());
        assert!(serde_json::from_str::<DeviceId>(&json).is_err());
    }
}

#[test]
fn preallocation_admission_composes_and_survives_worker_split_and_sliced_capacity() {
    let pool = ByteBudget::new(32).unwrap();
    let first = std::sync::Arc::new(());
    let second = std::sync::Arc::new(());
    let weak_first = std::sync::Arc::downgrade(&first);
    let weak_second = std::sync::Arc::downgrade(&second);
    let mut reservation = pool
        .reserve(32)
        .unwrap()
        .with_retention(first)
        .with_retention(second);
    let worker = reservation.split(16).unwrap();
    drop(reservation);
    assert!(weak_first.upgrade().is_some());
    assert!(weak_second.upgrade().is_some());
    let mut bytes = Vec::with_capacity(16);
    bytes.extend_from_slice(b"body");
    let retained = worker.retain_vec(bytes).unwrap();
    let slice = retained.slice(1..2).unwrap();
    drop(retained);
    assert_eq!(slice.allocation_weight(), 16);
    assert_eq!(pool.used(), 16);
    assert!(weak_first.upgrade().is_some());
    drop(slice);
    assert!(weak_first.upgrade().is_none());
    assert!(weak_second.upgrade().is_none());
    assert_eq!(pool.used(), 0);
}

#[test]
fn deferred_admission_pins_its_owner_without_speculative_byte_credit() {
    let pool = ByteBudget::new(7).unwrap();
    let guard = std::sync::Arc::new(());
    let weak = std::sync::Arc::downgrade(&guard);
    let reading = pool.clone();
    let admission = rsi_api_protocol::ByteAdmission::new(move |length| {
        Ok(reading.reserve(length)?.with_retention(guard))
    });
    assert_eq!(pool.used(), 0);
    assert!(weak.upgrade().is_some());
    let bytes = admission.reserve(3).unwrap().copy(b"abc").unwrap();
    let slice = bytes.slice(1..2).unwrap();
    drop(bytes);
    assert_eq!(pool.used(), 3);
    assert!(weak.upgrade().is_some());
    drop(slice);
    assert_eq!(pool.used(), 0);
    assert!(weak.upgrade().is_none());
}

#[test]
fn deferred_admission_rejects_over_reservation_and_releases_its_owner() {
    let pool = ByteBudget::new(16).unwrap();
    let guard = std::sync::Arc::new(());
    let weak = std::sync::Arc::downgrade(&guard);
    let reading = pool.clone();
    let admission = rsi_api_protocol::ByteAdmission::new(move |length| {
        Ok(reading.reserve(length + 1)?.with_retention(guard))
    });
    assert!(matches!(admission.reserve(7), Err(ApiError::Invalid(_))));
    assert_eq!(pool.used(), 0);
    assert!(weak.upgrade().is_none());
}

#[test]
fn deferred_admission_rejects_an_under_reserved_allocator_as_invalid_input() {
    let admission = rsi_api_protocol::ByteAdmission::new(|_| ByteBudget::default().reserve(1));
    assert!(matches!(admission.reserve(2), Err(ApiError::Invalid(_))));
}

#[test]
fn deferred_allocator_failure_preserves_error_and_releases_only_its_owners() {
    for expected in [ApiError::Capacity, ApiError::ShuttingDown] {
        let pool = ByteBudget::new(8).unwrap();
        let held = pool.copy(b"old").unwrap();
        let guard = std::sync::Arc::new(());
        let weak = std::sync::Arc::downgrade(&guard);
        let reading = pool.clone();
        let error = expected.clone();
        let admission = rsi_api_protocol::ByteAdmission::new(move |length| {
            let _workspace = reading.reserve(length)?.with_retention(guard);
            Err(error)
        });
        assert!(weak.upgrade().is_some());
        assert_eq!(pool.used(), 3);
        assert_eq!(admission.reserve(4).unwrap_err(), expected);
        assert!(weak.upgrade().is_none());
        assert_eq!(pool.used(), 3);
        assert_eq!(held.as_bytes(), b"old");
        drop(held);
        assert_eq!(pool.used(), 0);
    }
}

#[test]
fn oversized_deferred_read_releases_authority_without_invoking_allocator() {
    for bytes in [rsi_api_protocol::MAXIMUM_API_BYTES + 1, usize::MAX] {
        let guard = std::sync::Arc::new(());
        let weak = std::sync::Arc::downgrade(&guard);
        let admission = rsi_api_protocol::ByteAdmission::new(move |_| {
            drop(guard);
            panic!("oversized read reached allocation authority")
        });
        assert!(matches!(
            admission.reserve(bytes),
            Err(ApiError::Invalid(_))
        ));
        assert!(weak.upgrade().is_none());
    }
}

#[test]
fn external_admission_is_exact_bounded_and_follows_split_transport_owners() {
    use rsi_api_protocol::{ByteAdmission, ByteReservation, MAXIMUM_API_BYTES};
    let guard = std::sync::Arc::new(());
    let weak = std::sync::Arc::downgrade(&guard);
    let admission = ByteAdmission::new(move |bytes| ByteReservation::from_retention(bytes, guard));
    let mut reservation = admission.reserve(7).unwrap();
    assert!(reservation.shrink(8).is_err());
    let sibling = reservation.split(3).unwrap().copy(b"abc").unwrap();
    let buffer = reservation.copy(b"defg").unwrap();
    assert_eq!(buffer.allocation_weight(), 4);
    let wire = buffer.slice(1..2).unwrap().into_bytes();
    drop(buffer);
    drop(sibling);
    assert!(weak.upgrade().is_some());
    assert_eq!(wire.as_ref(), b"e");
    drop(wire);
    assert!(weak.upgrade().is_none());
    let guard = std::sync::Arc::new(());
    let weak = std::sync::Arc::downgrade(&guard);
    assert!(matches!(
        ByteReservation::from_retention(MAXIMUM_API_BYTES + 1, guard),
        Err(ApiError::Invalid(_))
    ));
    assert!(
        weak.upgrade().is_none(),
        "failed length validation releases the external owner"
    );
}

#[test]
fn repeated_retention_attachment_drops_without_recursive_wrappers() {
    const CHILD: &str = "RSI_RETENTION_DROP_CASE";
    if let Ok(case) = std::env::var(CHILD) {
        let thread = std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn(move || {
                let budget = ByteBudget::new(1).unwrap();
                let guard = std::sync::Arc::new(());
                let weak = std::sync::Arc::downgrade(&guard);
                if case == "reservation" {
                    let mut reservation = budget.reserve(1).unwrap();
                    for _ in 0..8192 {
                        reservation = reservation.with_retention(guard.clone());
                    }
                    drop(reservation);
                } else {
                    let mut bytes = budget.copy(b"x").unwrap();
                    for _ in 0..8192 {
                        bytes = bytes.with_retention(guard.clone());
                    }
                    let wire = bytes.slice(..).unwrap().into_bytes();
                    drop(bytes);
                    assert_eq!(budget.used(), 1);
                    drop(wire);
                }
                assert_eq!(budget.used(), 0);
                drop(guard);
                assert!(weak.upgrade().is_none());
            })
            .unwrap();
        thread.join().unwrap();
        return;
    }
    for case in ["reservation", "bytes"] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "repeated_retention_attachment_drops_without_recursive_wrappers",
                "--nocapture",
            ])
            .env(CHILD, case)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{case}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn split_reservations_share_only_the_guards_captured_at_the_split() {
    use std::sync::Arc;
    let budget = ByteBudget::new(2).unwrap();
    let shared = Arc::new(());
    let late = Arc::new(());
    let mut reservation = budget
        .reserve(2)
        .unwrap()
        .with_retention(std::cell::Cell::new(shared.clone()));
    let sibling = reservation.split(1).unwrap();
    let wire = reservation
        .with_retention(late.clone())
        .copy(b"x")
        .unwrap()
        .into_bytes();
    assert_eq!(Arc::strong_count(&late), 2);
    drop(wire);
    assert_eq!(budget.used(), 1);
    assert_eq!(Arc::strong_count(&late), 1);
    assert_eq!(Arc::strong_count(&shared), 2);
    drop(sibling);
    assert_eq!(budget.used(), 0);
    assert_eq!(Arc::strong_count(&shared), 1);
}

#[test]
fn newly_attached_guards_do_not_follow_existing_siblings() {
    let budget = ByteBudget::new(1).unwrap();
    let original = budget.copy(b"x").unwrap();
    let sibling = original.clone();
    let guard = std::sync::Arc::new(());
    let weak = std::sync::Arc::downgrade(&guard);
    let attached = original.with_retention(guard);
    drop(attached);
    assert!(weak.upgrade().is_none());
    assert_eq!(budget.used(), 1);
    drop(sibling);
    assert_eq!(budget.used(), 0);
}

#[test]
fn compaction_requires_more_than_four_kib_and_one_quarter_of_the_payload() {
    for (len, spare, trimmed) in [
        (20, 4096, false),
        (20, 4097, true),
        (32_768, 8192, false),
        (32_768, 8193, true),
    ] {
        let budget = ByteBudget::new(len + spare).unwrap();
        let mut receiver = budget.reserve(len + spare).unwrap().receive();
        receiver.append(&vec![7; len]).unwrap();
        let bytes = receiver.finish_compact().unwrap();
        assert_eq!(bytes.len(), len);
        assert_eq!(budget.used(), if trimmed { len } else { len + spare });
        assert_eq!(bytes.allocation_weight(), budget.used());
    }
}

#[test]
fn accumulator_retries_only_after_room_returns_and_never_overflows_the_pool() {
    let budget = ByteBudget::new(5).unwrap();
    let hold = budget.reserve(2).unwrap();
    let mut accumulator = ByteAccumulator::new(&budget, 9).unwrap();
    accumulator.append(b"abc").unwrap();
    assert_eq!(budget.used(), 5);
    assert_eq!(accumulator.append(b"d").unwrap_err(), ApiError::Capacity);
    assert_eq!(budget.reserve(usize::MAX).unwrap_err(), ApiError::Capacity);
    assert_eq!(budget.used(), 5);
    drop(hold);
    accumulator.append(b"de").unwrap();
    assert_eq!(budget.used(), 5);
    assert_eq!(accumulator.append(b"f").unwrap_err(), ApiError::Capacity);
    let payload = accumulator.finish_compact().unwrap();
    assert_eq!(payload.as_bytes(), b"abcde");
    assert_eq!(budget.used(), 5);
    drop(payload);
    assert_eq!(budget.used(), 0);
}
