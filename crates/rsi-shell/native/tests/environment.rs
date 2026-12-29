use rsi_shell_native::{child_environment_is_scrubbed, scrub_child_environment};
use std::ffi::{OsStr, OsString};
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt as _;

#[test]
fn child_environment_scrub_is_case_insensitive_and_preserves_ordinary_raw_values() {
    assert!(
        scrub_child_environment([(OsString::from("=D:"), OsString::from(r"D:\project"))])
            .is_empty()
    );
    let scrubbed = scrub_child_environment(vec![
        (OsString::from("API_KEY"), OsString::from("secret")),
        (OsString::from("rSi_INTERNAL"), OsString::from("secret")),
        (
            OsString::from("HTTPS_PROXY"),
            OsString::from("http://user:pass@example.test:8080"),
        ),
        (
            OsString::from("HTTP_PROXY"),
            OsString::from("http://example.test:8080"),
        ),
        (OsString::from("NO_PROXY"), OsString::from("localhost")),
        (OsString::from("VISIBLE"), OsString::from("yes")),
        (
            OsString::from("LD_PRELOAD"),
            OsString::from("/tmp/inject.so"),
        ),
        (OsString::from("BASH_ENV"), OsString::from("/tmp/bash-env")),
        #[cfg(unix)]
        (
            OsString::from("RAW_VALUE"),
            OsString::from_vec(vec![0xff, b'x']),
        ),
        #[cfg(unix)]
        (
            OsString::from_vec(vec![0xff, b'N']),
            OsString::from("bad-name"),
        ),
    ]);
    assert!(child_environment_is_scrubbed(
        scrubbed.iter().map(|(k, v)| (k, v))
    ));
    let get = |name: &str| {
        scrubbed
            .iter()
            .find(|(candidate, _)| candidate == OsStr::new(name))
            .map(|(_, value)| value)
    };
    assert!(get("API_KEY").is_none());
    assert!(get("rSi_INTERNAL").is_none());
    assert!(get("HTTPS_PROXY").is_none());
    assert_eq!(
        get("HTTP_PROXY"),
        Some(&OsString::from("http://example.test:8080"))
    );
    assert_eq!(get("NO_PROXY"), Some(&OsString::from("localhost")));
    assert_eq!(get("VISIBLE"), Some(&OsString::from("yes")));
    assert!(get("LD_PRELOAD").is_none());
    assert!(get("BASH_ENV").is_none());
    #[cfg(unix)]
    assert_eq!(
        get("RAW_VALUE"),
        Some(&OsString::from_vec(vec![0xff, b'x']))
    );
}

#[test]
fn frozen_entries_follow_the_same_policy_as_child_capture() {
    let input = [
        ("HOME", "/home/example"),
        ("Path", "/usr/bin"),
        ("RSI_CONFIG_HOME", "/private"),
        ("lowercase_token", "redacted"),
        ("sHeLlOpTs", "ignoreeof"),
        ("HTTPS_PROXY", "https://user@proxy.invalid"),
        ("HTTP_PROXY", "http://proxy.invalid/p?q=@"),
        ("bad=name", "invalid"),
        ("LD_PRELOAD", "untrusted"),
        ("Bash_FUNC_shell", "untrusted"),
        ("api_Key", "untrusted"),
    ];
    for (name, value) in input {
        let entry = (OsString::from(name), OsString::from(value));
        assert_eq!(
            child_environment_is_scrubbed(std::iter::once((&entry.0, &entry.1))),
            !scrub_child_environment([entry]).is_empty(),
            "{name}"
        );
    }
    let aliases = std::collections::BTreeMap::<String, String>::from([
        ("PATH".into(), "first".into()),
        ("Path".into(), "second".into()),
    ]);
    assert_eq!(
        child_environment_is_scrubbed(aliases.iter()),
        !cfg!(windows)
    );
}

#[cfg(windows)]
#[test]
fn windows_child_environment_coalesces_case_aliases_first_wins_and_admits_shell_factory() {
    use rsi_shell_native::{ShellKind, ShellToolFactory};
    use std::path::PathBuf;

    let scrubbed = scrub_child_environment(vec![
        (OsString::from("Path"), OsString::from(r"C:\first")),
        (OsString::from("PATH"), OsString::from(r"C:\second")),
        (
            OsString::from("HTTP_PROXY"),
            OsString::from("http://user:pass@blocked.invalid:8080"),
        ),
        (
            OsString::from("http_proxy"),
            OsString::from("http://clean.invalid:8080"),
        ),
        (OsString::from("Ä_VAR"), OsString::from("first-unicode")),
        (OsString::from("ä_var"), OsString::from("second-unicode")),
    ]);
    assert_eq!(
        scrubbed,
        vec![
            (OsString::from("Path"), OsString::from(r"C:\first")),
            (
                OsString::from("http_proxy"),
                OsString::from("http://clean.invalid:8080"),
            ),
            (OsString::from("Ä_VAR"), OsString::from("first-unicode")),
        ]
    );
    assert!(child_environment_is_scrubbed(
        scrubbed.iter().map(|(k, v)| (k, v))
    ));
    // Admitted cleanly by ShellToolFactory::new -> rsi_process::validate_environment.
    let factory = ShellToolFactory::new(
        ShellKind::PowerShell,
        PathBuf::from(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
        vec![
            (OsString::from("PATH"), OsString::from(r"C:\msys\bin")),
            (OsString::from("Path"), OsString::from(r"C:\Windows")),
            (OsString::from("TEMP"), OsString::from(r"C:\Temp1")),
            (OsString::from("Temp"), OsString::from(r"C:\Temp2")),
        ],
    )
    .expect("Windows case aliases from MSYS2/Git Bash must coalesce cleanly");
    assert!(
        factory
            .environment()
            .iter()
            .any(|(name, value)| name == "PATH" && value == r"C:\msys\bin")
    );
    assert!(!factory.environment().iter().any(|(name, _)| name == "Path"));
}
