#![allow(clippy::result_large_err)] // Failures retain the bounded fuzzy-match prefix.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use super::FileMode;

use super::file_update::derive_update;
use super::parser::ParsedOperation;
use super::{
    EngineFailure, MAXIMUM_PATCH_CONTENT_BYTES_TOTAL, MAXIMUM_PATCH_EFFECTS,
    MAXIMUM_PATCH_FAILURE_CODE_BYTES, MAXIMUM_PATCH_FAILURE_MESSAGE_BYTES,
    MAXIMUM_PATCH_FILE_BYTES, MAXIMUM_PATCH_FUZZY_MATCHES, MAXIMUM_PATCH_PATH_BYTES,
    MAXIMUM_PATCH_RESPONSE_BYTES, PatchEffect, PatchEffectKind, PatchFailure, PatchFuzzyMatch,
    PatchHelperResponse, PatchStatus, PreparedKind, PreparedOperation, Root, SafePath,
    VirtualContent,
};

type PreflightFailure = (EngineFailure, Vec<PatchFuzzyMatch>);
type PreflightResult<T> = Result<T, PreflightFailure>;

pub(super) fn preflight(
    root: &Root,
    operations: Vec<ParsedOperation>,
) -> Result<(Vec<PreparedOperation>, Vec<PatchFuzzyMatch>), PreflightFailure> {
    Preflight::new(root, operations.len()).run(operations)
}

struct Preflight<'a> {
    root: &'a Root,
    virtual_files: HashMap<SafePath, Option<VirtualContent>>,
    prepared: Vec<PreparedOperation>,
    fuzzy_matches: Vec<PatchFuzzyMatch>,
    content_bytes: usize,
    directories: DirectoryBudget,
}

impl<'a> Preflight<'a> {
    fn new(root: &'a Root, operation_count: usize) -> Self {
        Self {
            root,
            virtual_files: HashMap::new(),
            prepared: Vec::with_capacity(operation_count),
            fuzzy_matches: Vec::new(),
            content_bytes: 0,
            directories: DirectoryBudget::default(),
        }
    }

    fn run(
        mut self,
        operations: Vec<ParsedOperation>,
    ) -> Result<(Vec<PreparedOperation>, Vec<PatchFuzzyMatch>), PreflightFailure> {
        self.directories.effects = operations
            .iter()
            .map(|operation| {
                if matches!(
                    operation,
                    ParsedOperation::Update {
                        move_path: Some(_),
                        ..
                    }
                ) {
                    2
                } else {
                    1
                }
            })
            .sum();
        if self.directories.effects > MAXIMUM_PATCH_EFFECTS {
            return Err((effect_budget_failure(), Vec::new()));
        }
        for (index, operation) in operations.into_iter().enumerate() {
            let prepared = self.prepare_operation(index, operation)?;
            self.prepared.push(prepared);
        }
        validate_response_budget(&self.prepared, &self.fuzzy_matches)
            .map_err(|failure| (failure, Vec::new()))?;
        Ok((self.prepared, self.fuzzy_matches))
    }

    fn prepare_operation(
        &mut self,
        index: usize,
        operation: ParsedOperation,
    ) -> PreflightResult<PreparedOperation> {
        match operation {
            ParsedOperation::Add { path, content } => self.prepare_add(index, path, content),
            ParsedOperation::Delete { path } => self.prepare_delete(index, path),
            ParsedOperation::Update {
                path,
                move_path,
                chunks,
            } => self.prepare_update(index, path, move_path, &chunks),
        }
    }

    fn prepare_add(
        &mut self,
        index: usize,
        path: SafePath,
        content: Vec<u8>,
    ) -> PreflightResult<PreparedOperation> {
        if self.virtual_content(&path, index)?.is_some() {
            return Err(self.at(
                EngineFailure::new("already_exists", "add target already exists"),
                index,
                &path,
            ));
        }
        self.account_content(content.len(), index, &path)?;
        let (parent, prospective_directories) = self
            .root
            .parent_plan(&path, &mut self.directories)
            .map_err(|failure| self.at(failure, index, &path))?;
        self.virtual_files.insert(
            path.clone(),
            Some(VirtualContent {
                bytes: content.clone(),
                mode: FileMode::Added(index),
                identity: None,
            }),
        );
        Ok(PreparedOperation {
            index,
            path,
            expected: None,
            expected_mode: None,
            expected_identity: None,
            parent,
            content: Some(content),
            kind: PreparedKind::Add { reuse_mode: false },
            move_path: None,
            prospective_directories,
        })
    }

    fn prepare_delete(
        &mut self,
        index: usize,
        path: SafePath,
    ) -> PreflightResult<PreparedOperation> {
        let expected = self.required_content(&path, index, "delete target does not exist")?;
        self.account_content(expected.bytes.len(), index, &path)?;
        let parent = self
            .root
            .parent_identity(&path)
            .map_err(|failure| self.at(failure, index, &path))?;
        self.virtual_files.insert(path.clone(), None);
        Ok(PreparedOperation {
            index,
            path,
            expected: Some(expected.bytes),
            expected_mode: Some(expected.mode),
            expected_identity: expected.identity,
            parent,
            content: None,
            kind: PreparedKind::Delete,
            move_path: None,
            prospective_directories: Vec::new(),
        })
    }

    fn prepare_update(
        &mut self,
        index: usize,
        path: SafePath,
        move_path: Option<SafePath>,
        chunks: &[super::parser::UpdateChunk],
    ) -> PreflightResult<PreparedOperation> {
        let expected = self.required_content(&path, index, "update target does not exist")?;
        self.account_content(expected.bytes.len(), index, &path)?;
        let text = std::str::from_utf8(&expected.bytes).map_err(|_| {
            self.at(
                EngineFailure::new("non_utf8_file", "update target is not UTF-8"),
                index,
                &path,
            )
        })?;
        let content = derive_update(text, &path, chunks, index, &mut self.fuzzy_matches)
            .map_err(|failure| (failure, self.fuzzy_matches.clone()))?
            .into_bytes();
        self.account_content(content.len(), index, &path)?;
        let parent = self
            .root
            .parent_identity(&path)
            .map_err(|failure| self.at(failure, index, &path))?;
        let (kind, prospective_directories) =
            self.prepare_update_target(index, &path, move_path.as_ref(), &content, expected.mode)?;
        Ok(PreparedOperation {
            index,
            path,
            expected: Some(expected.bytes),
            expected_mode: Some(expected.mode),
            expected_identity: expected.identity,
            parent,
            content: Some(content),
            kind,
            move_path,
            prospective_directories,
        })
    }

    fn prepare_update_target(
        &mut self,
        index: usize,
        path: &SafePath,
        destination: Option<&SafePath>,
        content: &[u8],
        mode: FileMode,
    ) -> PreflightResult<(PreparedKind, Vec<Arc<str>>)> {
        let Some(destination) = destination else {
            self.virtual_files.insert(
                path.clone(),
                Some(VirtualContent {
                    bytes: content.to_vec(),
                    mode,
                    identity: None,
                }),
            );
            return Ok((PreparedKind::Update, Vec::new()));
        };
        if destination == path {
            return Err(self.at(
                EngineFailure::new(
                    "invalid_move",
                    "move destination must differ from the source",
                ),
                index,
                path,
            ));
        }
        if self.virtual_content(destination, index)?.is_some() {
            return Err(self.at(
                EngineFailure::new("already_exists", "move destination already exists"),
                index,
                destination,
            ));
        }
        let (destination_parent, prospective_directories) = self
            .root
            .parent_plan(destination, &mut self.directories)
            .map_err(|failure| self.at(failure, index, destination))?;
        self.virtual_files.insert(path.clone(), None);
        self.virtual_files.insert(
            destination.clone(),
            Some(VirtualContent {
                bytes: content.to_vec(),
                mode,
                identity: None,
            }),
        );
        Ok((
            PreparedKind::Move { destination_parent },
            prospective_directories,
        ))
    }

    fn required_content(
        &mut self,
        path: &SafePath,
        index: usize,
        missing_message: &str,
    ) -> PreflightResult<VirtualContent> {
        self.virtual_content(path, index)?.ok_or_else(|| {
            self.at(
                EngineFailure::new("not_found", missing_message),
                index,
                path,
            )
        })
    }

    fn virtual_content(
        &mut self,
        path: &SafePath,
        index: usize,
    ) -> PreflightResult<Option<VirtualContent>> {
        // Each successful preflight operation replaces its input in the virtual tree.
        if let Some(content) = self.virtual_files.remove(path) {
            if let Some(VirtualContent {
                mode: FileMode::Added(add),
                ..
            }) = &content
                && let PreparedKind::Add { reuse_mode } = &mut self.prepared[*add].kind
            {
                *reuse_mode = true;
            }
            return Ok(content);
        }
        self.root
            .read_optional(path)
            .map_err(|failure| self.at(failure, index, path))
    }

    fn account_content(
        &mut self,
        bytes: usize,
        index: usize,
        path: &SafePath,
    ) -> PreflightResult<()> {
        account_content(&mut self.content_bytes, bytes)
            .map_err(|failure| self.at(failure, index, path))
    }

    fn at(&self, failure: EngineFailure, index: usize, path: &SafePath) -> PreflightFailure {
        (failure.at(index, path), self.fuzzy_matches.clone())
    }
}

#[derive(Default)]
pub(super) struct DirectoryBudget {
    effects: usize,
    text_bytes: usize,
    paths: BTreeSet<Arc<str>>,
}

impl DirectoryBudget {
    pub(super) fn admit(&mut self, path: &str) -> Result<Arc<str>, EngineFailure> {
        if let Some(existing) = self.paths.get(path) {
            return Ok(Arc::clone(existing));
        }
        if self.effects >= MAXIMUM_PATCH_EFFECTS
            || path.len() > MAXIMUM_PATCH_EFFECTS * MAXIMUM_PATCH_PATH_BYTES - self.text_bytes
        {
            return Err(effect_budget_failure());
        }
        let owned: Arc<str> = Arc::from(path);
        self.effects += 1;
        self.text_bytes += path.len();
        self.paths.insert(Arc::clone(&owned));
        Ok(owned)
    }
}

fn effect_budget_failure() -> EngineFailure {
    EngineFailure::new(
        "effect_budget",
        format!("patch may produce more than {MAXIMUM_PATCH_EFFECTS} filesystem effects"),
    )
}

fn validate_response_budget(
    prepared: &[PreparedOperation],
    fuzzy_matches: &[PatchFuzzyMatch],
) -> Result<(), EngineFailure> {
    if fuzzy_matches.len() > MAXIMUM_PATCH_FUZZY_MATCHES {
        return Err(EngineFailure::new(
            "response_budget",
            format!("patch may report more than {MAXIMUM_PATCH_FUZZY_MATCHES} fuzzy matches"),
        ));
    }
    let effects = projected_effects(prepared)?;
    let response = PatchHelperResponse {
        status: PatchStatus::Partial,
        delta_exact: true,
        effects,
        fuzzy_matches: fuzzy_matches.to_vec(),
        evidence: super::evidence::PatchEvidence {
            omitted: true,
            ..Default::default()
        },
        failure: Some(PatchFailure {
            operation: Some(usize::MAX),
            hunk: Some(usize::MAX),
            code: "\0".repeat(MAXIMUM_PATCH_FAILURE_CODE_BYTES),
            message: "\0".repeat(MAXIMUM_PATCH_FAILURE_MESSAGE_BYTES),
            path: Some("\0".repeat(MAXIMUM_PATCH_PATH_BYTES)),
        }),
    };
    if !response.fits_capture()
        || serde_json::to_vec(&response).map_or(true, |bytes| {
            bytes.len() + super::evidence::MAXIMUM_EVIDENCE_BYTES > MAXIMUM_PATCH_RESPONSE_BYTES
        })
    {
        return Err(EngineFailure::new(
            "response_budget",
            format!(
                "patch effect metadata cannot fit the {MAXIMUM_PATCH_RESPONSE_BYTES}-byte helper response"
            ),
        ));
    }
    Ok(())
}

fn projected_effects(prepared: &[PreparedOperation]) -> Result<Vec<PatchEffect>, EngineFailure> {
    let mut directories = BTreeMap::new();
    let mut effects = Vec::new();
    for operation in prepared {
        for directory in &operation.prospective_directories {
            directories
                .entry(directory.clone())
                .or_insert(operation.index);
        }
        let effect = |kind: PatchEffectKind,
                      path: &SafePath,
                      bytes_before: Option<usize>,
                      bytes_after: Option<usize>| PatchEffect {
            operation: operation.index,
            kind,
            path: path.text.clone(),
            bytes_before,
            bytes_after,
        };
        match &operation.kind {
            PreparedKind::Add { .. } => effects.push(effect(
                PatchEffectKind::Add,
                &operation.path,
                None,
                operation.content.as_ref().map(Vec::len),
            )),
            PreparedKind::Update => effects.push(effect(
                PatchEffectKind::Update,
                &operation.path,
                operation.expected.as_ref().map(Vec::len),
                operation.content.as_ref().map(Vec::len),
            )),
            PreparedKind::Move { .. } => {
                effects.push(effect(
                    PatchEffectKind::MoveWrite,
                    operation.move_path.as_ref().expect("move has destination"),
                    None,
                    operation.content.as_ref().map(Vec::len),
                ));
                effects.push(effect(
                    PatchEffectKind::MoveDelete,
                    &operation.path,
                    operation.expected.as_ref().map(Vec::len),
                    None,
                ));
            }
            PreparedKind::Delete => effects.push(effect(
                PatchEffectKind::Delete,
                &operation.path,
                operation.expected.as_ref().map(Vec::len),
                None,
            )),
        }
    }
    effects.extend(
        directories
            .into_iter()
            .map(|(path, operation)| PatchEffect {
                operation,
                kind: PatchEffectKind::Mkdir,
                path: path.to_string(),
                bytes_before: None,
                bytes_after: None,
            }),
    );
    if effects.len() > MAXIMUM_PATCH_EFFECTS {
        return Err(EngineFailure::new(
            "effect_budget",
            format!("patch may produce more than {MAXIMUM_PATCH_EFFECTS} filesystem effects"),
        ));
    }
    Ok(effects)
}

fn account_content(total: &mut usize, bytes: usize) -> Result<(), EngineFailure> {
    if bytes > MAXIMUM_PATCH_FILE_BYTES {
        return Err(EngineFailure::new(
            "file_too_large",
            format!("file exceeds {MAXIMUM_PATCH_FILE_BYTES} bytes"),
        ));
    }
    *total = total
        .checked_add(bytes)
        .ok_or_else(|| EngineFailure::new("content_budget", "content budget overflow"))?;
    if *total > MAXIMUM_PATCH_CONTENT_BYTES_TOTAL {
        return Err(EngineFailure::new(
            "content_budget",
            format!("patch content exceeds {MAXIMUM_PATCH_CONTENT_BYTES_TOTAL} aggregate bytes"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod admission_tests {
    use super::*;

    #[test]
    fn directory_discovery_stops_before_retention_and_shares_sibling_prefixes() {
        let directory = tempfile::tempdir().unwrap();
        let root = Root::open(directory.path()).unwrap();
        let mut budget = DirectoryBudget {
            effects: 64,
            ..DirectoryBudget::default()
        };
        let path = SafePath::parse(&format!("{}000", "a/".repeat(8190))).unwrap();
        assert_eq!(
            root.parent_plan(&path, &mut budget).unwrap_err().code,
            "effect_budget"
        );
        assert_eq!(budget.paths.len(), 704);
        assert_eq!(budget.text_bytes, 704 * 704);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
        let first = budget.admit("a/a").unwrap();
        let second = budget.admit("a/a").unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(budget.effects, MAXIMUM_PATCH_EFFECTS);
        assert_eq!(budget.admit("different").unwrap_err().code, "effect_budget");
        assert_eq!(budget.paths.len(), 704);
    }
}
