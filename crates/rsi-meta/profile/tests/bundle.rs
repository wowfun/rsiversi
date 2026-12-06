use rsi_meta_profile::{
    ProfileBundle, ProfileCompiler, ProfileEnvironment, ProfileLimits, ProfileProgram,
};
use serde_json::json;
use std::collections::BTreeMap;

fn compile(
    root: &str,
    sources: &[(&str, &str)],
) -> rsi_meta_profile::Result<rsi_meta_profile::ProfileCandidate> {
    let limits = ProfileLimits::default();
    let bundle = ProfileBundle::new(
        root,
        sources
            .iter()
            .map(|(path, source)| ((*path).into(), source.as_bytes().to_vec()))
            .collect(),
        &limits,
    )?;
    ProfileCompiler::new(
        ProfileEnvironment::without_paths(
            "browser",
            BTreeMap::from([("count".into(), json!(41))]),
        )?,
        limits,
    )
    .compile(&ProfileProgram::from_bundle(bundle))
}

#[test]
fn selected_root_reads_its_own_document_and_resolves_sibling_includes() {
    let limits = ProfileLimits::default();
    let source = "format=1\n[[steps]]\nkind='plugin'\nid='first'\nplugin='counter'";
    let derived = "format=1\n[[steps]]\nkind='include'\npath='../base/main.toml'";
    let bundle = ProfileBundle::new(
        "base/main.toml",
        BTreeMap::from([
            ("base/main.toml".into(), source.as_bytes().to_vec()),
            ("other/main.toml".into(), derived.as_bytes().to_vec()),
        ]),
        &limits,
    )
    .unwrap();
    assert!(bundle.with_root("../outside".into()).is_err());
    let other = bundle.with_root("other/main.toml".into()).unwrap();
    assert_eq!(other.root_document(), derived);
    assert_eq!(bundle.root_document(), source);
    let compiler = ProfileCompiler::new(
        ProfileEnvironment::without_paths("test", BTreeMap::new()).unwrap(),
        limits,
    );
    let candidate = compiler
        .compile(&ProfileProgram::from_bundle(other))
        .unwrap();
    assert_eq!(candidate.leaves()[0].id().as_str(), "first");
    assert!(candidate.watch_paths().is_empty());
}

#[test]
fn bundle_uses_the_shared_include_expression_and_patch_language() {
    let candidate = compile("root.toml", &[
        ("root.toml", "format = 1\n[[steps]]\nkind = 'include'\npath = 'child/plugins.toml'\n[[steps]]\nkind = 'patch'\ntarget = 'counter'\nconfig_rhai = '#{ value: defines.count + 1 }'"),
        ("child/plugins.toml", "format = 1\n[[steps]]\nkind = 'plugin'\nid = 'counter'\nplugin = 'counter'\nconfig_rhai = '#{ value: defines.count, platform: platform }'"),
    ]).unwrap();
    assert_eq!(candidate.leaves()[0].config(), &json!({"value": 42}));
    assert!(candidate.watch_paths().is_empty());
}

#[test]
fn bundle_rejects_missing_sources_cycles_and_escape_before_composition() {
    for include in [
        "absent.toml",
        "root.toml",
        "../outside.toml",
        "/outside.toml",
        "C:/outside.toml",
    ] {
        let root = format!("format = 1\n[[steps]]\nkind = 'include'\npath = '{include}'");
        assert!(
            compile("root.toml", &[("root.toml", &root)]).is_err(),
            "accepted {include}"
        );
    }
}

#[test]
fn unused_bundle_documents_must_be_bounded_utf8() {
    let limits = ProfileLimits {
        maximum_document_bytes: 16,
        ..ProfileLimits::default()
    };
    for invalid in [vec![b' '; 17], vec![0xff]] {
        assert!(
            ProfileBundle::new(
                "root.toml",
                BTreeMap::from([
                    ("root.toml".into(), b"format = 1".to_vec()),
                    ("unused.toml".into(), invalid),
                ]),
                &limits
            )
            .is_err()
        );
    }
}

#[test]
fn a_stricter_compiler_accounts_for_unused_immutable_sources() {
    let original = ProfileLimits::default();
    let bundle = ProfileBundle::new(
        "root",
        BTreeMap::from([
            ("root".into(), b"format=1".to_vec()),
            ("unused-document".into(), vec![b' '; 48]),
        ]),
        &original,
    )
    .unwrap();
    let program = ProfileProgram::from_bundle(bundle);
    let compile = |limits| {
        ProfileCompiler::new(
            ProfileEnvironment::without_paths("test", BTreeMap::new()).unwrap(),
            limits,
        )
        .compile(&program)
    };
    for limits in [
        ProfileLimits {
            maximum_source_files: 1,
            ..original.clone()
        },
        ProfileLimits {
            maximum_document_bytes: 47,
            ..original.clone()
        },
        ProfileLimits {
            maximum_source_bytes: 55,
            maximum_document_bytes: 48,
            ..original.clone()
        },
        ProfileLimits {
            maximum_identifier_bytes: 14,
            ..original.clone()
        },
    ] {
        assert!(compile(limits).is_err());
    }
    let exact = ProfileLimits {
        maximum_source_files: 2,
        maximum_document_bytes: 48,
        maximum_source_bytes: 56,
        maximum_identifier_bytes: 15,
        ..original
    };
    assert!(compile(exact).is_ok());
}

#[test]
fn path_free_environment_does_not_expose_native_paths() {
    let candidate = compile("root.toml", &[("root.toml",
        "format = 1\n[[steps]]\nkind = 'plugin'\nid = 'counter'\nplugin = 'counter'\nconfig_rhai = 'paths'"
    )]).unwrap();
    assert_eq!(candidate.leaves()[0].config(), &json!({}));
}
