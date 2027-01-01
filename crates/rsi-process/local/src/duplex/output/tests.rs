use super::*;
use std::task::{Context, Waker};

fn with_saved_bytes() -> (Arc<Output<()>>, Writer<()>) {
    let (output, writer) = Output::new(8, Arc::new(()));
    output.queue().bytes.extend(b"saved");
    (output, writer)
}

#[tokio::test]
async fn aborted_unpolled_stdout_guard_preserves_buffer_then_publishes_error() {
    let (output, writer) = with_saved_bytes();
    let task = tokio::spawn(writer.drain(tokio::io::empty(), CancellationToken::new()));
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let read = output.read(8).await.unwrap();
    assert_eq!(read.bytes, b"saved");
    assert!(!read.eof);
    assert!(matches!(output.read(8).await, Err(ProcessError::Io(_))));
}

#[tokio::test]
async fn panicking_stdout_owner_reports_failure_but_clean_exit_publishes_eof() {
    let (output, writer) = with_saved_bytes();
    assert!(
        tokio::spawn(async move {
            let _writer = writer;
            panic!("injected stdout panic");
        })
        .await
        .unwrap_err()
        .is_panic()
    );
    assert!(!output.read(8).await.unwrap().eof);
    assert!(matches!(output.read(8).await, Err(ProcessError::Io(_))));
    let (clean, writer) = with_saved_bytes();
    writer
        .drain(tokio::io::empty(), CancellationToken::new())
        .await
        .unwrap();
    assert!(clean.read(8).await.unwrap().eof);
}

#[tokio::test]
async fn short_output_reserves_only_the_bytes_it_uses() {
    let (output, writer) = Output::new(1024 * 1024, Arc::new(()));
    assert_eq!(output.queue().bytes.capacity(), 0);
    writer
        .drain(&b"short"[..], CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.queue().bytes.capacity(), 5);
    assert_eq!(
        output.read(64).await.unwrap(),
        DuplexRead {
            bytes: b"short".to_vec(),
            eof: true
        }
    );
}

#[tokio::test]
async fn free_space_after_a_partial_read_accepts_exactly_the_next_prefix() {
    let (output, writer) = Output::new(7, Arc::new(()));
    let draining = writer.drain(&b"abcdefghijk"[..], CancellationToken::new());
    tokio::pin!(draining);
    let mut cx = Context::from_waker(Waker::noop());
    assert!(draining.as_mut().poll(&mut cx).is_pending());
    assert_eq!(output.queue().bytes.len(), 7);
    assert_eq!(output.read(3).await.unwrap().bytes, b"abc");
    assert!(draining.as_mut().poll(&mut cx).is_pending());
    assert_eq!(output.queue().bytes.len(), 7);
    assert_eq!(output.read(5).await.unwrap().bytes, b"defgh");
    draining.await.unwrap();
    assert_eq!(
        output.read(5).await.unwrap(),
        DuplexRead {
            bytes: b"ijk".to_vec(),
            eof: true
        }
    );
}

#[tokio::test]
async fn only_one_pending_reader_and_cancellation_frees_the_slot() {
    let (output, writer) = Output::new(8, Arc::new(()));
    {
        let mut pending = output.read(3);
        assert!(
            pending
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        assert!(matches!(output.read(3).await, Err(ProcessError::Capacity)));
    }
    writer
        .drain(&b"abc"[..], CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.read(3).await.unwrap().bytes, b"abc");
}

#[tokio::test]
async fn cancellation_releases_a_writer_blocked_on_a_full_queue() {
    let (output, writer) = Output::new(2, Arc::new(()));
    let stop = CancellationToken::new();
    let draining = writer.drain(&b"abc"[..], stop.clone());
    tokio::pin!(draining);
    assert!(
        draining
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    stop.cancel();
    assert!(matches!(draining.await, Err(ProcessError::Io(_))));
    assert_eq!(output.read(3).await.unwrap().bytes, b"ab");
    assert!(matches!(output.read(3).await, Err(ProcessError::Io(_))));
}
