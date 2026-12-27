use super::*;
use rsi_pty_protocol::Size;
use rsi_sandbox::{
    ConfinedProcess, EnforcementStamp, ProcessStdio, SandboxBackend, SandboxFileSystem,
    SandboxMode, SandboxNetwork, SandboxScratch,
};

fn launch(size: Size) -> TerminalLaunch {
    let workspace = std::env::current_dir().unwrap();
    TerminalLaunch::Native(rsi_process::PtyProcessSpec {
        process: rsi_process::NativeLaunch {
            plan: ConfinedProcess {
                program: workspace.join("fixture"),
                owner: None,
                stdio: ProcessStdio::Pty,
                arguments: vec![],
                cwd: workspace.clone(),
                stamp: EnforcementStamp {
                    extra_workspaces: vec![],
                    requested: SandboxMode::DangerFullAccess,
                    backend: SandboxBackend::Unconfined,
                    filesystem: SandboxFileSystem::Unconfined,
                    scratch: SandboxScratch::Host,
                    network: SandboxNetwork::Host,
                    workspace,
                },
            },
            environment: vec![],
        },
        size: size.native(),
        termination_grace_ms: 250,
    })
}

#[tokio::test]
async fn dropped_transport_keeps_the_admitted_mutation_and_releases_its_guards() {
    let (guard, released) = tokio::sync::oneshot::channel::<()>();
    let (resume, ready) = tokio::sync::oneshot::channel();
    let (done, completed) = tokio::sync::oneshot::channel();
    {
        let request = super::super::settle_keyed(guard, async move {
            ready.await.unwrap();
            done.send(()).unwrap();
            Ok(Reply::Done)
        });
        tokio::select! {
            biased;
            result = request => panic!("mutation finished before admission was released: {result:?}"),
            () = std::future::ready(()) => {}
        }
    }
    tokio::pin!(released);
    tokio::select! {
        biased;
        _ = &mut released => panic!("disconnect dropped the guard"),
        () = std::future::ready(()) => {}
    }
    resume.send(()).unwrap();
    completed.await.unwrap();
    assert!(released.await.is_err());
}

#[tokio::test]
async fn replay_and_rename_look_up_only_the_issued_terminal() {
    let provider = Scope::new(false, false);
    let registry = registry(provider.clone(), Scope::new(false, false));
    let key = (SessionId::new("first").unwrap(), None, String::from("tab"));
    let size = Size {
        rows: 24,
        columns: 80,
    };
    let create = || {
        registry.create_keyed(
            key.clone(),
            size,
            String::from("bash"),
            None,
            launch(size),
            None,
        )
    };
    provider.release.notify_one();
    let issued = create().await.unwrap();
    assert_eq!(create().await.unwrap(), issued);
    let wait = registry.wait_key_closed(key.clone());
    tokio::pin!(wait);
    tokio::select! {
        biased;
        result = &mut wait => panic!("live binding disappeared: {result:?}"),
        () = std::future::ready(()) => {}
    }
    let mut other = key.clone();
    other.2 = String::from("another-tab");
    registry.wait_key_closed(other).await.unwrap();
    let title = String::from("Build");
    let allocation = title.as_ptr();
    registry.rename_keyed(key.clone(), title).await.unwrap();
    {
        let state = registry.state.lock().unwrap();
        let super::super::creation::Receipt::Issued {
            title: Some(stored),
            ..
        } = &state.creations[&key]
        else {
            panic!()
        };
        assert_eq!(stored.as_ptr(), allocation);
    }
    registry
        .rename_keyed(key.clone(), String::from("  Job  "))
        .await
        .unwrap();
    {
        let state = registry.state.lock().unwrap();
        let super::super::creation::Receipt::Issued {
            title: Some(stored),
            ..
        } = &state.creations[&key]
        else {
            panic!()
        };
        assert_eq!(stored, "Job");
    }
    registry.close_keyed(key.clone()).await.unwrap();
    tokio::select! {
        biased;
        result = &mut wait => result.unwrap(),
        () = std::future::ready(()) => panic!("close missed its observer"),
    }
    assert!(matches!(
        create().await,
        Err(SessionError::TerminalKeyRetired)
    ));
}

#[tokio::test]
async fn close_during_allocation_rejects_original_duplicate_and_late_creates() {
    let provider = Scope::new(false, false);
    let registry = registry(provider.clone(), Scope::new(false, false));
    let key = (
        SessionId::new("first").unwrap(),
        None,
        String::from("pending"),
    );
    let size = Size {
        rows: 24,
        columns: 80,
    };
    let create = || {
        registry.create_keyed(
            key.clone(),
            size,
            String::from("bash"),
            Some(String::from("Build")),
            launch(size),
            None,
        )
    };
    let original = create();
    let duplicate = create();
    let close = registry.close_keyed(key.clone());
    tokio::pin!(original, duplicate, close);
    // Drive each request up to its first wait in this exact order.
    for pending in [&mut original, &mut duplicate] {
        tokio::select! { biased;
            result = pending => panic!("create returned before allocation: {result:?}"),
            () = std::future::ready(()) => {},
        }
    }
    tokio::select! { biased;
        result = &mut close => panic!("close returned before cleanup: {result:?}"),
        () = std::future::ready(()) => {},
    }
    let unrelated = (key.0.clone(), None, String::from("unseen"));
    tokio::select! { biased;
        result = registry.close_keyed(unrelated) => assert_eq!(result.unwrap(), Reply::Done),
        () = std::future::ready(()) => panic!("unrelated allocation delayed close"),
    }
    tokio::select! { biased;
        result = create() => assert!(matches!(result, Err(SessionError::TerminalKeyRetired))),
        () = std::future::ready(()) => panic!("late create waited for an already closed key"),
    }
    provider.release.notify_one();
    let (first, second, closed) = tokio::join!(original, duplicate, close);
    assert!(matches!(first, Err(SessionError::TerminalKeyRetired)));
    assert!(matches!(second, Err(SessionError::TerminalKeyRetired)));
    assert_eq!(closed.unwrap(), Reply::Done);
    assert!(provider.is_empty());
    assert!(matches!(
        create().await,
        Err(SessionError::TerminalKeyRetired)
    ));
}
