use super::*;

fn fixture() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(".rsi-acl-fixture-")
        .tempdir_in(std::env::current_dir().unwrap())
        .unwrap()
}

#[test]
#[ignore = "native Windows ACL integration; edits only a new owned directory"]
fn concurrent_workspace_grants_merge_and_exact_grants_are_reused() {
    let directory = fixture();
    let path = canonical(directory.path().canonicalize().unwrap());
    let capabilities: Vec<_> = (1..=4)
        .map(|n| format!("S-1-4-781912345-903812345-{n}"))
        .collect();
    std::thread::scope(|scope| {
        for capability in &capabilities {
            let path = &path;
            scope.spawn(move || {
                assert!(grant_workspace(path, &sid(capability).unwrap()).unwrap());
            });
        }
    });
    let current = Security::read(&path).unwrap();
    for capability in &capabilities {
        let capability = sid(capability).unwrap();
        assert!(
            exact(
                &current,
                current.dacl,
                ACCESS_ALLOWED_ACE_TYPE,
                INHERIT,
                GRANT_MASK,
                capability.0
            )
            .unwrap()
        );
        assert!(!grant_workspace(&path, &capability).unwrap());
    }
}

#[test]
#[ignore = "native Windows ACL integration; edits only a new owned directory"]
fn revocation_preserves_another_capability_and_its_low_label() {
    let directory = fixture();
    let path = canonical(directory.path().canonicalize().unwrap());
    let first = sid("S-1-4-781912345-903812345-1").unwrap();
    let second = sid("S-1-4-781912345-903812345-2").unwrap();
    let low = sid("S-1-16-4096").unwrap();
    grant_private(&path, &first).unwrap();
    grant_private(&path, &second).unwrap();
    revoke_private(&path, &first).unwrap();
    let current = Security::read(&path).unwrap();
    assert!(
        !exact(
            &current,
            current.dacl,
            ACCESS_ALLOWED_ACE_TYPE,
            INHERIT,
            GRANT_MASK,
            first.0
        )
        .unwrap()
    );
    assert!(
        exact(
            &current,
            current.dacl,
            ACCESS_ALLOWED_ACE_TYPE,
            INHERIT,
            GRANT_MASK,
            second.0
        )
        .unwrap()
    );
    assert!(
        exact(
            &current,
            current.label,
            SYSTEM_MANDATORY_LABEL_ACE_TYPE,
            INHERIT,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            low.0
        )
        .unwrap()
    );
    revoke_private(&path, &second).unwrap();
    let current = Security::read(&path).unwrap();
    assert!(
        !exact(
            &current,
            current.dacl,
            ACCESS_ALLOWED_ACE_TYPE,
            INHERIT,
            GRANT_MASK,
            second.0
        )
        .unwrap()
    );
    assert!(
        !exact(
            &current,
            current.label,
            SYSTEM_MANDATORY_LABEL_ACE_TYPE,
            INHERIT,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            low.0
        )
        .unwrap()
    );
}

fn peer_unprefixed_write_sid(path: &Path) -> String {
    let mut hash = Sha256::new();
    hash.update(path.to_str().unwrap().as_bytes());
    let bytes = hash.finalize();
    let part = |offset| {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) % ((1 << 30) - 1) + 1
    };
    format!("S-1-4-{}-{}", part(0), part(4))
}

fn assert_restricted_token_can_write(capability_sid: &str, directory: &Path, file_name: &str) {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Security::{ImpersonateLoggedOnUser, RevertToSelf};

    let cap = sid(capability_sid).unwrap();
    let restricted = token::restricted(&cap, None).unwrap();
    // SAFETY: `restricted` is a live primary token; RevertToSelf always runs before scope exit.
    check(
        unsafe { ImpersonateLoggedOnUser(restricted.as_raw_handle()) },
        "ImpersonateLoggedOnUser",
    )
    .unwrap();
    let target = directory.join(file_name);
    let write_result = std::fs::write(&target, b"confined-ok");
    // SAFETY: Restores the thread's original process identity unconditionally.
    let revert_result = check(unsafe { RevertToSelf() }, "RevertToSelf");
    revert_result.unwrap();
    write_result.expect("restricted token with granted capability SID must write into workspace");
    assert_eq!(std::fs::read(&target).unwrap(), b"confined-ok");
}

#[test]
fn rsi_write_sid_is_domain_separated_from_unprefixed_peer_sid() {
    let sample = Path::new(r"C:\Workspaces\SampleProject");
    let peer = peer_unprefixed_write_sid(sample);
    let rsi_ws = write_sid(sample, false).unwrap();
    let rsi_tmp = write_sid(sample, true).unwrap();
    assert_ne!(rsi_ws, peer);
    assert_ne!(rsi_ws, rsi_tmp);
    assert!(rsi_ws.starts_with("S-1-4-"));
    assert!(rsi_tmp.ends_with("-1"));
}

#[test]
#[ignore = "native Windows ACL integration; spawns two child processes sharing cross-process ACL locks"]
fn windows_concurrent_peer_and_rsi_acl_lock() {
    if let Ok(role) = std::env::var("RSI_ACL_CHILD_ROLE") {
        let dir = PathBuf::from(std::env::var("RSI_ACL_CHILD_DIR").unwrap());
        let cap_str = match role.as_str() {
            "peer" => peer_unprefixed_write_sid(&dir),
            "rsi" => write_sid(&dir, false).unwrap(),
            other => panic!("unexpected child role: {other}"),
        };
        let cap = sid(&cap_str).unwrap();
        for round in 0..12 {
            // Grant under byte-zero lock, and on intermediate rounds also revoke + re-grant
            // under the shared lock to force real cross-process RMW contention.
            let _ = grant_workspace(&dir, &cap).unwrap();
            if round < 11 {
                let _guard = lock(&dir).unwrap();
                revoke_private(&dir, &cap).unwrap();
            }
        }
        return;
    }

    let directory = fixture();
    let path = canonical(directory.path().canonicalize().unwrap());
    let peer_sid_str = peer_unprefixed_write_sid(&path);
    let rsi_sid_str = write_sid(&path, false).unwrap();
    assert_ne!(peer_sid_str, rsi_sid_str);

    let exe = std::env::current_exe().unwrap();
    let spawn_worker = |role: &str| {
        std::process::Command::new(&exe)
            .args([
                "--exact",
                "windows::acl::tests::windows_concurrent_peer_and_rsi_acl_lock",
                "--ignored",
                "--nocapture",
            ])
            .env("RSI_ACL_CHILD_ROLE", role)
            .env("RSI_ACL_CHILD_DIR", &path)
            .status()
            .unwrap()
    };

    let (peer_status, rsi_status) = std::thread::scope(|scope| {
        let peer = scope.spawn(|| spawn_worker("peer"));
        let rsi = scope.spawn(|| spawn_worker("rsi"));
        (peer.join().unwrap(), rsi.join().unwrap())
    });
    assert!(peer_status.success(), "peer worker failed: {peer_status}");
    assert!(rsi_status.success(), "rsi worker failed: {rsi_status}");

    let peer_sid = sid(&peer_sid_str).unwrap();
    let rsi_sid = sid(&rsi_sid_str).unwrap();
    let low_sid = sid("S-1-16-4096").unwrap();
    let current = Security::read(&path).unwrap();
    assert!(
        exact(
            &current,
            current.dacl,
            ACCESS_ALLOWED_ACE_TYPE,
            INHERIT,
            GRANT_MASK,
            peer_sid.0
        )
        .unwrap(),
        "peer capability ACE was lost under concurrent lock contention"
    );
    assert!(
        exact(
            &current,
            current.dacl,
            ACCESS_ALLOWED_ACE_TYPE,
            INHERIT,
            GRANT_MASK,
            rsi_sid.0
        )
        .unwrap(),
        "RSI capability ACE was lost under concurrent lock contention"
    );
    assert!(
        exact(
            &current,
            current.label,
            SYSTEM_MANDATORY_LABEL_ACE_TYPE,
            INHERIT,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            low_sid.0
        )
        .unwrap(),
        "Low mandatory label must remain installed"
    );

    // Verify effective restricted-token write access for BOTH capability SIDs!
    assert_restricted_token_can_write(&peer_sid_str, &path, "peer-child.txt");
    assert_restricted_token_can_write(&rsi_sid_str, &path, "rsi-child.txt");
}

#[test]
#[ignore = "native Windows ACL integration; spawns concurrent RSIversi processes under rsi-acl-locks"]
fn windows_concurrent_rsi_processes_preserve_all_workspace_acls() {
    if let Ok(role) = std::env::var("RSI_MULTI_PROC_ROLE") {
        let dir = PathBuf::from(std::env::var("RSI_MULTI_PROC_DIR").unwrap());
        let cap_str = match role.as_str() {
            "ws" => write_sid(&dir, false).unwrap(),
            "tmp" => write_sid(&dir, true).unwrap(),
            other => panic!("unexpected multi-process role: {other}"),
        };
        let cap = sid(&cap_str).unwrap();
        for round in 0..12 {
            let _ = grant_workspace(&dir, &cap).unwrap();
            if round < 11 {
                let _guard = lock(&dir).unwrap();
                revoke_private(&dir, &cap).unwrap();
            }
        }
        return;
    }

    let directory = fixture();
    let path = canonical(directory.path().canonicalize().unwrap());
    let ws_sid_str = write_sid(&path, false).unwrap();
    let tmp_sid_str = write_sid(&path, true).unwrap();
    let exe = std::env::current_exe().unwrap();
    let spawn_worker = |role: &str| {
        std::process::Command::new(&exe)
            .args([
                "--exact",
                "windows::acl::tests::windows_concurrent_rsi_processes_preserve_all_workspace_acls",
                "--ignored",
                "--nocapture",
            ])
            .env("RSI_MULTI_PROC_ROLE", role)
            .env("RSI_MULTI_PROC_DIR", &path)
            .status()
            .unwrap()
    };
    let (ws_status, tmp_status) = std::thread::scope(|scope| {
        let ws = scope.spawn(|| spawn_worker("ws"));
        let tmp = scope.spawn(|| spawn_worker("tmp"));
        (ws.join().unwrap(), tmp.join().unwrap())
    });
    assert!(ws_status.success(), "ws worker failed: {ws_status}");
    assert!(tmp_status.success(), "tmp worker failed: {tmp_status}");
    let current = Security::read(&path).unwrap();
    for cap_str in [&ws_sid_str, &tmp_sid_str] {
        let cap = sid(cap_str).unwrap();
        assert!(
            exact(
                &current,
                current.dacl,
                ACCESS_ALLOWED_ACE_TYPE,
                INHERIT,
                GRANT_MASK,
                cap.0
            )
            .unwrap(),
            "RSI capability ACE {cap_str} was lost under concurrent rsi-acl-locks contention"
        );
    }
    assert!(std::env::temp_dir().join("rsi-acl-locks").is_dir());
    assert_restricted_token_can_write(&ws_sid_str, &path, "rsi-ws-proc.txt");
    assert_restricted_token_can_write(&tmp_sid_str, &path, "rsi-tmp-proc.txt");
}
