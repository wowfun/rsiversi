use super::*;
use rsi_ssh_protocol::rpc::Failure;
use rsi_ssh_transport::{Incoming, RequestKind};
use std::time::Duration;
use tokio::time::Instant;

struct PublicationOwner(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for PublicationOwner {
    fn drop(&mut self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[tokio::test]
async fn an_unconsumed_retained_reply_releases_its_owner() {
    let drops = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let owner = PublicationOwner(drops.clone());
    let receive = retained_reply(async move { Ok(owner) });
    tokio::time::timeout(Duration::from_secs(5), async {
        while receive.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 0);
    drop(receive);
    assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_abandoned_waiter_releases_a_later_retained_result() {
    let drops = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let owner = PublicationOwner(drops.clone());
    let completed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let finished = completed.clone();
    let (finish, work) = tokio::sync::oneshot::channel();
    let receive = retained_reply(async move {
        work.await.unwrap();
        finished.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(owner)
    });
    drop(receive);
    finish.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while drops.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(completed.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 1);
}

fn pair() -> (ProcessConnection, Connection, Incoming) {
    let (left, right) = tokio::io::duplex(1024);
    let (lr, lw) = tokio::io::split(left);
    let (rr, rw) = tokio::io::split(right);
    let (client, _) = Connection::start(lr, lw, Role::Client, 37).unwrap();
    let (helper, incoming) = Connection::start(rr, rw, Role::Helper, 37).unwrap();
    (ProcessConnection::new(client).unwrap(), helper, incoming)
}

#[cfg(unix)]
#[tokio::test]
async fn remote_presence_rejects_an_incomplete_reply() {
    use rsi_files_protocol::{
        Files, FilesBinding, FilesCaller, FilesError, PresenceQuery, RelativePath,
    };
    let (client, helper, mut incoming) = pair();
    let files = RemoteFiles::new(client.clone());
    let binding =
        FilesBinding::new(FilesCaller::default(), "session", "", "/target".into()).unwrap();
    let query = PresenceQuery::try_from(vec![RelativePath::new(b"proof").unwrap()]).unwrap();
    let replying = async {
        let request = incoming.next().await.unwrap();
        let Request::FilesPresence { workspace, query } =
            serde_json::from_slice(request.payload()).unwrap()
        else {
            panic!("one presence request")
        };
        assert_eq!(workspace, "/target");
        assert_eq!(query.paths()[0].as_bytes(), b"proof");
        request
            .reply(serde_json::to_vec(&Reply::FilesPresence { items: vec![] }).unwrap())
            .unwrap();
    };
    let (result, ()) = tokio::join!(
        files.presence(binding, query, tokio_util::sync::CancellationToken::new()),
        replying
    );
    assert_eq!(result, Err(FilesError::OutcomeUnknown));
    assert!(client.transport.is_closed());
    helper.close();
}

#[tokio::test]
async fn all_candidate_directories_use_one_rpc_and_incomplete_or_foreign_replies_close_it() {
    let expected: Vec<_> = (0..rsi_execution::MAXIMUM_DIRECTORY_CANDIDATES)
        .map(|i| format!("/folder/{i}"))
        .collect();
    let valid: Vec<_> = expected.iter().cloned().map(Some).collect();
    let mut foreign = valid.clone();
    foreign[1] = Some(r"C:\foreign".into());
    for paths in [vec![], foreign, valid.clone()] {
        let (client, helper, mut incoming) = pair();
        let accepted = paths == valid;
        let sending = async {
            let request = incoming.next().await.unwrap();
            let Request::Canonicalize { paths: candidates } =
                serde_json::from_slice(request.payload()).unwrap()
            else {
                panic!("expected one directory lookup")
            };
            assert_eq!(candidates, expected);
            request
                .reply(serde_json::to_vec(&Reply::Directories { paths }).unwrap())
                .unwrap();
        };
        let (response, ()) =
            tokio::join!(client.canonicalize_directories(expected.clone()), sending);
        if accepted {
            assert_eq!(response.unwrap(), valid);
        } else {
            assert!(matches!(response, Err(ProcessError::OutcomeUnknown)));
        }
        assert_eq!(client.transport.is_closed(), !accepted);
        helper.close();
    }
}

#[tokio::test]
async fn finite_file_read_uses_one_rpc_without_open_or_release_and_rejects_bad_replies() {
    use rsi_files_protocol::{
        FileKind, FilePage, Files, FilesError, PathPage, PathRead, ReadPage, ReadPath,
    };
    for malformed in [false, true] {
        let (client, helper, mut incoming) = pair();
        let files = RemoteFiles::new(client.clone());
        let replying = tokio::spawn(async move {
            let incoming_request = incoming.next().await.unwrap();
            let Request::FilesReadPath { request } =
                serde_json::from_slice(incoming_request.payload()).unwrap()
            else {
                panic!("one finite request")
            };
            assert_eq!(request.cwd(), std::path::Path::new("/target/cwd"));
            assert_eq!(request.path().as_bytes(), b"../proof");
            incoming_request
                .reply(
                    serde_json::to_vec(&Reply::PathPage {
                        page: PathPage {
                            path: ReadPath::new(b"/target/proof").unwrap(),
                            page: ReadPage::File(FilePage {
                                offset: 0,
                                total: 2,
                                bytes: if malformed { b"a".as_slice() } else { b"ab" }.into(),
                            }),
                        },
                    })
                    .unwrap(),
                )
                .unwrap();
            incoming
        });
        let request = PathRead::new(
            "/target/cwd".into(),
            ReadPath::new(b"../proof").unwrap(),
            FileKind::File,
            0,
            2,
        )
        .unwrap();
        let result = files
            .read_path(request, tokio_util::sync::CancellationToken::new())
            .await;
        let mut incoming = replying.await.unwrap();
        if malformed {
            assert!(matches!(result, Err(FilesError::OutcomeUnknown)));
            assert!(client.transport.is_closed());
        } else {
            let ReadPage::File(page) = result.unwrap().page else {
                panic!("file")
            };
            assert_eq!(page.bytes.as_ref(), b"ab");
            drop(files);
            assert!(
                tokio::time::timeout(Duration::from_millis(20), incoming.next())
                    .await
                    .is_err(),
                "finite reads do not send cleanup RPCs"
            );
        }
        helper.close();
        client.transport.close();
    }
}
#[cfg(unix)]
#[tokio::test]
async fn closed_files_transport_reports_retirement_instead_of_token_loss() {
    use rsi_files_protocol::{
        FileKind, FileToken, Files, FilesBinding, FilesCaller, FilesError, OpenedFile, RelativePath,
    };
    let (client, helper, mut incoming) = pair();
    let files = RemoteFiles::new(client.clone());
    let root = tempfile::tempdir().unwrap();
    let binding = FilesBinding::new(
        FilesCaller::default(),
        "subject",
        "revision",
        root.path().canonicalize().unwrap(),
    )
    .unwrap();
    let opened = OpenedFile {
        version: None,
        token: FileToken::from(1),
        path: RelativePath::new(b"object").unwrap(),
        kind: FileKind::File,
        executable: false,
        length: 1,
    };
    let replying = tokio::spawn({
        let opened = opened.clone();
        async move {
            incoming
                .next()
                .await
                .unwrap()
                .reply(serde_json::to_vec(&Reply::FilesOpened { handle: 1, opened }).unwrap())
                .unwrap();
        }
    });
    assert_eq!(
        files
            .open(
                binding.clone(),
                opened.path.clone(),
                opened.kind,
                tokio_util::sync::CancellationToken::new()
            )
            .await
            .unwrap(),
        opened
    );
    replying.await.unwrap();
    assert_eq!(
        files.describe(&binding, &FileToken::from(2)),
        Err(FilesError::Unavailable)
    );
    client.transport.close();
    assert_eq!(
        files.describe(&binding, &opened.token),
        Err(FilesError::Cancelled)
    );
    assert_eq!(
        files
            .read(
                binding.clone(),
                opened.token,
                0,
                1,
                tokio_util::sync::CancellationToken::new()
            )
            .await,
        Err(FilesError::Cancelled)
    );
    assert_eq!(
        files
            .list(
                binding,
                opened.token,
                0,
                1,
                tokio_util::sync::CancellationToken::new()
            )
            .await,
        Err(FilesError::Cancelled)
    );
    helper.close();
}

#[tokio::test(start_paused = true)]
async fn termination_capacity_backs_off_then_stops_after_acknowledgement() {
    let (client, helper, mut incoming) = pair();
    let replying = tokio::spawn(async move {
        let mut times = Vec::new();
        for index in 0..9 {
            let request = incoming.next().await.unwrap();
            assert_eq!(
                request.kind(),
                RequestKind::Control(Control::Terminate { process: 42 })
            );
            times.push(Instant::now());
            request
                .reply(
                    serde_json::to_vec(&if index < 8 {
                        Reply::Failed {
                            failure: Failure::Capacity,
                        }
                    } else {
                        Reply::Done
                    })
                    .unwrap(),
                )
                .unwrap();
        }
        times
    });
    client.cleanup_terminate(42).await.unwrap();
    let times = replying.await.unwrap();
    for (pair, delay) in times.windows(2).zip([1, 2, 4, 8, 16, 32, 64, 100]) {
        let actual = pair[1] - pair[0];
        assert!(
            actual >= Duration::from_millis(delay) && actual <= Duration::from_millis(delay + 1),
            "expected {delay} ms capacity backoff, got {actual:?}"
        );
    }
    assert!(!client.is_closed());
    client.transport.close();
    helper.close();
}

#[tokio::test(start_paused = true)]
async fn termination_saturation_keeps_the_original_deadline_and_retires_epoch() {
    let (client, helper, mut incoming) = pair();
    let replying = tokio::spawn(async move {
        let mut requests = 0;
        while let Some(request) = incoming.next().await {
            requests += 1;
            if request
                .reply(
                    serde_json::to_vec(&Reply::Failed {
                        failure: Failure::Capacity,
                    })
                    .unwrap(),
                )
                .is_err()
            {
                break;
            }
        }
        requests
    });
    let started = Instant::now();
    assert!(matches!(
        client.cleanup_terminate(42).await,
        Err(ProcessError::OutcomeUnknown)
    ));
    assert_eq!(started.elapsed(), Duration::from_secs(30));
    assert!(client.is_closed());
    let requests = replying.await.unwrap();
    eprintln!("termination saturation: {requests} requests in 30 virtual seconds");
    assert!(
        requests <= 310,
        "capacity pressure must not busy-poll: {requests}"
    );
    helper.close();
}

#[tokio::test]
async fn lossless_reads_split_the_final_frame_without_consuming_the_next_prefix() {
    let (client, helper, _incoming) = pair();
    let id = StreamId::new(5, 1).unwrap();
    let mut sender = helper.open_sender(id).unwrap();
    let output = output::Lossless::new(client.transport.open_receiver(id).unwrap(), client);
    sender.send(vec![0, 1, 0, 255], false).await.unwrap();
    sender.send(vec![0, 2, 3, 4], true).await.unwrap();
    assert!(matches!(
        output.read(0).await,
        Err(ProcessError::InvalidInput(_))
    ));
    for (maximum, expected, eof) in [
        (1, &[1][..], false),
        (8, &[0, 255], false),
        (2, &[2, 3], false),
        (1, &[4], true),
        (4, &[], true),
    ] {
        let page = output.read(maximum).await.unwrap();
        assert_eq!(page.bytes, expected);
        assert_eq!(page.eof, eof);
    }
}

#[tokio::test]
async fn lossless_end_distinguishes_clean_eof_stream_error_and_protocol_failure() {
    for (packet, eof) in [
        (vec![0], true),
        (vec![1], true),
        (vec![1, 0], true),
        (vec![0], false),
    ] {
        let (client, helper, _incoming) = pair();
        let id = StreamId::new(4, 2).unwrap();
        let mut sender = helper.open_sender(id).unwrap();
        let output =
            output::Lossless::new(client.transport.open_receiver(id).unwrap(), client.clone());
        sender.send(packet.clone(), eof).await.unwrap();
        for _ in 0..2 {
            let read = output.read(16).await;
            match (packet.as_slice(), eof) {
                ([0], true) => assert!(read.is_ok_and(|page| page.bytes.is_empty() && page.eof)),
                ([1], true) => assert!(matches!(read, Err(ProcessError::Io(_)))),
                _ => assert_eq!(read, Err(ProcessError::OutcomeUnknown)),
            }
        }
        assert_eq!(client.is_closed(), !eof || packet.len() != 1);
    }
}

#[tokio::test]
async fn captured_remote_gaps_and_wrapping_reads_have_absolute_offsets() {
    use rsi_process::ProcessOutput;
    let (client, helper, _incoming) = pair();
    let id = StreamId::new(1, 1).unwrap();
    let mut sender = helper.open_sender(id).unwrap();
    let tail = output::Tail::spawn(client.transport.open_receiver(id).unwrap(), 7, client);
    for (offset, bytes, eof) in [
        (0, &b"ab"[..], false),
        (7, &b"cdefg"[..], false),
        (12, &b"hijk"[..], true),
    ] {
        sender
            .send(
                rsi_ssh_protocol::rpc::encode_tail(offset, bytes).unwrap(),
                eof,
            )
            .await
            .unwrap();
    }
    tail.finished().await.unwrap();
    let read = tail.read_from(1).unwrap();
    assert_eq!(read.bytes, b"efghijk");
    assert_eq!(
        (read.oldest_offset, read.next_offset, read.lossy),
        (9, 16, true)
    );
    assert_eq!(tail.read_from(12).unwrap().bytes, b"hijk");
    let peek = tail.peek_tail(5).unwrap();
    assert_eq!(peek.bytes, b"ghijk");
    assert_eq!(
        (peek.oldest_offset, peek.next_offset, peek.lossy),
        (11, 16, true)
    );
    assert!(tail.read_from(17).is_err());
}

#[tokio::test]
async fn invalid_capture_offset_retires_the_connection() {
    use rsi_process::ProcessOutput;
    for bad_offset in [3, u64::MAX] {
        let (client, helper, _incoming) = pair();
        let id = StreamId::new(1, 1).unwrap();
        let mut sender = helper.open_sender(id).unwrap();
        let tail = output::Tail::spawn(
            client.transport.open_receiver(id).unwrap(),
            7,
            client.clone(),
        );
        sender
            .send(rsi_ssh_protocol::rpc::encode_tail(2, b"ab").unwrap(), false)
            .await
            .unwrap();
        let mut packet = bad_offset.to_be_bytes().to_vec();
        packet.push(42);
        sender.send(packet, true).await.unwrap();
        assert_eq!(tail.finished().await, Err(ProcessError::OutcomeUnknown));
        assert_eq!(tail.read_from(0), Err(ProcessError::OutcomeUnknown));
        assert!(client.is_closed());
    }
}
