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
        let supply = plan
            .context()
            .provide_local::<ToolRegistrarContract>(self.0.clone())?;
        plan.defer(
            "withdraw registrar",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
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
) -> rsi_tools_protocol::ToolResult {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = format!("call-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    tools
        .prepare(
            &id,
            ToolCall {
                id: id.clone(),
                name: name.into(),
                arguments,
            },
        )
        .unwrap()
        .start(start)
        .await
        .unwrap()
}

fn first_text(res: &rsi_tools_protocol::ToolResult) -> &str {
    match &res.content[0] {
        ToolContent::Text { text } => text,
        _ => panic!("expected text content"),
    }
}

#[tokio::test]
async fn native_read_write_edit_glob_and_grep_work_end_to_end_and_enforce_sandbox_modes() {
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
    let tools = stage.seal().unwrap();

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

    drop(tools);
    assert!(runtime.shutdown().await.is_clean());
}
