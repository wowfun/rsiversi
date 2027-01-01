use rsi_meta_profile::{
    Profile, ProfileCompiler, ProfileEntry, ProfileEnvironment, ProfileError, ProfileFragment,
    ProfileGroup, ProfileLimits, ProfileNode, ProfilePatch, ProfileProgram, ProfileStep,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn environment(root: &std::path::Path) -> ProfileEnvironment {
    ProfileEnvironment::new(
        root.join("config"),
        root.join("data"),
        root.join("state"),
        root.join("cache"),
        root.join("tmp"),
        "linux-x86_64",
        BTreeMap::from([
            ("enabled".to_owned(), json!(true)),
            ("value".to_owned(), json!(2)),
        ]),
    )
    .unwrap()
}

#[test]
fn inspection_attributes_includes_and_parent_patches_without_changing_identity() {
    use rsi_meta_profile::ProfileLayer;
    let temp = tempfile::tempdir().unwrap();
    let child = temp.path().join("child.toml");
    let root = temp.path().join("profile.toml");
    std::fs::write(
        &child,
        r#"format = 1
[[steps]]
kind = "group"
id = "group"
[[steps.nodes]]
kind = "plugin"
id = "leaf"
plugin = "test.child"
"#,
    )
    .unwrap();
    std::fs::write(
        &root,
        r#"format = 1
[[steps]]
kind = "include"
path = "child.toml"
[[steps]]
kind = "patch"
target = "group"
enabled = false
[[steps]]
kind = "patch"
target = "leaf"
config = { value = "private-test-value" }
"#,
    )
    .unwrap();
    let compiler = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default());
    let program = ProfileProgram::from_file(&root);
    let regular = compiler.compile(&program).unwrap();
    let (inspected, origins) = compiler.compile_for_inspection(&program).unwrap();
    assert_eq!(inspected, regular);
    let leaf = &origins.nodes["leaf"];
    let group = &origins.nodes["group"];
    assert_eq!(
        origins.layers[leaf.declared_by],
        ProfileLayer::File(child.canonicalize().unwrap())
    );
    assert_eq!(
        origins.layers[leaf.config_from.unwrap()],
        ProfileLayer::File(root.canonicalize().unwrap())
    );
    assert_eq!(group.enabled_from, leaf.config_from.unwrap());
    assert_eq!(leaf.disabled_by.as_deref(), Some("group"));
    assert!(
        !serde_json::to_string(&origins)
            .unwrap()
            .contains("private-test-value")
    );
}

#[test]
fn frozen_data_and_scratch_paths_are_visible_and_change_source_identity() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("paths.toml");
    std::fs::write(
        &source,
        r##"format = 1
[[steps]]
kind = "plugin"
id = "paths"
plugin = "test.paths"
config_rhai = "#{ data: paths.data, tmp: paths.tmp }"
"##,
    )
    .unwrap();
    let compile = |data: &str, tmp: &str| {
        let environment = ProfileEnvironment::new(
            root.path().join("config"),
            root.path().join(data),
            root.path().join("state"),
            root.path().join("cache"),
            root.path().join(tmp),
            "test",
            BTreeMap::new(),
        )
        .unwrap();
        ProfileCompiler::new(environment, ProfileLimits::default())
            .compile(&ProfileProgram::from_file(&source))
            .unwrap()
    };
    let original = compile("data", "tmp");
    assert_eq!(
        original.leaves()[0].config(),
        &json!({
            "data": root.path().join("data"), "tmp": root.path().join("tmp"),
        })
    );
    assert_ne!(
        original.source_digest(),
        compile("other-data", "tmp").source_digest()
    );
    assert_ne!(
        original.source_digest(),
        compile("data", "other-tmp").source_digest()
    );
}

#[test]
fn environment_admission_rejects_deep_defines_without_copying_their_contents() {
    let mut literal = Value::Null;
    // Count the root defines object and the innermost null.
    for _ in 2..rsi_meta::MAXIMUM_JSON_DEPTH {
        literal = Value::Array(vec![literal]);
    }
    let environment = |literal| {
        ProfileEnvironment::without_paths("linux", BTreeMap::from([("deep".into(), literal)]))
            .unwrap()
    };
    let limits = ProfileLimits::default();
    environment(literal.clone()).validate(&limits).unwrap();
    literal = Value::Array(vec![literal]);
    assert!(matches!(
        environment(literal.clone()).validate(&limits),
        Err(ProfileError::InvalidProgram(error)) if error.contains("maximum JSON depth")
    ));
    for _ in rsi_meta::MAXIMUM_JSON_DEPTH..4_096 {
        literal = Value::Array(vec![literal]);
    }
    assert!(matches!(
        environment(literal).validate(&limits),
        Err(ProfileError::InvalidProgram(error)) if error.contains("maximum JSON depth")
    ));
}

#[test]
fn environment_admission_counts_the_outer_map_and_checks_nested_numbers() {
    let validate = |defines, maximum_config_bytes| {
        ProfileEnvironment::without_paths("linux", defines)
            .unwrap()
            .validate(&ProfileLimits {
                maximum_config_bytes,
                ..ProfileLimits::default()
            })
    };
    let defines = BTreeMap::from([
        ("a".into(), json!({"q": ["\n", -11]})),
        ("名\\\"\u{1f}".into(), json!(false)),
    ]);
    let exact = serde_json::to_vec(&defines).unwrap().len();
    validate(defines.clone(), exact).unwrap();
    validate(BTreeMap::new(), 2).unwrap();
    for result in [validate(defines, exact - 1), validate(BTreeMap::new(), 1)] {
        assert!(matches!(
            result,
            Err(ProfileError::CapacityExceeded {
                resource: "config bytes",
                ..
            })
        ));
    }
    for unsupported in [json!(0.5), json!(u64::MAX)] {
        let invalid = BTreeMap::from([("a".into(), json!({"q": [unsupported]}))]);
        for maximum in [1, 64] {
            assert!(matches!(
                validate(invalid.clone(), maximum),
                Err(ProfileError::InvalidEnvironment(_))
            ));
        }
    }
}

#[test]
fn compiled_entries_share_the_source_until_a_patch_replaces_its_value() {
    let source = ProfileEntry::new("leaf", "fixture", json!({"payload": "x".repeat(4096)}));
    let program = ProfileProgram::from_profile(Profile::new([source.clone()]));
    let compiler = ProfileCompiler::new(
        ProfileEnvironment::without_paths("test", BTreeMap::new()).unwrap(),
        ProfileLimits::default(),
    );
    let original = compiler.compile(&program).unwrap();
    assert!(std::ptr::eq(original.leaves()[0].config(), source.config()));
    let patched = compiler
        .compile(&program.clone().with_launch_patches(vec![
            ProfilePatch::ReplaceConfig {
                target: "leaf".into(),
                config: json!({"now": 1}),
            },
            ProfilePatch::ReplaceConfig {
                target: "leaf".into(),
                config: json!({"now": 2}),
            },
        ]))
        .unwrap();
    assert_eq!(patched.leaves()[0].config(), &json!({"now": 2}));
    assert!(std::ptr::eq(
        patched.leaves()[0].config(),
        patched.clone().leaves()[0].config()
    ));
    assert_eq!(compiler.compile(&program).unwrap(), original);
    assert_eq!(source.config()["payload"].as_str().unwrap().len(), 4096);
}

#[test]
fn the_compiler_rejects_deep_literals_before_encoding_the_source() {
    let mut literal = Value::Null;
    for _ in 0..4_096 {
        literal = Value::Array(vec![literal]);
    }
    let compiler = ProfileCompiler::new(
        ProfileEnvironment::without_paths("test", BTreeMap::new()).unwrap(),
        ProfileLimits::default(),
    );
    let entry = ProfileEntry::new("leaf", "fixture", literal);
    let profile = Profile::new([entry.clone()]);
    let linked = ProfileFragment::new("linked", [entry]);
    for program in [
        ProfileProgram::from_profile(profile),
        ProfileProgram::from_profile(Profile::default()).with_linked_fragments(vec![linked]),
    ] {
        assert!(matches!(
            compiler.compile(&program),
            Err(ProfileError::InvalidProgram(error)) if error.contains("maximum JSON depth")
        ));
    }
}

#[test]
fn literal_configurations_admit_their_exact_compact_encoding() {
    for value in [
        Value::Null,
        json!(true),
        json!(false),
        json!(""),
        json!([]),
        json!({}),
        json!("\"\\\n世界"),
    ] {
        let exact = serde_json::to_vec(&value).unwrap().len();
        let program = ProfileProgram::from_profile(Profile::new([ProfileEntry::new(
            "leaf",
            "fixture",
            value.clone(),
        )]));
        let compile = |maximum_config_bytes| {
            ProfileCompiler::new(
                ProfileEnvironment::without_paths("test", BTreeMap::new()).unwrap(),
                ProfileLimits {
                    maximum_config_bytes,
                    ..ProfileLimits::default()
                },
            )
            .compile(&program)
        };
        assert_eq!(compile(exact).unwrap().leaves()[0].config(), &value);
        assert!(
            matches!(compile(exact - 1), Err(ProfileError::CapacityExceeded {
            resource: "config bytes",
            maximum
        }) if maximum == exact - 1)
        );
    }
}

#[test]
fn live_configuration_admission_bounds_expansion_and_returns_replaced_charges() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("profile.toml");
    let compiler = ProfileCompiler::new(
        ProfileEnvironment::new(
            temp.path(),
            temp.path(),
            temp.path(),
            temp.path(),
            temp.path(),
            "linux-x86_64",
            BTreeMap::from([("payload".into(), json!("x".repeat(70)))]),
        )
        .unwrap(),
        ProfileLimits {
            maximum_config_bytes: 128,
            ..ProfileLimits::default()
        },
    );
    let leaf = |id| {
        format!(
            "[[steps]]\nkind='plugin'\nid='p{id}'\nplugin='test'\nconfig_rhai='defines.payload'\n"
        )
    };
    let shrink = |id| format!("[[steps]]\nkind='patch'\ntarget='p{id}'\nconfig_json='null'\n");
    // The ordered program can exceed the final 128-byte budget and then shrink.
    std::fs::write(
        &root,
        format!("format=1\n{}{}{}{}", leaf(0), leaf(1), shrink(0), shrink(1)),
    )
    .unwrap();
    compiler.compile(&ProfileProgram::from_file(&root)).unwrap();
    // A replaced null takes four bytes. The other string includes its two quotes.
    let compile_with_string = |length| {
        let source = format!(
            "format=1\n{}{}[[steps]]\nkind='plugin'\nid='kept'\nplugin='test'\nconfig='{}'\n",
            leaf(0),
            shrink(0),
            "x".repeat(length),
        );
        std::fs::write(&root, source).unwrap();
        compiler.compile(&ProfileProgram::from_file(&root))
    };
    assert_eq!(compile_with_string(122).unwrap().leaves().len(), 2);
    assert!(matches!(
        compile_with_string(123),
        Err(ProfileError::CapacityExceeded {
            resource: "resolved config bytes",
            maximum: 128,
        })
    ));
    // Credit from each replacement admits a later leaf instead of charging history.
    let mut source = String::from("format=1\n");
    for id in 0..12 {
        source.push_str(&leaf(id));
        source.push_str(&shrink(id));
    }
    std::fs::write(&root, source).unwrap();
    compiler.compile(&ProfileProgram::from_file(&root)).unwrap();
    // Four expanded leaves exceed the 256-byte working allowance before patches.
    std::fs::write(
        &root,
        format!(
            "format=1\n{}{}",
            (0..4).map(leaf).collect::<String>(),
            (0..4).map(shrink).collect::<String>()
        ),
    )
    .unwrap();
    assert!(matches!(
        compiler.compile(&ProfileProgram::from_file(&root)),
        Err(ProfileError::CapacityExceeded {
            resource: "live config bytes",
            maximum: 256
        })
    ));
}

#[test]
fn immutable_source_publication_survives_program_clones_and_compilation() {
    let temp = tempfile::tempdir().unwrap();
    let lease = std::sync::Arc::new("publication");
    let observation = std::sync::Arc::downgrade(&lease);
    let program = ProfileProgram::from_profile(Profile::default()).with_source_lease(lease);
    let retained = program.clone();
    drop(program);
    let compiler = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default());
    compiler.compile(&retained).unwrap();
    assert!(observation.upgrade().is_some());
    drop(retained);
    assert!(observation.upgrade().is_none());
}

#[test]
fn source_observation_can_be_disabled_without_disabling_explicit_reload() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root.toml");
    let child = temp.path().join("child.toml");
    std::fs::write(
        &root,
        "format=1\n[[steps]]\nkind='include'\npath='child.toml'\n[[steps]]\nkind='include'\npath='child.toml'\n",
    )
    .unwrap();
    std::fs::write(&child, "format=1\n").unwrap();
    let compiler = ProfileCompiler::new(
        environment(temp.path()),
        ProfileLimits {
            maximum_source_files: 2,
            ..ProfileLimits::default()
        },
    );
    let watched = ProfileProgram::from_file(&root);
    let manual = watched.clone().with_source_watch(false);
    let before = compiler.compile(&manual).unwrap();
    assert!(before.watch_paths().is_empty());
    let child_identity = std::fs::canonicalize(&child).unwrap();
    assert!(before.source_fingerprint(&child_identity).is_some());
    assert_eq!(
        compiler.compile(&watched).unwrap().watch_paths(),
        [
            child_identity.clone(),
            std::fs::canonicalize(&root).unwrap()
        ]
    );
    std::fs::write(&child, "format=1\n# explicit next source\n").unwrap();
    let after = compiler.compile(&manual).unwrap();
    assert_ne!(before.source_digest(), after.source_digest());
    assert_ne!(
        before.source_fingerprint(&child_identity),
        after.source_fingerprint(&child_identity)
    );
    assert!(after.watch_paths().is_empty());
    let old = before.into_file_sources();
    let current = after.into_file_sources();
    assert_eq!(old.len(), 2);
    let limits = ProfileLimits::default();
    assert_eq!(
        old.iter().filter(|file| !file.unchanged(&limits)).count(),
        1
    );
    assert!(current.iter().all(|file| file.unchanged(&limits)));
}

#[test]
fn named_isolation_accepts_all_lanes_and_bounds_the_complete_disabled_tree() {
    use rsi_meta_profile::{IsolationLane, IsolationSpec};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("named.toml");
    let source = r#"format = 1
[[steps]]
kind = "group"
id = "g"
[steps.isolation]
local = ["fresh", { key = "shared", label = "label" }]
events = [{ key = "shared", label = "label" }]
portable = [{ key = "shared", label = "label" }]
[[steps.nodes]]
kind = "plugin"
id = "leaf"
plugin = "probe"
"#;
    std::fs::write(&path, source).unwrap();
    let compiler = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default());
    let program = ProfileProgram::from_file(&path);
    let candidate = compiler.compile(&program).unwrap();
    let spec = &candidate.leaves()[0].isolations()[0];
    assert_eq!(spec.local(), ["fresh"]);
    assert_eq!(
        spec.named()
            .iter()
            .map(rsi_meta_profile::NamedIsolation::lane)
            .collect::<Vec<_>>(),
        [
            IsolationLane::Local,
            IsolationLane::Event,
            IsolationLane::Portable
        ]
    );
    for invalid in [
        source.replace("key = \"shared\", label", "key = \"fresh\", label"),
        source.replace("local = [", "local = [\"fresh\", "),
        source.replace("events = [", "events = [\"repeat\", \"repeat\", "),
        source.replace(
            "portable = [",
            "portable = [{key=\"shared\",label=\"other\"}, ",
        ),
        source.replace("label = \"label\"", "label = \"\""),
        source.replace("label = \"label\"", "label = \"label\", unknown = true"),
    ] {
        std::fs::write(&path, invalid).unwrap();
        assert!(compiler.compile(&program).is_err());
    }
    let disabled = ProfileProgram::from_profile(Profile::default()).with_linked_fragments(vec![
        ProfileFragment::program(
            "disabled",
            ["a", "b"].map(|id| {
                ProfileStep::Node(ProfileNode::Group(
                    ProfileGroup::new(id, []).enabled(false).isolation(
                        IsolationSpec::default().with_named(IsolationLane::Local, "key", "label"),
                    ),
                ))
            }),
        ),
    ]);
    let bounded = ProfileCompiler::new(
        environment(temp.path()),
        ProfileLimits {
            maximum_isolation_bindings: 1,
            ..ProfileLimits::default()
        },
    );
    assert!(matches!(
        bounded.compile(&disabled),
        Err(ProfileError::CapacityExceeded {
            resource: "isolation bindings",
            maximum: 1
        })
    ));
}

#[test]
fn isolation_admission_counts_the_final_disabled_subtree_after_patches() {
    use rsi_meta_profile::IsolationSpec;
    let key = || IsolationSpec::new(["key".into()], [], []);
    let nested = ProfileNode::Group(ProfileGroup::new("nested", []).isolation(key()));
    let parent = ProfileGroup::new("parent", [nested])
        .isolation(key())
        .enabled(false);
    let program = ProfileProgram::from_profile(Profile::program([ProfileStep::Node(
        ProfileNode::Group(parent),
    )]));
    let compiler = ProfileCompiler::new(
        ProfileEnvironment::without_paths("test", BTreeMap::new()).unwrap(),
        ProfileLimits {
            maximum_isolation_bindings: 1,
            ..ProfileLimits::default()
        },
    );
    let replace = |isolation| ProfilePatch::ReplaceIsolation {
        target: "parent".into(),
        isolation,
    };
    let shrink = replace(IsolationSpec::default());
    assert!(
        compiler
            .compile(&program.clone().with_launch_patches([shrink.clone()]))
            .unwrap()
            .leaves()
            .is_empty()
    );
    assert!(matches!(
        compiler.compile(&program.with_launch_patches([shrink, replace(key())])),
        Err(ProfileError::CapacityExceeded {
            resource: "isolation bindings",
            maximum: 1
        })
    ));
}

#[test]
fn rhai_defines_accept_exact_i64_and_reject_every_inexact_json_number() {
    let temp = tempfile::tempdir().unwrap();
    for value in [
        json!(i64::MIN),
        json!(i64::MAX),
        json!(9_007_199_254_740_993_i64),
    ] {
        let environment = ProfileEnvironment::new(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("state"),
            temp.path().join("cache"),
            temp.path().join("tmp"),
            "test",
            BTreeMap::from([("value".to_owned(), value.clone())]),
        )
        .unwrap();
        environment.validate(&ProfileLimits::default()).unwrap();
    }

    for value in [
        json!(0.1),
        json!(0.5),
        json!(-0.0),
        serde_json::from_str::<Value>("1e2").unwrap(),
        json!(u64::MAX),
        json!({"nested": [1, 0.25]}),
    ] {
        let environment = ProfileEnvironment::new(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("state"),
            temp.path().join("cache"),
            temp.path().join("tmp"),
            "test",
            BTreeMap::from([("value".to_owned(), value.clone())]),
        )
        .unwrap();
        let diagnostic = environment
            .validate(&ProfileLimits::default())
            .unwrap_err()
            .to_string();
        assert!(!diagnostic.contains(&value.to_string()));
        assert!(diagnostic.contains("signed 64-bit integers"));
    }
}

#[test]
fn linked_program_root_and_launch_patches_execute_left_to_right() {
    let temp = tempfile::tempdir().unwrap();
    let linked = ProfileFragment::program(
        "linked",
        [ProfileStep::Node(ProfileNode::Group(ProfileGroup::new(
            "group",
            [ProfileNode::Plugin(ProfileEntry::new(
                "linked-leaf",
                "linked.plugin",
                json!({"layer": "linked"}),
            ))],
        )))],
    );
    let program = ProfileProgram::from_profile(Profile::new([ProfileEntry::new(
        "root-leaf",
        "root.plugin",
        json!({"value": 1}),
    )]))
    .with_linked_fragments(vec![linked])
    .with_launch_patches(vec![
        ProfilePatch::ReplaceConfig {
            target: "root-leaf".to_owned(),
            config: json!({"value": 2}),
        },
        ProfilePatch::Append {
            target: "group".to_owned(),
            nodes: vec![ProfileNode::Plugin(ProfileEntry::new(
                "launched",
                "launch.plugin",
                Value::Null,
            ))],
        },
    ]);
    let candidate = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
        .compile(&program)
        .unwrap();
    let ids = candidate
        .leaves()
        .iter()
        .map(|leaf| leaf.id().as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["linked-leaf", "launched", "root-leaf"]);
    assert_eq!(candidate.leaves()[2].config(), &json!({"value": 2}));
}

#[test]
fn patches_resolve_the_existing_target_before_evaluating_new_inputs() {
    let temp = tempfile::tempdir().unwrap();
    let compiler = ProfileCompiler::new(
        ProfileEnvironment::without_paths("linux", BTreeMap::new()).unwrap(),
        ProfileLimits {
            maximum_config_bytes: 4,
            ..ProfileLimits::default()
        },
    );
    for patch in [
        ProfilePatch::ReplaceConfig {
            target: "missing".into(),
            config: json!("too large"),
        },
        ProfilePatch::Append {
            target: "missing".into(),
            nodes: vec![ProfileNode::Plugin(ProfileEntry::new(
                "missing",
                "test",
                json!("too large"),
            ))],
        },
    ] {
        let program =
            ProfileProgram::from_profile(Profile::default()).with_launch_patches(vec![patch]);
        assert!(matches!(compiler.compile(&program),
            Err(ProfileError::MissingPatchTarget { target }) if target == "missing"));
    }
    let path = temp.path().join("invalid.toml");
    std::fs::write(
        &path,
        r#"format = 1
[[steps]]
kind = "patch"
target = "missing"
config_rhai = "never_called()"
"#,
    )
    .unwrap();
    assert!(matches!(
        compiler.compile(&ProfileProgram::from_file(path)),
        Err(ProfileError::MissingPatchTarget { target }) if target == "missing"
    ));
}

#[test]
fn patches_follow_appended_siblings_through_their_own_groups() {
    let leaf = |id| ProfileNode::Plugin(ProfileEntry::new(id, "test", Value::Null));
    let group = |id, nodes| ProfileNode::Group(ProfileGroup::new(id, nodes));
    let source = Profile::program([
        ProfileStep::Node(leaf("before")),
        ProfileStep::Node(group("root", vec![leaf("first")])),
        ProfileStep::Node(leaf("after")),
    ]);
    let program = ProfileProgram::from_profile(source).with_launch_patches(vec![
        ProfilePatch::Append {
            target: "root".into(),
            nodes: vec![group("nested", vec![leaf("inner")])],
        },
        ProfilePatch::Append {
            target: "root".into(),
            nodes: vec![leaf("last")],
        },
        ProfilePatch::Append {
            target: "nested".into(),
            nodes: vec![leaf("appended")],
        },
        ProfilePatch::ReplaceConfig {
            target: "appended".into(),
            config: json!(12),
        },
        ProfilePatch::SetEnabled {
            target: "inner".into(),
            enabled: false,
        },
        ProfilePatch::SetEnabled {
            target: "after".into(),
            enabled: false,
        },
    ]);
    let compiler = ProfileCompiler::new(
        ProfileEnvironment::without_paths("linux", BTreeMap::new()).unwrap(),
        ProfileLimits::default(),
    );
    let candidate = compiler.compile(&program).unwrap();
    let leaves = candidate.leaves();
    assert_eq!(
        leaves.iter().map(|p| p.id().as_str()).collect::<Vec<_>>(),
        ["before", "first", "appended", "last"]
    );
    assert_eq!(leaves[2].config(), &json!(12));
    assert_eq!(leaves[3].config(), &Value::Null);
}

#[test]
fn oversized_groups_and_appends_fail_before_the_first_child_is_evaluated() {
    let child = |id| ProfileNode::Plugin(ProfileEntry::new(id, "test", json!("oversized")));
    for append in [false, true] {
        let mut nodes = vec![child("one"), child("two")];
        let root = ProfileGroup::new(
            "parent",
            if append {
                vec![]
            } else {
                std::mem::take(&mut nodes)
            },
        );
        let mut steps = vec![ProfileStep::Node(ProfileNode::Group(root))];
        if append {
            steps.push(ProfileStep::Patch(ProfilePatch::Append {
                target: "parent".into(),
                nodes,
            }));
        }
        let compiler = ProfileCompiler::new(
            ProfileEnvironment::without_paths("linux", BTreeMap::new()).unwrap(),
            ProfileLimits {
                maximum_nodes: 2,
                maximum_config_bytes: 4,
                ..ProfileLimits::default()
            },
        );
        assert!(matches!(
            compiler.compile(&ProfileProgram::from_profile(Profile::program(steps))),
            Err(ProfileError::CapacityExceeded {
                resource: "Profile nodes",
                maximum: 2
            })
        ));
    }
}

#[test]
fn document_steps_share_one_allowance_with_includes_and_launch_patches() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("app.toml");
    std::fs::write(
        &file,
        "format=1\n[[steps]]\nkind='include'\npath='included.toml'",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("included.toml"),
        "format=1\n[[steps]]\nkind='plugin'\nid='second'\nplugin='test'",
    )
    .unwrap();
    let program = ProfileProgram::from_file(file)
        .with_linked_fragments(vec![ProfileFragment::new(
            "base",
            [ProfileEntry::new("first", "test", Value::Null)],
        )])
        .with_launch_patches(vec![ProfilePatch::SetEnabled {
            target: "first".into(),
            enabled: false,
        }]);
    let compile = |maximum_steps| {
        ProfileCompiler::new(
            environment(dir.path()),
            ProfileLimits {
                maximum_steps,
                ..ProfileLimits::default()
            },
        )
        .compile(&program)
    };
    assert_eq!(compile(4).unwrap().leaves()[0].id().as_str(), "second");
    assert!(matches!(
        compile(3),
        Err(ProfileError::CapacityExceeded {
            resource: "Profile steps",
            maximum: 3
        })
    ));
}

#[test]
fn nested_group_widths_preserve_later_sibling_reservations() {
    let build = |maximum_nodes| {
        let child = |id| ProfileNode::Plugin(ProfileEntry::new(id, "test", Value::Null));
        let root = ProfileNode::Group(ProfileGroup::new(
            "parent",
            [
                ProfileNode::Group(ProfileGroup::new("nested", [child("inside")])),
                child("sibling"),
            ],
        ));
        ProfileCompiler::new(
            ProfileEnvironment::without_paths("linux", BTreeMap::new()).unwrap(),
            ProfileLimits {
                maximum_nodes,
                ..ProfileLimits::default()
            },
        )
        .compile(&ProfileProgram::from_profile(Profile::program([
            ProfileStep::Node(root),
        ])))
    };
    assert!(matches!(
        build(3),
        Err(ProfileError::CapacityExceeded {
            resource: "Profile nodes",
            maximum: 3
        })
    ));
    let candidate = build(4).unwrap();
    assert_eq!(candidate.leaves()[0].groups(), ["parent", "nested"]);
    assert_eq!(candidate.leaves()[1].groups(), ["parent"]);
}

#[test]
fn maximum_flat_profile_compiles_at_the_bounded_node_limit() {
    let temp = tempfile::tempdir().unwrap();
    let limits = ProfileLimits::default();
    let entries = (0..limits.maximum_nodes)
        .map(|index| ProfileEntry::new(format!("instance-{index}"), "test.plugin", Value::Null))
        .collect::<Vec<_>>();
    let candidate = ProfileCompiler::new(environment(temp.path()), limits)
        .compile(&ProfileProgram::from_profile(Profile::new(entries)))
        .unwrap();
    assert_eq!(
        candidate.leaves().len(),
        ProfileLimits::default().maximum_nodes
    );
}

#[test]
fn disabled_plugin_configs_count_toward_the_retained_tree_bound() {
    let temp = tempfile::tempdir().unwrap();
    let disabled = ProfileNode::Group(
        ProfileGroup::new(
            "disabled",
            [
                ProfileNode::Plugin(ProfileEntry::new(
                    "one",
                    "test.one",
                    json!({"value": "x".repeat(60)}),
                )),
                ProfileNode::Plugin(ProfileEntry::new(
                    "two",
                    "test.two",
                    json!({"value": "x".repeat(60)}),
                )),
            ],
        )
        .enabled(false),
    );
    let limits = ProfileLimits {
        maximum_config_bytes: 100,
        ..ProfileLimits::default()
    };
    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), limits).compile(
            &ProfileProgram::from_profile(Profile::new([])).with_linked_fragments(vec![
                ProfileFragment::program("disabled", [ProfileStep::Node(disabled)])
            ])
        ),
        Err(ProfileError::CapacityExceeded {
            resource: "resolved config bytes",
            ..
        })
    ));
}

#[test]
fn ordered_program_executes_required_includes_pure_rhai_and_strict_patches() {
    let temp = tempfile::tempdir().unwrap();
    let child = temp.path().join("child.toml");
    std::fs::write(
        &child,
        r#"
format = 1

[[steps]]
kind = "plugin"
id = "child"
plugin = "test.child"
config = { source = "include" }
"#,
    )
    .unwrap();
    let root = temp.path().join("profile.toml");
    std::fs::write(
        &root,
        r##"
format = 1

[[steps]]
kind = "group"
id = "main"
enabled_rhai = "defines.enabled"

[steps.isolation]
local = ["test.local"]
events = ["test.event"]
portable = ["test.portable"]

[[steps.nodes]]
kind = "plugin"
id = "first"
plugin = "test.first"
config_rhai = "#{ value: defines.value }"

[[steps]]
kind = "include"
path = "child.toml"

[[steps]]
kind = "patch"
target = "first"
config_rhai = "#{ value: defines.value + 1 }"
"##,
    )
    .unwrap();

    let candidate = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
        .compile(&ProfileProgram::from_file(&root))
        .unwrap();
    assert_eq!(candidate.leaves().len(), 2);
    assert_eq!(candidate.leaves()[0].id().as_str(), "first");
    assert_eq!(candidate.leaves()[0].config(), &json!({"value": 3}));
    assert_eq!(candidate.leaves()[0].groups(), &["main"]);
    assert_eq!(candidate.leaves()[1].id().as_str(), "child");
    assert_eq!(
        candidate.watch_paths(),
        &[child.canonicalize().unwrap(), root.canonicalize().unwrap()]
    );
    assert_eq!(candidate.source_digest().len(), 64);

    std::fs::write(
        &child,
        "format = 1\n[[steps]]\nkind = \"patch\"\ntarget = \"missing\"\nenabled = false\n",
    )
    .unwrap();
    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
            .compile(&ProfileProgram::from_file(&root)),
        Err(ProfileError::MissingPatchTarget { .. })
    ));
}

#[test]
fn source_and_expression_boundary_rejects_datetime_cycles_and_ambient_access() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("profile.toml");
    std::fs::write(
        &root,
        "format = 1\n[[steps]]\nkind = \"include\"\npath = \"profile.toml\"\n",
    )
    .unwrap();
    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
            .compile(&ProfileProgram::from_file(&root)),
        Err(ProfileError::IncludeCycle { .. })
    ));

    std::fs::write(
        &root,
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"x\"\nplugin = \"p\"\nconfig = { at = 1979-05-27T07:32:00Z }\n",
    )
    .unwrap();
    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
            .compile(&ProfileProgram::from_file(&root)),
        Err(ProfileError::NonJsonToml { .. })
    ));

    std::fs::write(
        &root,
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"x\"\nplugin = \"p\"\nconfig_rhai = \"env(\\\"HOME\\\")\"\n",
    )
    .unwrap();
    let error = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
        .compile(&ProfileProgram::from_file(&root))
        .unwrap_err();
    assert!(matches!(error, ProfileError::Expression { .. }));
    assert!(!error.to_string().contains("HOME"));

    std::fs::write(
        &root,
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"x\"\nplugin = \"p\"\nenabled_rhai = \"timestamp() == timestamp()\"\n",
    )
    .unwrap();
    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
            .compile(&ProfileProgram::from_file(&root)),
        Err(ProfileError::Expression { .. })
    ));

    for expression in [r#"{ print("x"); true }"#, r#"{ debug("x"); true }"#] {
        std::fs::write(
            &root,
            format!(
                "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"x\"\nplugin = \"p\"\nenabled_rhai = {}\n",
                serde_json::to_string(expression).unwrap()
            ),
        )
        .unwrap();
        assert!(matches!(
            ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
                .compile(&ProfileProgram::from_file(&root)),
            Err(ProfileError::Expression { .. })
        ));
    }
}

#[test]
fn strict_schema_rejects_forbidden_patch_shapes_and_redacts_source_values() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("profile.toml");
    for forbidden in [
        "remove = true",
        "plugin = \"replacement.plugin\"",
        "move = \"elsewhere\"",
    ] {
        std::fs::write(
            &root,
            format!(
                "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"x\"\nplugin = \"p\"\n[[steps]]\nkind = \"patch\"\ntarget = \"x\"\n{forbidden}\n"
            ),
        )
        .unwrap();
        let error = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
            .compile(&ProfileProgram::from_file(&root))
            .unwrap_err();
        assert!(matches!(error, ProfileError::Source { .. }));
        assert!(!error.to_string().contains("replacement.plugin"));
    }

    std::fs::write(
        &root,
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"x\"\nplugin = \"p\"\nconfig = { secret = \"literal-secret\" }\nconfig_rhai = \"#{ secret: \\\"expression-secret\\\" }\"\n",
    )
    .unwrap();
    let error = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
        .compile(&ProfileProgram::from_file(&root))
        .unwrap_err();
    assert!(matches!(error, ProfileError::InvalidProgram(_)));
    assert!(!error.to_string().contains("literal-secret"));
    assert!(!error.to_string().contains("expression-secret"));

    std::fs::write(
        &root,
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"x\"\nplugin = \"secret-value\n",
    )
    .unwrap();
    let error = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
        .compile(&ProfileProgram::from_file(&root))
        .unwrap_err();
    assert!(!error.to_string().contains("secret-value"));
}

#[test]
fn rhai_expression_operation_limit_fails_closed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("profile.toml");
    let expression = format!("#{{ value: {} }}", vec!["1"; 128].join(" + "));
    std::fs::write(
        &root,
        format!(
            "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"x\"\nplugin = \"p\"\nconfig_rhai = {}\n",
            serde_json::to_string(&expression).unwrap()
        ),
    )
    .unwrap();
    let limits = ProfileLimits {
        maximum_expression_operations: 8,
        ..ProfileLimits::default()
    };

    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), limits)
            .compile(&ProfileProgram::from_file(&root)),
        Err(ProfileError::Expression { .. })
    ));
}

#[test]
fn rhai_operation_limit_is_shared_across_one_complete_rebuild() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("profile.toml");
    let expression = "#{ value: defines.value + defines.value + defines.value }";
    std::fs::write(
        &root,
        format!(
            "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"first\"\nplugin = \"p\"\nconfig_rhai = {}\n[[steps]]\nkind = \"plugin\"\nid = \"second\"\nplugin = \"p\"\nconfig_rhai = {}\n",
            serde_json::to_string(expression).unwrap(),
            serde_json::to_string(expression).unwrap(),
        ),
    )
    .unwrap();
    let limits = ProfileLimits {
        maximum_expression_operations: 16,
        ..ProfileLimits::default()
    };

    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), limits)
            .compile(&ProfileProgram::from_file(&root)),
        Err(ProfileError::Expression { .. })
    ));
}

#[test]
fn include_file_depth_and_byte_limits_fail_at_the_source_owner() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root.toml");
    let child = temp.path().join("child.toml");
    std::fs::write(
        &root,
        "format = 1\n[[steps]]\nkind = \"include\"\npath = \"child.toml\"\n",
    )
    .unwrap();
    std::fs::write(&child, "format = 1\n").unwrap();

    let mut limits = ProfileLimits {
        maximum_include_depth: 1,
        ..ProfileLimits::default()
    };
    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), limits.clone())
            .compile(&ProfileProgram::from_file(&root)),
        Err(ProfileError::CapacityExceeded {
            resource: "include depth",
            ..
        })
    ));
    limits.maximum_include_depth = 2;
    limits.maximum_source_files = 1;
    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), limits.clone())
            .compile(&ProfileProgram::from_file(&root)),
        Err(ProfileError::CapacityExceeded {
            resource: "source files",
            ..
        })
    ));
    limits.maximum_source_files = 2;
    limits.maximum_document_bytes = 8;
    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), limits)
            .compile(&ProfileProgram::from_file(&root)),
        Err(ProfileError::CapacityExceeded {
            resource: "document bytes",
            ..
        })
    ));
}

#[test]
fn identities_are_global_across_nested_groups_and_includes() {
    let temp = tempfile::tempdir().unwrap();
    let child = temp.path().join("child.toml");
    std::fs::write(
        &child,
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"same\"\nplugin = \"child\"\n",
    )
    .unwrap();
    let root = temp.path().join("root.toml");
    std::fs::write(
        &root,
        "format = 1\n[[steps]]\nkind = \"group\"\nid = \"outer\"\n[[steps.nodes]]\nkind = \"plugin\"\nid = \"same\"\nplugin = \"root\"\n[[steps]]\nkind = \"include\"\npath = \"child.toml\"\n",
    )
    .unwrap();
    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
            .compile(&ProfileProgram::from_file(&root)),
        Err(ProfileError::DuplicateInstance { id }) if id == "same"
    ));
}

#[test]
fn source_digest_includes_fragment_identity_and_frozen_environment_paths() {
    let temp = tempfile::tempdir().unwrap();
    let profile = Profile::new([ProfileEntry::new("leaf", "test.leaf", Value::Null)]);
    let program = |fragment_id| {
        ProfileProgram::from_profile(Profile::new([])).with_linked_fragments(vec![
            ProfileFragment::new(fragment_id, profile.entries().iter().cloned()),
        ])
    };
    let limits = ProfileLimits::default();
    let first = ProfileCompiler::new(environment(temp.path()), limits.clone())
        .compile(&program("first"))
        .unwrap();
    let second = ProfileCompiler::new(environment(temp.path()), limits.clone())
        .compile(&program("second"))
        .unwrap();
    assert_ne!(first.source_digest(), second.source_digest());

    let moved_environment = ProfileEnvironment::new(
        temp.path().join("different-config"),
        temp.path().join("different-data"),
        temp.path().join("state"),
        temp.path().join("cache"),
        temp.path().join("different-tmp"),
        "linux-x86_64",
        BTreeMap::from([
            ("enabled".to_owned(), json!(true)),
            ("value".to_owned(), json!(2)),
        ]),
    )
    .unwrap();
    let moved = ProfileCompiler::new(moved_environment, limits)
        .compile(&program("first"))
        .unwrap();
    assert_ne!(first.source_digest(), moved.source_digest());
}

#[test]
fn source_digest_changes_when_a_frozen_define_value_changes_at_the_same_paths() {
    let temp = tempfile::tempdir().unwrap();
    let profile = Profile::new([ProfileEntry::new("leaf", "test.leaf", Value::Null)]);
    let program = ProfileProgram::from_profile(profile);
    let compile = |value| {
        let environment = ProfileEnvironment::new(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("state"),
            temp.path().join("cache"),
            temp.path().join("tmp"),
            "linux-x86_64",
            BTreeMap::from([
                ("enabled".to_owned(), json!(true)),
                ("value".to_owned(), json!(value)),
            ]),
        )
        .unwrap();
        ProfileCompiler::new(environment, ProfileLimits::default())
            .compile(&program)
            .unwrap()
    };

    let first = compile(2);
    let changed = compile(3);

    assert_ne!(first.source_digest(), changed.source_digest());
}

#[test]
fn source_digest_changes_when_included_file_bytes_change_at_the_same_path() {
    let temp = tempfile::tempdir().unwrap();
    let child = temp.path().join("child.toml");
    let root = temp.path().join("root.toml");
    std::fs::write(
        &root,
        "format = 1\n[[steps]]\nkind = \"include\"\npath = \"child.toml\"\n",
    )
    .unwrap();
    std::fs::write(
        &child,
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"leaf\"\nplugin = \"test.leaf\"\nconfig = { value = 1 }\n",
    )
    .unwrap();
    let compile = || {
        ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
            .compile(&ProfileProgram::from_file(&root))
            .unwrap()
    };
    let first = compile();

    std::fs::write(
        &child,
        "format = 1\n[[steps]]\nkind = \"plugin\"\nid = \"leaf\"\nplugin = \"test.leaf\"\nconfig = { value = 2 }\n",
    )
    .unwrap();
    let changed = compile();

    assert_eq!(first.watch_paths(), changed.watch_paths());
    assert_ne!(first.source_digest(), changed.source_digest());
}

#[test]
fn deeply_nested_public_groups_fail_at_the_group_depth_boundary_without_overflowing() {
    let temp = tempfile::tempdir().unwrap();
    let mut node = ProfileNode::Plugin(ProfileEntry::new("leaf", "test.leaf", Value::Null));
    for depth in (0..4_095).rev() {
        node = ProfileNode::Group(ProfileGroup::new(format!("group-{depth}"), [node]));
    }
    let program = ProfileProgram::from_profile(Profile::program([ProfileStep::Node(node)]));
    let candidate = program.clone();
    drop(program);

    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
            .compile(&candidate),
        Err(ProfileError::CapacityExceeded {
            resource: "group depth",
            ..
        })
    ));
}

#[cfg(unix)]
#[test]
fn selected_profile_symlink_is_rejected_at_the_reader_boundary() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target.toml");
    let selected = temp.path().join("selected.toml");
    std::fs::write(&target, "format = 1\n").unwrap();
    symlink(&target, &selected).unwrap();

    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
            .compile(&ProfileProgram::from_file(&selected)),
        Err(ProfileError::Source { .. })
    ));
}

#[cfg(unix)]
#[test]
fn included_profile_symlink_is_rejected_at_the_same_reader_boundary() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target.toml");
    let included = temp.path().join("included.toml");
    let root = temp.path().join("profile.toml");
    std::fs::write(&target, "format = 1\n").unwrap();
    symlink(&target, &included).unwrap();
    std::fs::write(
        &root,
        "format = 1\n[[steps]]\nkind = \"include\"\npath = \"included.toml\"\n",
    )
    .unwrap();

    assert!(matches!(
        ProfileCompiler::new(environment(temp.path()), ProfileLimits::default())
            .compile(&ProfileProgram::from_file(&root)),
        Err(ProfileError::Source { .. })
    ));
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn root_edit_preview_preserves_file_identity_includes_and_linked_order_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root.toml");
    let include = temp.path().join("included.toml");
    let before = b"format = 1\n[[steps]]\nkind = 'include'\npath = 'included.toml'\n";
    std::fs::write(&root, before).unwrap();
    std::fs::write(
        &include,
        b"format = 1\n[[steps]]\nkind = 'plugin'\nid = 'included'\nplugin = 'test'\n",
    )
    .unwrap();
    let after = [
        before.as_slice(),
        b"[[steps]]\nkind = 'plugin'\nid = 'added'\nplugin = 'test'\n".as_slice(),
    ]
    .concat();
    let program =
        ProfileProgram::from_file(&root).with_linked_fragments(vec![ProfileFragment::new(
            "linked",
            [ProfileEntry::new("linked", "test", Value::Null)],
        )]);
    let compiler = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default());
    let current = compiler.compile(&program).unwrap();
    let preview = compiler.preview_file_edit(&program, &after).unwrap();
    assert_eq!(std::fs::read(&root).unwrap(), before);
    assert_ne!(current.source_digest(), preview.source_digest());
    let root_identity = root.canonicalize().unwrap();
    let include_identity = include.canonicalize().unwrap();
    assert_ne!(
        current.source_fingerprint(&root_identity),
        preview.source_fingerprint(&root_identity)
    );
    assert_eq!(
        current.source_fingerprint(&include_identity),
        preview.source_fingerprint(&include_identity)
    );
    assert!(preview.source_fingerprint(&include_identity).is_some());
    #[cfg(unix)]
    {
        let alias = temp.path().join("root-link.toml");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        assert!(
            compiler
                .preview_file_edit(&ProfileProgram::from_file(alias), &after)
                .is_err()
        );
    }

    assert_eq!(
        preview
            .leaves()
            .iter()
            .map(|leaf| leaf.id().as_str())
            .collect::<Vec<_>>(),
        ["linked", "included", "added"]
    );
    std::fs::write(&root, &after).unwrap();
    assert_eq!(
        compiler.compile(&program).unwrap().source_digest(),
        preview.source_digest()
    );
    assert!(
        compiler
            .preview_file_edit(&ProfileProgram::from_profile(Profile::default()), &after)
            .is_err()
    );
    let oversized = vec![b' '; ProfileLimits::default().maximum_document_bytes + 1];
    assert!(matches!(
        compiler.preview_file_edit(&program, &oversized),
        Err(ProfileError::CapacityExceeded {
            resource: "document bytes",
            ..
        })
    ));
    assert!(
        !compiler
            .preview_file_edit(&program, b"secret-value invalid TOML")
            .unwrap_err()
            .to_string()
            .contains("secret-value")
    );
    std::fs::write(&root, [0xff]).unwrap();
    assert_eq!(
        compiler
            .preview_file_edit(&program, &after)
            .unwrap()
            .source_digest(),
        preview.source_digest()
    );
    std::fs::write(&root, oversized).unwrap();
    assert!(matches!(
        compiler.preview_file_edit(&program, &after),
        Err(ProfileError::CapacityExceeded {
            resource: "document bytes",
            ..
        })
    ));
}

#[test]
fn candidate_preview_reports_complete_tree_and_changes_without_configuration_values() {
    use rsi_meta_profile::{NodeChangeAspect, NodeChangeKind};
    let temp = tempfile::tempdir().unwrap();
    let compiler = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default());
    let candidate = |config, enabled| {
        compiler
            .compile(&ProfileProgram::from_profile(Profile::program([
                ProfileStep::Node(ProfileNode::Group(
                    ProfileGroup::new(
                        "group",
                        [ProfileNode::Plugin(ProfileEntry::new(
                            "leaf", "test", config,
                        ))],
                    )
                    .enabled(enabled),
                )),
            ])))
            .unwrap()
    };
    let before = candidate(json!({"secret":"before-secret"}), true);
    let after = candidate(json!({"secret":"after-secret"}), false);
    let snapshot = after.snapshot();
    assert_eq!(snapshot.revision(), 0);
    assert!(!snapshot.nodes()[0].enabled());
    assert_eq!(snapshot.nodes()[0].children()[0].id(), "leaf");
    assert!(after.leaves().is_empty());
    let changes = after.changes_from(&before);
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].id, "group");
    assert_eq!(
        changes[0].kind,
        NodeChangeKind::Modified(vec![NodeChangeAspect::Enabled])
    );
    assert_eq!(
        changes[1].kind,
        NodeChangeKind::Modified(vec![NodeChangeAspect::Configuration])
    );
    let text = format!("{snapshot:?} {changes:?}");
    assert!(!text.contains("before-secret") && !text.contains("after-secret"));
    assert!(after.changes_from(&after).is_empty());
    let empty = compiler
        .compile(&ProfileProgram::from_profile(Profile::default()))
        .unwrap();
    assert!(
        after
            .changes_from(&empty)
            .iter()
            .all(|change| change.kind == NodeChangeKind::Added)
    );
    assert!(
        empty
            .changes_from(&after)
            .iter()
            .all(|change| change.kind == NodeChangeKind::Removed)
    );
}

#[test]
fn patched_groups_project_only_enabled_paths_with_their_own_isolation() {
    use rsi_meta_profile::IsolationSpec;

    let temp = tempfile::tempdir().unwrap();
    let compiler = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default());
    let leaf = |id| ProfileNode::Plugin(ProfileEntry::new(id, "test.plugin", Value::Null));
    let outer = IsolationSpec::new(["outer.key".into()], [], []);
    let inner = IsolationSpec::new([], ["inner.event".into()], []);
    for enabled in [false, true] {
        let branch = ProfileGroup::new("branch", [leaf("nested")]).isolation(inner.clone());
        let root = ProfileGroup::new("root", [ProfileNode::Group(branch), leaf("sibling")])
            .isolation(outer.clone());
        let candidate = compiler
            .compile(&ProfileProgram::from_profile(Profile::program([
                ProfileStep::Node(ProfileNode::Group(root)),
                ProfileStep::Patch(ProfilePatch::SetEnabled {
                    target: "branch".into(),
                    enabled,
                }),
            ])))
            .unwrap();
        let leaves = candidate.leaves();
        assert_eq!(leaves.len(), if enabled { 2 } else { 1 });
        if enabled {
            assert_eq!(leaves[0].id().as_str(), "nested");
            assert_eq!(leaves[0].groups(), &["root", "branch"]);
            assert_eq!(leaves[0].isolations(), &[outer.clone(), inner.clone()]);
        }
        let sibling = leaves.last().unwrap();
        assert_eq!(sibling.id().as_str(), "sibling");
        assert_eq!(sibling.groups(), &["root"]);
        assert_eq!(sibling.isolations(), std::slice::from_ref(&outer));
    }
}

#[test]
fn candidate_changes_distinguish_identity_placement_kind_and_isolation() {
    use rsi_meta_profile::{IsolationSpec, NodeChangeAspect as A, NodeChangeKind as K};
    let temp = tempfile::tempdir().unwrap();
    let compiler = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default());
    let group = |id, children| ProfileNode::Group(ProfileGroup::new(id, children));
    let plugin = |id, key| ProfileNode::Plugin(ProfileEntry::new(id, key, Value::Null));
    let before = compiler
        .compile(&ProfileProgram::from_profile(Profile::program(
            [
                group("a", vec![plugin("x", "old")]),
                group("b", vec![]),
                group("kind", vec![]),
            ]
            .map(ProfileStep::Node),
        )))
        .unwrap();
    let after = compiler
        .compile(&ProfileProgram::from_profile(Profile::program(
            [
                ProfileNode::Group(
                    ProfileGroup::new("b", [plugin("x", "new")]).isolation(IsolationSpec::new(
                        ["local".into()],
                        [],
                        [],
                    )),
                ),
                group("a", vec![]),
                plugin("kind", "test"),
            ]
            .map(ProfileStep::Node),
        )))
        .unwrap();
    let changes = after.changes_from(&before);
    assert_eq!(
        changes
            .iter()
            .map(|c| (c.id.as_str(), c.kind.clone()))
            .collect::<Vec<_>>(),
        vec![
            ("a", K::Modified(vec![A::Order])),
            ("b", K::Modified(vec![A::Order, A::Isolation])),
            ("kind", K::Modified(vec![A::Kind])),
            ("x", K::Modified(vec![A::Plugin, A::Parent])),
        ]
    );
}

#[test]
fn literal_json_keeps_exact_numbers_and_nulls_and_rejects_conflicting_forms() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("profile.toml");
    let compiler = ProfileCompiler::new(environment(temp.path()), ProfileLimits::default());
    let exact = r#"{"maximum":18446744073709551615,"decimal":1.0000000000000001,"optional":null,"values":[null,1e+400]}"#;
    let make = |patch: bool, json: &str, extra: &str| {
        let source = if patch {
            "format=1\n[[steps]]\nkind='plugin'\nid='leaf'\nplugin='test.plugin'\n[[steps]]\nkind='patch'\ntarget='leaf'\n"
        } else {
            "format=1\n[[steps]]\nkind='plugin'\nid='leaf'\nplugin='test.plugin'\n"
        };
        let literal = toml::Value::String(json.into()).to_string();
        format!("{source}config_json={literal}\n{extra}")
    };
    for patch in [false, true] {
        std::fs::write(&root, make(patch, exact, "")).unwrap();
        let candidate = compiler.compile(&ProfileProgram::from_file(&root)).unwrap();
        assert_eq!(candidate.leaves()[0].config().to_string(), exact);
        for (json, extra) in [
            ("null", ""),
            (exact, "config_rhai='()'"),
            (exact, "config={}"),
            ("{secret-fixture", ""),
        ] {
            std::fs::write(&root, make(patch, json, extra)).unwrap();
            let result = compiler.compile(&ProfileProgram::from_file(&root));
            if json == "null" && extra.is_empty() {
                assert_eq!(
                    result.unwrap().leaves()[0].config(),
                    &serde_json::Value::Null
                );
            } else {
                let error = result.unwrap_err().to_string();
                assert!(!error.contains("secret-fixture"));
            }
        }
    }
    let limits = ProfileLimits {
        maximum_config_bytes: 128,
        ..ProfileLimits::default()
    };
    let compiler = ProfileCompiler::new(environment(temp.path()), limits);
    std::fs::write(&root, make(false, &format!("\"{}\"", "x".repeat(129)), "")).unwrap();
    assert!(matches!(
        compiler.compile(&ProfileProgram::from_file(&root)),
        Err(ProfileError::CapacityExceeded { .. })
    ));
}
