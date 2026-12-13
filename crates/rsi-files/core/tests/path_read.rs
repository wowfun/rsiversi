use rsi_files::LocalFiles;
use rsi_files_protocol::*;
use tokio_util::sync::CancellationToken;

fn request(cwd: &std::path::Path, path: &[u8], kind: FileKind) -> PathRead {
    PathRead::new(cwd.to_owned(), ReadPath::new(path).unwrap(), kind, 0, 32).unwrap()
}

#[tokio::test]
async fn whole_file_reads_use_the_selected_host_and_bound_the_complete_body() {
    let temporary = tempfile::tempdir().unwrap();
    let root = rsi_workspace_path::canonical_native_path(temporary.path().canonicalize().unwrap());
    let cwd = root.join("work");
    std::fs::create_dir(&cwd).unwrap();
    let bytes = vec![37; MAXIMUM_FILE_PAGE_BYTES + 19];
    std::fs::write(root.join("sample"), &bytes).unwrap();
    std::fs::write(cwd.join("sample"), b"workspace").unwrap();
    let files = LocalFiles::new().unwrap();
    let binding = FilesBinding::new(FilesCaller::default(), "session", "header", cwd).unwrap();
    let path = ReadPath::new(b"../sample").unwrap();
    assert_eq!(
        files
            .read_workspace_file(
                binding.clone(),
                RelativePath::new(b"sample").unwrap(),
                9,
                CancellationToken::new()
            )
            .await
            .unwrap()
            .bytes,
        b"workspace"
    );
    assert_eq!(
        files
            .read_host_file(
                binding.clone(),
                path.clone(),
                bytes.len(),
                CancellationToken::new()
            )
            .await
            .unwrap(),
        bytes
    );
    assert_eq!(
        files
            .read_host_file(binding, path, bytes.len() - 1, CancellationToken::new())
            .await,
        Err(FilesError::Capacity)
    );
}

#[tokio::test]
async fn workspace_read_binds_mode_to_bytes_and_distinguishes_absence_from_read_failure() {
    let temporary = tempfile::tempdir().unwrap();
    let root = rsi_workspace_path::canonical_native_path(temporary.path().canonicalize().unwrap());
    let file = root.join("entry");
    let files = LocalFiles::new().unwrap();
    let binding =
        FilesBinding::new(FilesCaller::default(), "session", "header", root.clone()).unwrap();
    let read = |max, stop| {
        files.read_workspace_file(
            binding.clone(),
            RelativePath::new(b"entry").unwrap(),
            max,
            stop,
        )
    };
    let stop = CancellationToken::new();
    assert!(matches!(
        read(1, stop.clone()).await,
        Err(FilesError::Missing)
    ));
    std::fs::write(&file, []).unwrap();
    assert!(read(0, stop.clone()).await.unwrap().bytes.is_empty());
    let data = vec![23; MAXIMUM_FILE_PAGE_BYTES + 1];
    std::fs::write(&file, &data).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    assert!(matches!(
        read(0, stop.clone()).await,
        Err(FilesError::Capacity)
    ));
    assert!(matches!(
        read(MAXIMUM_FILE_BODY_BYTES + 1, stop.clone()).await,
        Err(FilesError::Invalid)
    ));
    let captured = read(data.len(), stop.clone()).await.unwrap();
    assert_eq!(captured.bytes, data);
    assert_eq!(captured.executable, cfg!(unix));
    #[cfg(unix)]
    {
        let target = root.join("target");
        std::fs::rename(&file, &target).unwrap();
        std::os::unix::fs::symlink(target, &file).unwrap();
        let failed = read(data.len(), stop.clone()).await.unwrap_err();
        assert_ne!(failed, FilesError::Missing);
    }
    stop.cancel();
    assert!(matches!(
        read(data.len(), stop).await,
        Err(FilesError::Cancelled)
    ));
}

#[tokio::test]
async fn finite_reads_resolve_on_host_without_tokens_and_observe_fresh_contents() {
    let temporary = tempfile::tempdir().unwrap();
    let root = rsi_workspace_path::canonical_native_path(temporary.path().canonicalize().unwrap());
    std::fs::create_dir(root.join("cwd")).unwrap();
    std::fs::write(root.join("outside.txt"), b"outside").unwrap();
    let files = LocalFiles::new().unwrap();
    let binding =
        FilesBinding::new(FilesCaller::default(), "test", "revision", root.clone()).unwrap();
    // Saturate only retained-token capacity. A finite read has no continuation to retain.
    for _ in 0..MAXIMUM_FILE_TOKENS {
        files
            .open(
                binding.clone(),
                RelativePath::new(b"outside.txt").unwrap(),
                FileKind::File,
                CancellationToken::new(),
            )
            .await
            .unwrap();
    }
    for path in [
        b"../outside.txt".to_vec(),
        root.join("outside.txt")
            .as_os_str()
            .as_encoded_bytes()
            .to_vec(),
    ] {
        let result = files
            .read_path(
                request(&root.join("cwd"), &path, FileKind::File),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            result.path.as_bytes(),
            root.join("outside.txt").as_os_str().as_encoded_bytes()
        );
        let ReadPage::File(page) = result.page else {
            panic!("file")
        };
        assert_eq!(page.bytes.as_ref(), b"outside");
    }
    std::fs::write(root.join("outside.txt"), b"changed").unwrap();
    let result = files
        .read_path(
            request(&root, b"outside.txt", FileKind::File),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let ReadPage::File(page) = result.page else {
        panic!("file")
    };
    assert_eq!(page.bytes.as_ref(), b"changed");
    let result = files
        .read_path(
            request(&root, b".", FileKind::Directory),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let ReadPage::Directory(page) = result.page else {
        panic!("directory")
    };
    assert_eq!(
        page.entries
            .iter()
            .map(|e| e.path.as_bytes())
            .collect::<Vec<_>>(),
        [b"cwd".as_slice(), b"outside.txt"]
    );
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        files
            .read_path(request(&root, b"outside.txt", FileKind::File), cancelled)
            .await,
        Err(FilesError::Cancelled)
    ));
    files.close().await;
    assert!(matches!(
        files
            .read_path(
                request(&root, b"outside.txt", FileKind::File),
                CancellationToken::new()
            )
            .await,
        Err(FilesError::Cancelled)
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn finite_read_follows_physical_parent_and_symlink_semantics_and_rejects_special_files() {
    use std::os::unix::fs::symlink;
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("real/child")).unwrap();
    std::fs::write(root.join("real/proof"), b"physical").unwrap();
    std::fs::write(root.join("proof"), b"lexical-wrong").unwrap();
    symlink(root.join("real/child"), root.join("alias")).unwrap();
    let files = LocalFiles::new().unwrap();
    let result = files
        .read_path(
            request(&root, b"alias/../proof", FileKind::File),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let ReadPage::File(page) = result.page else {
        panic!("file")
    };
    assert_eq!(page.bytes.as_ref(), b"physical");
    // Apple filesystems reject non-UTF-8 names during fixture creation.
    #[cfg(not(target_vendor = "apple"))]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let name = std::ffi::OsStr::from_bytes(b"\xff");
        std::fs::write(root.join(name), b"exact").unwrap();
        let result = files
            .read_path(
                request(&root, b"\xff", FileKind::File),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            result.path.as_bytes(),
            root.join(name).as_os_str().as_bytes()
        );
    }
    assert!(
        std::process::Command::new("mkfifo")
            .arg(root.join("fifo"))
            .status()
            .unwrap()
            .success()
    );
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        files.read_path(
            request(&root, b"fifo", FileKind::File),
            CancellationToken::new(),
        ),
    )
    .await
    .unwrap();
    assert!(matches!(result, Err(FilesError::Invalid)));
}
