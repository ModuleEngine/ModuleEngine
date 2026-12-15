use module_engine_core::{WorldKind, demo_document};
use module_engine_project::{
    ConflictChoice, DocumentChange, MergeResult, diff_documents, merge_documents,
};
use serde_json::{Value, json};

#[test]
fn merge_report_roundtrip_keeps_explicit_null_and_absence() {
    let mut base = demo_document(WorldKind::Objects);
    base.legacy_archive.insert("p".into(), json!(1));
    for ours_value in [Some(Value::Null), None] {
        let mut ours = base.clone();
        let mut theirs = base.clone();
        ours.legacy_archive.remove("p");
        if let Some(v) = &ours_value {
            ours.legacy_archive.insert("p".into(), v.clone());
        }
        theirs.legacy_archive.insert("p".into(), json!(2));
        let merged = merge_documents(&base, &ours, &theirs).unwrap();
        let path = std::env::temp_dir().join(format!(
            "merge-null-{}-{}.json",
            std::process::id(),
            ours_value.is_some()
        ));
        merged.save(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        println!("saved merge report: {}", String::from_utf8_lossy(&bytes));
        let mut recovered: MergeResult = serde_json::from_slice(&bytes).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(
            recovered.conflicts, merged.conflicts,
            "saved report changed explicit null into absence"
        );
        recovered.resolve(0, ConflictChoice::Ours).unwrap();
        assert_eq!(
            recovered.document,
            merge_documents(&ours, &ours, &ours).unwrap().document
        );
        let changes = diff_documents(&base, &ours).unwrap();
        let encoded = serde_json::to_vec(&changes).unwrap();
        let decoded: Vec<DocumentChange> = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(
            decoded, changes,
            "saved document diff changed explicit null into absence"
        );
    }
}

#[test]
fn report_roundtrip_preserves_every_side_and_change_value() {
    use module_engine_project::MergeConflict;
    let values = [
        None,
        Some(Value::Null),
        Some(json!({})),
        Some(json!(1)),
        Some(json!({"unknown": [null, {"state": "missing"}]})),
    ];
    for base in &values {
        for ours in &values {
            for theirs in &values {
                let conflict = MergeConflict {
                    path: "/legacy_archive/p".into(),
                    base: base.clone(),
                    ours: ours.clone(),
                    theirs: theirs.clone(),
                };
                let bytes = serde_json::to_vec(&conflict).unwrap();
                assert_eq!(
                    serde_json::from_slice::<MergeConflict>(&bytes).unwrap(),
                    conflict
                );
            }
            let change = DocumentChange {
                path: "/legacy_archive/p".into(),
                kind: "project".into(),
                before: base.clone(),
                after: ours.clone(),
            };
            let bytes = serde_json::to_vec(&change).unwrap();
            assert_eq!(
                serde_json::from_slice::<DocumentChange>(&bytes).unwrap(),
                change
            );
        }
    }
}

#[test]
fn resolving_each_saved_side_keeps_exact_authored_document() {
    let values = [
        None,
        Some(Value::Null),
        Some(json!({})),
        Some(json!({"n": [null, 1, 1.0]})),
    ];
    for base_value in &values {
        for ours_value in &values {
            for theirs_value in &values {
                let documents: Vec<_> = [base_value, ours_value, theirs_value]
                    .into_iter()
                    .map(|value| {
                        let mut doc = demo_document(WorldKind::Objects);
                        if let Some(v) = value {
                            doc.legacy_archive.insert("p".into(), v.clone());
                        }
                        doc
                    })
                    .collect();
                let merged = merge_documents(&documents[0], &documents[1], &documents[2]).unwrap();
                if merged.conflicts.is_empty() {
                    continue;
                }
                let encoded = serde_json::to_vec(&merged).unwrap();
                for (index, choice) in [
                    ConflictChoice::Base,
                    ConflictChoice::Ours,
                    ConflictChoice::Theirs,
                ]
                .into_iter()
                .enumerate()
                {
                    let mut recovered: MergeResult = serde_json::from_slice(&encoded).unwrap();
                    recovered.resolve(0, choice).unwrap();
                    assert!(recovered.is_resolved());
                    assert_eq!(
                        serde_json::to_vec(&recovered.document).unwrap(),
                        serde_json::to_vec(
                            &merge_documents(
                                &documents[index],
                                &documents[index],
                                &documents[index]
                            )
                            .unwrap()
                            .document
                        )
                        .unwrap()
                    );
                }
            }
        }
    }
}

#[test]
fn legacy_reports_accept_only_unambiguous_values_and_unknown_versions_fail_closed() {
    use module_engine_project::MergeConflict;
    let legacy = json!({"path":"/legacy_archive/p", "base":1, "ours":{}, "theirs":2});
    let conflict: MergeConflict = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(conflict.ours, Some(json!({})));
    for side in ["base", "ours", "theirs"] {
        let mut ambiguous = legacy.clone();
        ambiguous[side] = Value::Null;
        assert!(
            serde_json::from_value::<MergeConflict>(ambiguous.clone())
                .unwrap_err()
                .to_string()
                .contains("Ambiguous legacy")
        );
        ambiguous.as_object_mut().unwrap().remove(side);
        assert!(serde_json::from_value::<MergeConflict>(ambiguous).is_err());
    }
    let legacy_change =
        json!({"path":"/legacy_archive/p", "kind":"project", "before":{}, "after":2});
    assert!(serde_json::from_value::<DocumentChange>(legacy_change.clone()).is_ok());
    for side in ["before", "after"] {
        let mut ambiguous = legacy_change.clone();
        ambiguous[side] = Value::Null;
        assert!(serde_json::from_value::<DocumentChange>(ambiguous).is_err());
    }
    let current = serde_json::to_value(&conflict).unwrap();
    for version in [json!(0), json!(2), json!(null), json!("1")] {
        let mut unsupported = current.clone();
        unsupported["schema_version"] = version;
        assert!(serde_json::from_value::<MergeConflict>(unsupported).is_err());
    }
    for invalid in [
        json!(null),
        json!({"state":"present"}),
        json!({"state":"missing", "value":1}),
        json!({"state":"future"}),
    ] {
        let mut malformed = current.clone();
        malformed["ours"] = invalid;
        assert!(serde_json::from_value::<MergeConflict>(malformed).is_err());
    }
    let doc = demo_document(WorldKind::Objects);
    let original = serde_json::to_vec(&doc).unwrap();
    let report = json!({"document":doc,"conflicts":[legacy, {"path":"/legacy_archive/q", "base":1,"ours":null,"theirs":2}]});
    assert!(serde_json::from_value::<MergeResult>(report).is_err());
    assert_eq!(serde_json::to_vec(&doc).unwrap(), original);
}

#[test]
fn raw_report_duplicate_keys_are_rejected_before_value_conversion() {
    use module_engine_project::MergeConflict;
    for raw in [
        r#"{"schema_version":2,"schema_version":1,"path":"/p","base":{"state":"present","value":1},"ours":{"state":"missing"},"theirs":{"state":"present","value":2}}"#,
        r#"{"path":"/p","path":"/q","base":1,"ours":2,"theirs":3}"#,
        r#"{"path":"/p","base":1,"ours":2,"ours":3,"theirs":4}"#,
        r#"{"schema_version":1,"path":"/p","base":{"state":"missing"},"ours":{"state":"present","state":"missing","value":null},"theirs":{"state":"missing"}}"#,
        r#"{"schema_version":1,"path":"/p","base":{"state":"missing"},"ours":{"state":"present","value":null,"value":2},"theirs":{"state":"missing"}}"#,
    ] {
        assert!(serde_json::from_str::<MergeConflict>(raw).is_err(), "{raw}");
        assert!(serde_json::from_slice::<MergeConflict>(raw.as_bytes()).is_err());
    }
    let raw = r#"{"path":"/p","kind":"project","before":1,"after":2,"after":null}"#;
    assert!(serde_json::from_slice::<DocumentChange>(raw.as_bytes()).is_err());
}
