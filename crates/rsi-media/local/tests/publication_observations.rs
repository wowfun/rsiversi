// The observations cover a complete upload, including its blocking worker.
#![cfg(all(feature = "parity-counters", any(unix, windows)))]

use rsi_counters::{
    Category::{Budgets, Counting, Hashing, Locking, Verification},
    snapshot,
};
use rsi_media_local::{LocalAttachmentReader, LocalAttachmentWriter};
use rsi_media_protocol::{
    FilePublish as _, FilePublishOptions, FileRead as _, FileRef, MediaError,
};

#[tokio::test]
async fn buffered_publication_verifies_existing_bytes_without_hashing_them_twice() {
    let dir = tempfile::tempdir().unwrap();
    snapshot(true);
    let writer = LocalAttachmentWriter::open(dir.path().to_owned())
        .await
        .unwrap();
    let opened = snapshot(true);
    assert_eq!(opened[Locking as usize], 2);

    let options = FilePublishOptions::new("first.txt").unwrap();
    assert_eq!(snapshot(true)[Verification as usize], 1);
    let data = vec![91; 512 * 1024];
    let first = writer.publish_bytes(options.clone(), &data).await.unwrap();
    let fresh = snapshot(true);
    assert_eq!(fresh[Locking as usize], 2);
    assert_eq!(fresh[Hashing as usize], 1);
    assert_eq!(fresh[Counting as usize], 1);

    for name in ["first.txt", "alias.txt"] {
        let upload = FilePublishOptions::new(name).unwrap();
        snapshot(true);
        let file = writer.publish_bytes(upload, &data).await.unwrap();
        let reused = snapshot(true);
        assert_eq!(file.id(), first.id());
        assert_eq!(reused[Hashing as usize], 1);
        assert_eq!(
            reused[Locking as usize],
            if name == "first.txt" { 0 } else { 2 }
        );
        assert_eq!(reused[Counting as usize], u64::from(name != "first.txt"));
        assert!(reused[Verification as usize] > 0);
    }

    let reader = LocalAttachmentReader::open(dir.path().to_owned())
        .await
        .unwrap();
    snapshot(true);
    reader.verify(&first).await.unwrap();
    let verified = snapshot(true);
    assert_eq!(verified[Hashing as usize], 1);
    assert_eq!(verified[Verification as usize], 1);

    // A stream that outgrew the buffer must hash the stored object on a retry.
    let mut large = data;
    large.push(1);
    let reference = writer.publish_bytes(options.clone(), &large).await.unwrap();
    snapshot(true);
    let replay = writer.publish_bytes(options.clone(), &large).await.unwrap();
    let staged = snapshot(true);
    assert_eq!(replay, reference);
    assert_eq!(staged[Hashing as usize], 2);
    assert_eq!(staged[Locking as usize], 0);
    assert_eq!(staged[Counting as usize], 0);

    let mut started = writer
        .begin_publish(options.clone(), Some(3))
        .await
        .unwrap();
    snapshot(true);
    started.write_chunk(b"abc").await.unwrap();
    assert_eq!(snapshot(true)[Budgets as usize], 1);
    assert!(matches!(
        started.write_chunk(b"d").await,
        Err(MediaError::InvalidInput(_))
    ));
    assert_eq!(snapshot(true)[Budgets as usize], 1);

    let named = FileRef::from_upload(first.id().clone(), options, 3).unwrap();
    let completed = snapshot(true);
    assert_eq!(named.name(), "first.txt");
    assert_eq!(completed[Verification as usize], 0);
    assert_eq!(completed[Budgets as usize], 1);
}
