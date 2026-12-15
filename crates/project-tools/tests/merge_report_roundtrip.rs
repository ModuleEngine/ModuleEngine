use module_engine_core::{demo_document, WorldKind};
use module_engine_project::{merge_documents, diff_documents, ConflictChoice, MergeResult, DocumentChange};
use serde_json::{json, Value};

#[test]
fn merge_report_roundtrip_keeps_explicit_null_and_absence() {
    let mut base = demo_document(WorldKind::Objects);
    base.legacy_archive.insert("p".into(), json!(1));
    for ours_value in [Some(Value::Null), None] {
        let mut ours = base.clone();
        let mut theirs = base.clone();
        ours.legacy_archive.remove("p");
        if let Some(v) = &ours_value { ours.legacy_archive.insert("p".into(), v.clone()); }
        theirs.legacy_archive.insert("p".into(), json!(2));
        let merged = merge_documents(&base, &ours, &theirs).unwrap();
        let path = std::env::temp_dir().join(format!("merge-null-{}-{}.json", std::process::id(), ours_value.is_some()));
        merged.save(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        println!("saved merge report: {}", String::from_utf8_lossy(&bytes));
        let mut recovered: MergeResult = serde_json::from_slice(&bytes).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(recovered.conflicts, merged.conflicts, "saved report changed explicit null into absence");
        recovered.resolve(0, ConflictChoice::Ours).unwrap();
        assert_eq!(recovered.document, ours);
        let changes = diff_documents(&base, &ours).unwrap();
        let encoded = serde_json::to_vec(&changes).unwrap();
        let decoded: Vec<DocumentChange> = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, changes, "saved document diff changed explicit null into absence");
    }
}
