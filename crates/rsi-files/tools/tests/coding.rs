use async_trait::async_trait;
use rsi_files_tools::FilesToolsFactory;
use rsi_meta::{
    ActivationPlan, ConfigValue, PluginFactory, PreparedActivation, ResolvedFactory, Runtime,
    UpdateMode,
};
use rsi_sandbox::{
    Sandbox, SandboxGeneration, SandboxMode, WorkspaceReadRequest, WorkspaceReadScope,
};
use rsi_tools_protocol::{
    ToolCall, ToolCatalogProviderContract, ToolContent, ToolExecutionExtensions,
    ToolExecutionPolicy, ToolRegistrar, ToolRegistrarContract, ToolRuntime, ToolStart,
};
use serde_json::{Value, json};
use std::{
    fmt::Write as _,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct Registrar(Arc<dyn ToolRegistrar>);
#[async_trait]
impl PluginFactory for Registrar {
    fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(ConfigValue::Null))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        plan.provide_local::<ToolRegistrarContract>(self.0.clone())
    }
}

#[derive(Debug, Default)]
struct DummySandbox(SandboxGeneration);
#[async_trait]
impl Sandbox for DummySandbox {
    async fn workspace_read(
        &self,
        request: WorkspaceReadRequest,
    ) -> rsi_sandbox::Result<WorkspaceReadScope> {
        WorkspaceReadScope::new(request, self.0.clone())
    }
    async fn confine(
        &self,
        _: rsi_sandbox::ProcessRequest,
    ) -> rsi_sandbox::Result<rsi_sandbox::ConfinedProcess> {
        panic!("unexpected process spawn")
    }
}

fn linked(name: &str, factory: impl PluginFactory) -> ResolvedFactory {
    ResolvedFactory::linked(name, "test", UpdateMode::Replayable, Arc::new(factory))
}

fn start(root: &Path, mode: SandboxMode) -> ToolStart {
    ToolStart {
        cancellation: CancellationToken::new(),
        policy: ToolExecutionPolicy {
            mode,
            cwd: root.to_owned(),
            workspace: root.to_owned(),
        },
        sandbox: Arc::new(DummySandbox::default()),
        job_scope: None,
        extensions: ToolExecutionExtensions::default(),
    }
}

async fn invoke(
    tools: &dyn ToolRuntime,
    name: &str,
    arguments: Value,
    start: ToolStart,
) -> Arc<rsi_tools_protocol::ToolResult> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = format!("call-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    tools
        .prepare(
            rsi_tools_protocol::ToolInvocation::new(
                &id,
                ToolCall {
                    id: id.clone(),
                    name: name.into(),
                    arguments: arguments.try_into().unwrap(),
                },
            )
            .unwrap(),
        )
        .unwrap()
        .start(start)
        .await
        .unwrap()
}

fn first_text(res: &rsi_tools_protocol::ToolResult) -> &str {
    match &res.content[0] {
        ToolContent::Text { text } => text,
        ToolContent::Image { .. } => panic!("expected text content"),
    }
}

async fn files_runtime() -> (Runtime, Arc<dyn ToolRuntime>) {
    let runtime = Runtime::default();
    runtime
        .root()
        .apply(linked("files", rsi_files::FilesFactory), Value::Null)
        .await
        .unwrap();
    runtime
        .root()
        .apply(linked("tools", rsi_tools::ToolsFactory), Value::Null)
        .await
        .unwrap();
    let provider = runtime
        .root()
        .lookup_local::<ToolCatalogProviderContract>()
        .unwrap();
    let stage = provider.begin_stage().unwrap();
    runtime
        .root()
        .apply(
            linked("registrar", Registrar(stage.registrar())),
            Value::Null,
        )
        .await
        .unwrap();
    runtime
        .root()
        .apply(linked("files-tools", FilesToolsFactory), Value::Null)
        .await
        .unwrap();
    (runtime, stage.seal().unwrap())
}

#[tokio::test]
async fn workspace_root_is_never_a_child_file_target() {
    let (runtime, tools) = files_runtime().await;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let child = root.join(root.file_name().unwrap());
    std::fs::write(&child, "unchanged").unwrap();
    for (name, args) in [
        ("write", json!({"file_path":".","content":"overwritten"})),
        (
            "edit",
            json!({"file_path":"nested/..","old_string":"unchanged","new_string":"changed"}),
        ),
    ] {
        let result = invoke(
            tools.as_ref(),
            name,
            args,
            start(root, SandboxMode::WorkspaceWrite),
        )
        .await;
        assert!(result.is_error, "{name} accepted the workspace root");
        assert_eq!(std::fs::read_to_string(&child).unwrap(), "unchanged");
    }
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn read_and_grep_bound_display_bytes_after_replacing_control_characters() {
    let (runtime, tools) = files_runtime().await;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let rows = format!("X{}\n", "\u{1}".repeat(1_800)).repeat(120);
    std::fs::write(root.join("text"), rows).unwrap();
    for (name, arguments) in [
        ("read", json!({"file_path":"text"})),
        ("grep", json!({"pattern":"X"})),
    ] {
        let result = invoke(
            tools.as_ref(),
            name,
            arguments,
            start(root, SandboxMode::ReadOnly),
        )
        .await;
        let out = first_text(&result);
        assert!(!result.is_error, "{name} failed");
        assert!(out.contains("X�"));
        assert!(out.len() <= 51_200, "{name} emitted {} bytes", out.len());
        if name == "read" {
            assert_eq!(result.value["has_more"], true);
            assert_eq!(result.value["total_lines"], 121);
            assert!(out.contains("call read with offset="));
        } else {
            assert_eq!(result.value["matches"], 120);
            assert_eq!(result.value["incomplete"], true);
            assert!(out.contains("output_truncated=true"));
        }
    }
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn write_reports_lf_delimited_lines_and_exact_utf8_bytes() {
    let (runtime, tools) = files_runtime().await;
    let temp = tempfile::tempdir().unwrap();
    for (contents, lines) in [("", 1), ("行", 1), ("one\r\ntwo\n", 3), ("\n\n\n", 4)] {
        let result = invoke(
            tools.as_ref(),
            "write",
            json!({"file_path": "entry.txt", "content": contents}),
            start(temp.path(), SandboxMode::WorkspaceWrite),
        )
        .await;
        assert_eq!(
            result.value,
            json!({"path": "entry.txt", "lines": lines, "bytes_written": contents.len()})
        );
        assert_eq!(
            std::fs::read(temp.path().join("entry.txt")).unwrap(),
            contents.as_bytes()
        );
    }
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn malformed_write_and_edit_inputs_leave_the_parent_untouched() {
    let (runtime, tools) = files_runtime().await;
    let temp = tempfile::tempdir().unwrap();
    let path = "new/entry.txt";
    for (tool, input, code) in [
        (
            "write",
            json!({"file_path": path, "content": null}),
            "INVALID_ARGUMENTS",
        ),
        (
            "write",
            json!({"file_path": path, "content": "x\0"}),
            "INVALID_CONTENT",
        ),
        (
            "edit",
            json!({"file_path": path, "old_string": "a"}),
            "INVALID_ARGUMENTS",
        ),
        (
            "edit",
            json!({"file_path": path, "old_string": "", "new_string": "b"}),
            "INVALID_ARGUMENTS",
        ),
        (
            "edit",
            json!({"file_path": path, "old_string": "a", "new_string": "a"}),
            "NO_OP_EDIT",
        ),
        (
            "edit",
            json!({"file_path": path, "old_string": "a", "new_string": "b\0"}),
            "INVALID_CONTENT",
        ),
    ] {
        let result = invoke(
            tools.as_ref(),
            tool,
            input,
            start(temp.path(), SandboxMode::WorkspaceWrite),
        )
        .await;
        assert_eq!(result.value["error"], code);
        assert!(!temp.path().join("new").exists());
    }
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn native_read_write_edit_glob_and_grep_work_end_to_end_and_enforce_sandbox_modes() {
    let (runtime, tools) = files_runtime().await;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // 1. ReadOnly denies `write` cleanly.
    let denied = invoke(
        tools.as_ref(),
        "write",
        json!({ "file_path": "src/main.rs", "content": "fn main() {}\n" }),
        start(root, SandboxMode::ReadOnly),
    )
    .await;
    assert!(denied.is_error);
    assert!(first_text(&denied).contains("SANDBOX_READ_ONLY"));

    // 2. WorkspaceWrite blocks escaping outside workspace via `../`.
    let escaped = invoke(
        tools.as_ref(),
        "write",
        json!({ "file_path": "../escape.txt", "content": "nope" }),
        start(root, SandboxMode::WorkspaceWrite),
    )
    .await;
    assert!(escaped.is_error);
    assert!(first_text(&escaped).contains("SANDBOX_OUTSIDE_WORKSPACE"));

    // 3. `write` creates nested directories and writes UTF-8 atomically.
    let written = invoke(
        tools.as_ref(),
        "write",
        json!({
            "file_path": "src/app.ts",
            "content": "export const alpha = 1;\nexport const beta = 2;\nexport const gamma = 3;\n"
        }),
        start(root, SandboxMode::WorkspaceWrite),
    )
    .await;
    assert!(!written.is_error, "{}", first_text(&written));
    assert_eq!(written.value["lines"], 4);

    // 4. `read` formats 1-based line numbers (`L2: ...`) and rejects binary files without hex dumps.
    let read_res = invoke(
        tools.as_ref(),
        "read",
        json!({ "file_path": "src/app.ts", "offset": 2, "limit": 1 }),
        start(root, SandboxMode::ReadOnly),
    )
    .await;
    assert!(!read_res.is_error);
    assert!(first_text(&read_res).contains("L2: export const beta = 2;"));
    assert!(first_text(&read_res).contains("Showing lines 2..2 of 4"));

    std::fs::write(root.join("src/bin.dat"), b"\x00\x01\x02binary").unwrap();
    let bin_res = invoke(
        tools.as_ref(),
        "read",
        json!({ "file_path": "src/bin.dat" }),
        start(root, SandboxMode::ReadOnly),
    )
    .await;
    assert!(bin_res.is_error);
    assert!(first_text(&bin_res).contains("READ_BINARY_OR_INVALID_UTF8"));

    // 5. `edit` handles exact replacement, ambiguous match rejection, and CRLF preservation!
    std::fs::write(
        root.join("src/win.ts"),
        "const x = 10;\r\nconst y = 20;\r\n",
    )
    .unwrap();
    let crlf_edit = invoke(
        tools.as_ref(),
        "edit",
        json!({
            "file_path": "src/win.ts",
            "old_string": "const x = 10;\nconst y = 20;",
            "new_string": "const x = 99;\nconst y = 20;"
        }),
        start(root, SandboxMode::WorkspaceWrite),
    )
    .await;
    assert!(!crlf_edit.is_error, "{}", first_text(&crlf_edit));
    assert_eq!(
        std::fs::read_to_string(root.join("src/win.ts")).unwrap(),
        "const x = 99;\r\nconst y = 20;\r\n"
    );

    // 6. `glob` and `grep` find matching files & lines while skipping `.git` and binary files!
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join(".git/config"), "export const secret = 1;\n").unwrap();

    let glob_res = invoke(
        tools.as_ref(),
        "glob",
        json!({ "pattern": "src/*.ts" }),
        start(root, SandboxMode::ReadOnly),
    )
    .await;
    assert!(!glob_res.is_error);
    assert_eq!(glob_res.value["count"], 2);
    assert!(first_text(&glob_res).contains("src/app.ts"));
    assert!(first_text(&glob_res).contains("src/win.ts"));

    let grep_res = invoke(
        tools.as_ref(),
        "grep",
        json!({ "pattern": "BETA = 2", "case_insensitive": true }),
        start(root, SandboxMode::ReadOnly),
    )
    .await;
    assert!(!grep_res.is_error);
    assert_eq!(grep_res.value["matches"], 1);
    assert!(first_text(&grep_res).contains("src/app.ts:2:export const beta = 2;"));
    assert_eq!(
        grep_res.value["skipped_files"], 1,
        "R46: binary src/bin.dat must be reported in skipped_files"
    );
    assert_eq!(grep_res.value["incomplete"], true);
    assert!(first_text(&grep_res).contains("skipped_files=1"));

    // 7. R46: Zero-match grep with skipped binary/unreadable files explicitly reports incomplete coverage!
    let grep_zero = invoke(
        tools.as_ref(),
        "grep",
        json!({ "pattern": "NON_EXISTENT_TOKEN_XYZ" }),
        start(root, SandboxMode::ReadOnly),
    )
    .await;
    assert!(!grep_zero.is_error);
    assert_eq!(grep_zero.value["matches"], 0);
    assert_eq!(grep_zero.value["incomplete"], true);
    assert!(
        first_text(&grep_zero).contains("incomplete coverage: skipped_files=1"),
        "R46: zero-match result with skipped inputs must never claim plain 'No matches found.', got: {}",
        first_text(&grep_zero)
    );

    // 8. R27: Mixed CRLF and LF file preserves untouched LF regions byte-for-byte during CRLF span edit!
    let mixed_bytes =
        b"header_lf = 1;\nmiddle_crlf_a = 10;\r\nmiddle_crlf_b = 20;\r\nfooter_lf = 2;\n";
    std::fs::write(root.join("src/mixed.ts"), mixed_bytes).unwrap();
    let mixed_edit = invoke(
        tools.as_ref(),
        "edit",
        json!({
            "file_path": "src/mixed.ts",
            "old_string": "middle_crlf_a = 10;\nmiddle_crlf_b = 20;",
            "new_string": "middle_crlf_a = 100;\nmiddle_crlf_b = 200;"
        }),
        start(root, SandboxMode::WorkspaceWrite),
    )
    .await;
    assert!(!mixed_edit.is_error, "{}", first_text(&mixed_edit));
    assert_eq!(
        std::fs::read(root.join("src/mixed.ts")).unwrap(),
        b"header_lf = 1;\nmiddle_crlf_a = 100;\r\nmiddle_crlf_b = 200;\r\nfooter_lf = 2;\n",
        "R27: untouched LF lines must not be rewritten to CRLF"
    );

    // 9. R26: `replace_all` exceeding 16 MiB output limit rejects before allocating!
    let seed_1k = "a\n".repeat(1024);
    std::fs::write(root.join("src/expand.txt"), &seed_1k).unwrap();
    let chunk_32k = "x".repeat(32 * 1024);
    let blowup = invoke(
        tools.as_ref(),
        "edit",
        json!({
            "file_path": "src/expand.txt",
            "old_string": "a",
            "new_string": chunk_32k,
            "replace_all": true
        }),
        start(root, SandboxMode::WorkspaceWrite),
    )
    .await;
    assert!(blowup.is_error);
    assert!(first_text(&blowup).contains("FILE_TOO_LARGE"));
    assert_eq!(
        std::fs::read_to_string(root.join("src/expand.txt")).unwrap(),
        seed_1k,
        "R26: rejected oversized edit must leave target untouched"
    );

    // 10. R2: Symlink rejection, executable mode preservation, and zero leaked `.rsi-tmp-*` files!
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let outside = tempfile::tempdir().unwrap();
        let outside_secret = outside.path().join("outside.txt");
        std::fs::write(&outside_secret, "untouched").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("src/symdir")).unwrap();
        std::os::unix::fs::symlink(&outside_secret, root.join("src/symfile.txt")).unwrap();

        for bad_target in ["src/symdir/pwn.txt", "src/symfile.txt"] {
            let sym_write = invoke(
                tools.as_ref(),
                "write",
                json!({ "file_path": bad_target, "content": "hacked" }),
                start(root, SandboxMode::WorkspaceWrite),
            )
            .await;
            assert!(sym_write.is_error);
            assert!(
                first_text(&sym_write).contains("SANDBOX_SYMLINK_REJECTED"),
                "expected symlink rejection for {bad_target}, got: {}",
                first_text(&sym_write)
            );
        }
        assert_eq!(
            std::fs::read_to_string(&outside_secret).unwrap(),
            "untouched"
        );

        let script_path = root.join("src/run.sh");
        std::fs::write(&script_path, "#!/bin/sh\necho old\n").unwrap();
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let edit_exec = invoke(
            tools.as_ref(),
            "edit",
            json!({
                "file_path": "src/run.sh",
                "old_string": "echo old",
                "new_string": "echo new"
            }),
            start(root, SandboxMode::WorkspaceWrite),
        )
        .await;
        assert!(!edit_exec.is_error, "{}", first_text(&edit_exec));
        let mode = std::fs::metadata(&script_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o755,
            "R2: executable mode must be preserved across atomic edit"
        );

        for entry in std::fs::read_dir(root.join("src")).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(
                !name.starts_with(".rsi-tmp-"),
                "R2: no staging temp file may remain in src/: {name}"
            );
        }
    }

    // 11. R28 + R41 + R43: Multi-page (> 64 KiB) read, polynomial `**` glob + > 256 entry dir, and program role on `write`/`edit`!
    for tool_name in ["read", "glob", "grep", "write", "edit"] {
        let def = tools
            .definitions()
            .into_iter()
            .find(|d| d.name() == tool_name)
            .unwrap();
        assert_eq!(
            def.program_role(),
            rsi_tools_protocol::ToolProgramRole::Callable,
            "R43: {tool_name} must opt into Local program calls"
        );
    }

    let payload = "z".repeat(40);
    let mut big_lines = String::new();
    for index in 1..=3000 {
        writeln!(big_lines, "line-{index:04}-payload-{payload}").unwrap();
    }
    assert!(big_lines.len() > 128 * 1024);
    std::fs::write(root.join("src/large.log"), &big_lines).unwrap();
    let multi_page_read = invoke(
        tools.as_ref(),
        "read",
        json!({ "file_path": "src/large.log", "offset": 2500, "limit": 5 }),
        start(root, SandboxMode::ReadOnly),
    )
    .await;
    assert!(
        !multi_page_read.is_error,
        "{}",
        first_text(&multi_page_read)
    );
    assert_eq!(multi_page_read.value["total_lines"], 3001);
    assert!(first_text(&multi_page_read).contains("L2500: line-2500-payload-"));

    let many_dir = root.join("many");
    std::fs::create_dir_all(&many_dir).unwrap();
    for idx in 0..300 {
        std::fs::write(many_dir.join(format!("f-{idx:03}.rs")), "fn f() {}\n").unwrap();
    }
    let poly_glob = invoke(
        tools.as_ref(),
        "glob",
        json!({ "pattern": "**/**/many/**/*.rs" }),
        start(root, SandboxMode::ReadOnly),
    )
    .await;
    assert!(!poly_glob.is_error, "{}", first_text(&poly_glob));
    assert_eq!(poly_glob.value["count"], 300);

    drop(tools);
    assert!(runtime.shutdown().await.is_clean());
}

#[cfg(unix)]
#[tokio::test]
async fn write_honors_creation_mask_and_preserves_existing_mode() {
    use std::os::unix::fs::PermissionsExt as _;
    const CHILD: &str = "RSI_WRITE_UMASK_TEST";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", "umask 027; exec \"$1\" --exact write_honors_creation_mask_and_preserves_existing_mode", "write-test"])
            .arg(std::env::current_exe().unwrap())
            .env(CHILD, "1").status().unwrap();
        assert!(status.success());
        return;
    }
    let (_runtime, tools) = files_runtime().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("script");
    for mode in [0o640, 0o755] {
        let result = invoke(
            tools.as_ref(),
            "write",
            json!({"file_path":"script","content":"body"}),
            start(&root, SandboxMode::WorkspaceWrite),
        )
        .await;
        assert!(!result.is_error, "{result:?}");
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, mode);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[tokio::test]
async fn workspace_shortcut_binds_every_mutation_to_an_existing_parent_without_early_writes() {
    use rsi_tools_protocol::{ToolExecutionSession, ToolInvocation, ToolPreparedEffect};
    let (runtime, tools) = files_runtime().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let parent = root.join("parent");
    std::fs::create_dir(&parent).unwrap();
    let mut admission = start(&root, SandboxMode::DangerFullAccess);
    admission.extensions = admission
        .extensions
        .with(Arc::new(ToolExecutionSession {
            scope: rsi_spill::SpillScope::new("session", "test"),
            classify: true,
        }))
        .unwrap();
    for (name, path) in [
        ("edit", "../outside"),
        ("write", "invalid\0/../invalid-target"),
        ("write", "parent/new/file"),
    ] {
        let args = if name == "write" {
            json!({"file_path":path,"content":"data"})
        } else {
            json!({"file_path":path,"old_string":"a","new_string":"b"})
        };
        let call = ToolCall {
            id: name.into(),
            name: name.into(),
            arguments: args.try_into().unwrap(),
        };
        let mut prepared = tools
            .prepare(ToolInvocation::new(name, call).unwrap())
            .unwrap();
        prepared.prepare_execution(admission.clone()).await.unwrap();
        if name == "edit" || path.contains('\0') {
            assert_eq!(
                prepared.prepared_effect(),
                &ToolPreparedEffect::RequiresReview
            );
            if name == "write" {
                let result = prepared.start(admission.clone()).await.unwrap();
                assert!(result.is_error);
                assert!(!root.join("invalid-target").exists());
            }
            continue;
        }
        assert_eq!(
            prepared.prepared_effect(),
            &ToolPreparedEffect::LocalWorkspaceMutation {
                targets: vec![root.join(path)]
            }
        );
        assert!(!parent.join("new").exists());
        #[cfg(unix)]
        {
            std::fs::rename(&parent, root.join("original")).unwrap();
            std::fs::create_dir(&parent).unwrap();
        }
        let result = prepared.start(admission.clone()).await.unwrap();
        assert!(!result.is_error, "{result:?}");
        #[cfg(unix)]
        {
            assert!(!parent.join("new").exists());
            assert_eq!(
                std::fs::read(root.join("original/new/file")).unwrap(),
                b"data"
            );
        }
    }
    assert!(runtime.shutdown().await.is_clean());
}
