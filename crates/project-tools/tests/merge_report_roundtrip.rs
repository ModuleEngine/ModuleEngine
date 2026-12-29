use module_engine_core::{
    AuthoredName, AuthoredObject, GameProject, Graph, GraphDocument, SystemNode, SystemStage,
    WorldKind, WorldObject, demo_document,
};
use module_engine_project::{
    ConflictChoice, DocumentChange, MergeResult, diff_documents, merge_documents,
};
use serde_json::{Value, json};

fn nested_graph(doc: &mut GraphDocument) -> &mut Graph {
    doc.root
        .nodes
        .iter_mut()
        .find(|n| n.id == "renderer")
        .unwrap()
        .subgraph
        .as_deref_mut()
        .unwrap()
}

#[test]
fn disputed_nested_insert_keeps_both_exact_positions_and_outer_edits() {
    let base = unordered_fixture();
    let mut ours = base.clone();
    let mut theirs = base.clone();
    ours.name = "Our name".into();
    theirs.name = ours.name.clone();
    for (doc, label) in [(&mut ours, "Local"), (&mut theirs, "Other")] {
        let inner = nested_graph(doc);
        let mut added = inner.nodes[0].clone();
        added.id = "ambiguous/~insertion".into();
        added.label = label.into();
        inner.nodes.insert(1, added);
    }
    let result = merge_documents(&base, &ours, &theirs).unwrap();
    assert_eq!(result.conflicts.len(), 1);
    assert_eq!(result.conflicts[0].path, "/root/nodes/renderer/subgraph");
    let bytes = serde_json::to_vec(&result).unwrap();
    for (choice, doc) in [
        (ConflictChoice::Ours, &ours),
        (ConflictChoice::Theirs, &theirs),
    ] {
        let mut restored: MergeResult = serde_json::from_slice(&bytes).unwrap();
        restored.resolve(0, choice).unwrap();
        assert_eq!(&restored.document, doc);
    }
}

fn scene_fixture() -> GraphDocument {
    let mut doc = demo_document(WorldKind::Ecs);
    let mut game = GameProject::empty();
    let mut scene = game.scenes.remove("empty").unwrap();
    scene.objects = [90, 7, 14]
        .into_iter()
        .map(|id| {
            AuthoredObject::new(WorldObject {
                id,
                parent: None,
                transform: Default::default(),
                color: [255; 4],
            })
        })
        .collect();
    game.entry_scene = "a/b~c".into();
    game.scenes.insert(game.entry_scene.clone(), scene);
    game.execution.stages.push(SystemStage {
        name: "Main".into(),
        nodes: ["first", "next", "last"]
            .into_iter()
            .map(|id| SystemNode {
                id: id.into(),
                module: "test".into(),
                params: Value::Null,
                bindings: Default::default(),
                after: Vec::new(),
            })
            .collect(),
    });
    doc.game = Some(game);
    doc
}

fn objects(doc: &mut GraphDocument) -> &mut Vec<AuthoredObject> {
    &mut doc
        .game
        .as_mut()
        .unwrap()
        .scenes
        .get_mut("a/b~c")
        .unwrap()
        .objects
}

#[test]
fn scene_edits_follow_ids_through_a_delete_and_a_rename() {
    let base = scene_fixture();
    let mut ours = base.clone();
    objects(&mut ours).remove(0);
    objects(&mut ours)[0].name = AuthoredName::Text("Renamed".into());
    let mut theirs = base.clone();
    objects(&mut theirs)[2].name = AuthoredName::Null;
    objects(&mut theirs)[2]
        .components
        .insert("opaque".into(), json!({"rows": [null, {}, 1, 1.0]}));
    let mut expected = ours.clone();
    objects(&mut expected)[1] = objects(&mut theirs)[2].clone();
    for (a, b) in [(&ours, &theirs), (&theirs, &ours)] {
        let result = merge_documents(&base, a, b).unwrap();
        assert!(result.is_resolved());
        assert_eq!(
            serde_json::to_vec(&result.document).unwrap(),
            serde_json::to_vec(&expected).unwrap()
        );
    }
}

#[test]
fn overlapping_scene_edits_and_ambiguous_links_preserve_the_complete_array() {
    let base = scene_fixture();
    for case in 0..4 {
        let mut ours = base.clone();
        let mut theirs = base.clone();
        let (a, t) = (objects(&mut ours), objects(&mut theirs));
        match case {
            0 => {
                a.remove(0);
                t[0].name = AuthoredName::Null;
            }
            1 => {
                a[0].object.id = 7;
                t[1].name = AuthoredName::Null;
            }
            2 => {
                a[0].object.parent = Some(7);
                t[1].object.parent = Some(90);
            }
            _ => {
                a.reverse();
                t.rotate_left(1);
            }
        }
        let result = merge_documents(&base, &ours, &theirs).unwrap();
        assert_eq!(result.document, base);
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(result.conflicts[0].path, "/game/scenes/a~1b~0c/objects");
        let bytes = serde_json::to_vec(&result).unwrap();
        for (choice, doc) in [
            (ConflictChoice::Ours, &ours),
            (ConflictChoice::Theirs, &theirs),
        ] {
            let mut restored: MergeResult = serde_json::from_slice(&bytes).unwrap();
            restored.resolve(0, choice).unwrap();
            assert_eq!(&restored.document, doc);
        }
    }
}

#[test]
fn separate_system_parameters_merge_only_on_the_same_schedule() {
    fn nodes(doc: &mut GraphDocument) -> &mut Vec<SystemNode> {
        &mut doc.game.as_mut().unwrap().execution.stages[0].nodes
    }
    let base = scene_fixture();
    let mut ours = base.clone();
    let mut theirs = base.clone();
    nodes(&mut ours)[0].params = json!({"speed": 2});
    nodes(&mut theirs)[2].params = json!({"external": [null, 9]});
    let mut expected = ours.clone();
    nodes(&mut expected)[2] = nodes(&mut theirs)[2].clone();
    let merged = merge_documents(&base, &ours, &theirs).unwrap();
    assert!(merged.is_resolved());
    assert_eq!(merged.document, expected);
    for case in 0..4 {
        let mut changed = theirs.clone();
        match case {
            0 => nodes(&mut changed).reverse(),
            1 => nodes(&mut changed)[2].after.push("next".into()),
            2 => nodes(&mut changed)[0].params = json!(1),
            _ => nodes(&mut changed)[2].id = "next".into(),
        }
        let result = merge_documents(&base, &ours, &changed).unwrap();
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(result.conflicts[0].path, "/game/execution/stages");
        assert_eq!(result.document, base);
    }
}

fn unordered_fixture() -> module_engine_core::GraphDocument {
    let mut doc = demo_document(WorldKind::Objects);
    doc.root.nodes.sort_by(|a, b| b.id.cmp(&a.id));
    let inner = doc
        .root
        .nodes
        .iter_mut()
        .find(|n| n.id == "renderer")
        .unwrap()
        .subgraph
        .as_mut()
        .unwrap();
    inner.nodes.sort_by(|a, b| b.id.cmp(&a.id));
    inner.edges.reverse();
    doc.root.edges.reverse();
    // Even a malformed, interleaved input group must survive an authoring round trip.
    doc.root.edges.push(doc.root.edges[0].clone());
    doc
}

#[test]
fn graph_merge_preserves_authored_sequences_and_opaque_order_names() {
    let base = unordered_fixture();
    let same = merge_documents(&base, &base, &base).unwrap();
    assert_eq!(same.document, base);
    let mut named = base.clone();
    named.root.nodes[0].label = "Renamed".into();
    let mut changed = base.clone();
    changed.root.nodes[1].params = json!({"$node_order": ["first"], "$edge_order": null});
    let mut expected = changed.clone();
    expected.root.nodes[0].label = "Renamed".into();
    let result = merge_documents(&base, &named, &changed).unwrap();
    assert!(result.is_resolved());
    assert_eq!(result.document, expected);
    assert!(base.execution_eq(&named));
}

#[test]
fn graph_reorder_combines_with_a_label_but_incompatible_orders_require_a_choice() {
    let base = unordered_fixture();
    let mut ours = base.clone();
    ours.name = "Local".into();
    ours.root.nodes[0].label = "Revised".into();
    let mut theirs = base.clone();
    theirs.root.nodes.reverse();
    theirs.root.edges.rotate_left(1);
    let changes = diff_documents(&base, &theirs).unwrap();
    assert!(changes.iter().any(|c| c.path == "/root/$node_order"));
    assert!(changes.iter().any(|c| c.path == "/root/$edge_order"));
    let mut expected = ours.clone();
    expected.root.nodes.reverse();
    expected.root.edges.rotate_left(1);
    for (a, b) in [(&ours, &theirs), (&theirs, &ours)] {
        let result = merge_documents(&base, a, b).unwrap();
        assert!(result.is_resolved());
        assert_eq!(result.document, expected);
    }
    ours.root.nodes.rotate_left(1);
    let result = merge_documents(&base, &ours, &theirs).unwrap();
    assert_eq!(result.conflicts.len(), 1);
    assert_eq!(result.conflicts[0].path, "/root");
    assert_eq!(result.document.root, base.root);
    let saved = serde_json::to_vec(&result).unwrap();
    for (choice, doc) in [
        (ConflictChoice::Ours, &ours),
        (ConflictChoice::Theirs, &theirs),
        (ConflictChoice::Base, &base),
    ] {
        let mut restored: MergeResult = serde_json::from_slice(&saved).unwrap();
        restored.resolve(0, choice).unwrap();
        assert_eq!(restored.document.root, doc.root);
        assert_eq!(restored.document.name, "Local");
    }
}

#[test]
fn deleted_node_keeps_its_slot_while_resolving_an_edit() {
    let base = unordered_fixture();
    let mut ours = base.clone();
    ours.root.nodes.remove(1);
    let mut theirs = base.clone();
    theirs.root.nodes[1].label = "Edited".into();
    for (choice, expected) in [
        (ConflictChoice::Ours, &ours),
        (ConflictChoice::Theirs, &theirs),
    ] {
        let mut result = merge_documents(&base, &ours, &theirs).unwrap();
        assert_eq!(result.conflicts.len(), 1);
        assert!(result.conflicts[0].ours.is_none());
        assert_eq!(result.document, base);
        result.resolve(0, choice).unwrap();
        assert_eq!(result.document, *expected);
    }
}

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
        assert_eq!(recovered.document, ours);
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
                        serde_json::to_vec(&documents[index]).unwrap()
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
