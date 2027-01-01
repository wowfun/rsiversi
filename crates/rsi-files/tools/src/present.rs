use super::{
    Arc, Deserialize, FileKind, Files, FilesBinding, FilesCaller, FilesError,
    MAXIMUM_FILE_PATH_BYTES, RelativePath, ToolArguments, ToolContent, ToolDefinition, ToolError,
    ToolExecution, ToolExecutor, ToolRegistration, ToolResult, ToolRunPolicy, ToolScheduling,
    Value, async_trait, error, json, safe_tool_text,
};
use serde::Serialize;
use std::fmt::Write as _;

struct ReadOwner {
    files: Arc<dyn Files>,
    caller: FilesCaller,
}
impl Drop for ReadOwner {
    fn drop(&mut self) {
        self.files.release_caller(&self.caller);
    }
}

/// Maximum encoded canonical file declaration, independent of file contents.
pub const MAXIMUM_PRESENTED_FILES_BYTES: usize = 160 * 1024;

/// One existing file declared by the tool, relative to its pinned cwd.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PresentedFile {
    /// Exact relative path bytes, encoded as hex on the wire.
    pub path_hex: RelativePath,
    /// Human explanation of the file's role, at most 256 UTF-8 bytes.
    pub description: String,
    /// Length observed when the tool opened the regular file.
    pub length: u64,
}

/// Validated version-one declaration. This contains no captured file contents.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PresentedFilesV1 {
    /// Exact supported version, one.
    pub version: u32,
    /// One through eight existing regular files.
    pub files: Vec<PresentedFile>,
}
impl PresentedFilesV1 {
    /// Decodes recorded JSON after bounding its allocating fields.
    pub fn decode(value: &Value) -> rsi_files_protocol::Result<Self> {
        let entries = value
            .get("files")
            .and_then(Value::as_array)
            .ok_or(FilesError::Invalid)?;
        if entries.is_empty()
            || entries.len() > 8
            || entries.iter().any(|entry| {
                entry
                    .get("description")
                    .and_then(Value::as_str)
                    .is_none_or(|text| text.len() > 256)
            })
        {
            return Err(FilesError::Invalid);
        }
        let result = Self::deserialize(value).map_err(|_| FilesError::Invalid)?;
        result.validate()?;
        Ok(result)
    }
    /// Checks the durable value before rendering or resolving a recorded entry.
    pub fn validate(&self) -> rsi_files_protocol::Result<()> {
        self.size_near_limit().map(|_| ())
    }

    // Most declarations fit even with fully escaped descriptions and maximum u64 lengths.
    // Only an unusually long collection of paths needs its exact representation measured.
    fn size_near_limit(&self) -> rsi_files_protocol::Result<Option<usize>> {
        if self.version != 1 || self.files.is_empty() || self.files.len() > 8 {
            return Err(FilesError::Invalid);
        }
        let mut maximum = r#"{"version":1,"files":[]}"#.len();
        for file in &self.files {
            if file.path_hex.as_bytes().is_empty() || !valid_description(&file.description) {
                return Err(FilesError::Invalid);
            }
            maximum += r#",{"path_hex":"","description":"","length":18446744073709551615}"#.len()
                + file.path_hex.as_bytes().len() * 2
                + file.description.len() * 2;
        }
        if maximum <= MAXIMUM_PRESENTED_FILES_BYTES {
            return Ok(None);
        }
        let size = serde_json::to_vec(self)
            .map_err(|_| FilesError::Invalid)?
            .len();
        if size > MAXIMUM_PRESENTED_FILES_BYTES {
            return Err(FilesError::Invalid);
        }
        Ok(Some(size))
    }
}
fn valid_description(text: &str) -> bool {
    text.len() <= 256 && !text.chars().any(|character| {
        character.is_control() || matches!(character, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    files: Vec<Entry>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: Option<String>,
    path_hex: Option<RelativePath>,
    #[serde(default)]
    description: String,
}
pub(super) fn registration(files: Arc<dyn Files>) -> rsi_tools_protocol::Result<ToolRegistration> {
    Ok(ToolRegistration {
        output: None,
        definition: ToolDefinition::new("present", "Present one to eight existing regular workspace files to the user. Paths are cwd-relative UTF-8 or exact path_hex bytes. The user can open current file contents; this declaration does not freeze the bytes.", json!({
            "type":"object", "properties":{"files":{"type":"array","minItems":1,"maxItems":8,"items":{
                "type":"object","properties":{
                    "path":{"type":"string","minLength":1,"maxLength":MAXIMUM_FILE_PATH_BYTES},
                    "path_hex":{"type":"string","minLength":2,"maxLength":MAXIMUM_FILE_PATH_BYTES * 2},
                    "description":{"type":"string","maxLength":256}
                },"oneOf":[{"required":["path"]},{"required":["path_hex"]}],"additionalProperties":false
            }}},"required":["files"],"additionalProperties":false
        }))?.with_scheduling(ToolScheduling::ParallelSafe),
        run_policy: ToolRunPolicy::execution(std::time::Duration::from_secs(30)),
        executor: Arc::new(Present { files }),
    })
}
#[derive(Debug)]
struct Present {
    files: Arc<dyn Files>,
}
impl Present {
    async fn length(
        files: &dyn Files,
        binding: &FilesBinding,
        path: RelativePath,
        execution: &ToolExecution,
    ) -> rsi_files_protocol::Result<u64> {
        let opened = files
            .open(
                binding.clone(),
                path,
                FileKind::File,
                execution.cancellation.clone(),
            )
            .await?;
        let length = opened.length;
        files.release(binding, &opened.token)?;
        Ok(length)
    }
}
#[async_trait]
impl ToolExecutor for Present {
    async fn execute(
        &self,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let input: Input = match arguments.decode() {
            Ok(input) => input,
            Err(_) => return error(&FilesError::Invalid),
        };
        if input.files.is_empty() || input.files.len() > 8 {
            return error(&FilesError::Invalid);
        }
        let mut declared = PresentedFilesV1 {
            version: 1,
            files: Vec::with_capacity(input.files.len()),
        };
        for entry in input.files {
            let path = match (entry.path, entry.path_hex) {
                (Some(path), None) => RelativePath::new(path.as_bytes()),
                (None, Some(path)) => Ok(path),
                _ => Err(FilesError::Invalid),
            };
            let path = match path {
                Ok(path) if !path.as_bytes().is_empty() => path,
                _ => return error(&FilesError::Invalid),
            };
            declared.files.push(PresentedFile {
                path_hex: path,
                description: entry.description,
                length: 0,
            });
        }
        let mut near_limit = match declared.size_near_limit() {
            Ok(size) => size,
            Err(failure) => return error(&failure),
        };
        let scope = execution.workspace_read().await?;
        let cwd = scope
            .cwd()
            .strip_prefix(scope.workspace())
            .expect("validated workspace read scope");
        let prefix = cwd.as_os_str().as_encoded_bytes();
        #[cfg(windows)]
        let normalized: Vec<u8> = prefix
            .iter()
            .map(|&b| if b == b'\\' { b'/' } else { b })
            .collect();
        #[cfg(windows)]
        let prefix = normalized.as_slice();
        let prefix = match RelativePath::new(prefix) {
            Ok(prefix) => prefix,
            Err(failure) => return error(&failure),
        };
        let owner = ReadOwner {
            files: execution.files(&self.files)?,
            caller: FilesCaller::default(),
        };
        let binding = FilesBinding::new(
            owner.caller.clone(),
            &execution.call_id,
            "workspace-read",
            scope.workspace().to_owned(),
        )
        .map_err(|_| ToolError::Execution("invalid Files invocation binding".into()))?;
        for file in &mut declared.files {
            let path = match prefix.join_path(&file.path_hex) {
                Ok(path) => path,
                Err(failure) => return error(&failure),
            };
            file.length = match Self::length(owner.files.as_ref(), &binding, path, &execution).await
            {
                Ok(length) => length,
                Err(failure) => return error(&failure),
            };
            if let Some(size) = &mut near_limit {
                // The initial encoding already included one digit for the zero length.
                *size += file.length.checked_ilog10().unwrap_or(0) as usize;
                if *size > MAXIMUM_PRESENTED_FILES_BYTES {
                    return error(&FilesError::Invalid);
                }
            }
        }
        let mut text = String::new();
        for file in &declared.files {
            if !text.is_empty() {
                text.push('\n');
            }
            write!(
                text,
                "{} ({} bytes)",
                safe_tool_text(file.path_hex.as_bytes()),
                file.length
            )
            .expect("writing to a String");
            if !file.description.is_empty() {
                text.push_str(": ");
                text.push_str(&file.description);
            }
        }
        ToolResult::new(
            json!({"presented": declared}),
            vec![ToolContent::Text { text }],
            false,
        )
    }
}

#[cfg(test)]
mod description_tests {
    use super::*;

    #[test]
    fn encoded_declarations_fit_exactly_at_the_canonical_byte_limit() {
        let file = PresentedFile {
            path_hex: RelativePath::new(b"a").unwrap(),
            description: "界 \"\\".into(),
            length: 0,
        };
        let mut declared = PresentedFilesV1 {
            version: 1,
            files: vec![file; 5],
        };
        assert_eq!(declared.size_near_limit().unwrap(), None);
        for entry in &mut declared.files {
            entry.path_hex = RelativePath::new(&vec![b'a'; MAXIMUM_FILE_PATH_BYTES]).unwrap();
        }
        let encoded = |d: &PresentedFilesV1| serde_json::to_vec(d).unwrap().len();
        let excess = encoded(&declared) - MAXIMUM_PRESENTED_FILES_BYTES;
        let bytes = MAXIMUM_FILE_PATH_BYTES - excess.div_ceil(2);
        declared.files[0].path_hex = RelativePath::new(&vec![b'a'; bytes]).unwrap();
        if encoded(&declared) < MAXIMUM_PRESENTED_FILES_BYTES {
            declared.files[0].description.push('a');
        }
        assert_eq!(encoded(&declared), MAXIMUM_PRESENTED_FILES_BYTES);
        assert_eq!(
            declared.size_near_limit().unwrap(),
            Some(MAXIMUM_PRESENTED_FILES_BYTES)
        );
        assert!(PresentedFilesV1::decode(&serde_json::to_value(&declared).unwrap()).is_ok());
        declared.files[0].length = 9;
        assert!(declared.validate().is_ok());
        declared.files[0].length = 10;
        assert_eq!(encoded(&declared), MAXIMUM_PRESENTED_FILES_BYTES + 1);
        assert!(declared.validate().is_err());
        assert!(PresentedFilesV1::decode(&serde_json::to_value(&declared).unwrap()).is_err());
    }

    #[test]
    fn descriptions_preserve_joiners_and_normal_multilingual_text() {
        assert!(valid_description("报告 · 👩‍💻 · العربية"));
        for text in ["\u{202e}txt.exe", "\u{2066}hidden\u{2069}", "\n"] {
            assert!(!valid_description(text));
        }
    }
}
