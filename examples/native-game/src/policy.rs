//! Read-only application policy, evaluated before Host/services construction.
use module_engine_core::{Graph, GraphDocument};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

pub fn accept_package(
    document: &GraphDocument,
    files: &BTreeMap<String, String>,
    installed: Option<&Path>,
) -> Result<(), String> {
    // A development export intentionally pins the stock Player. Only the flat
    // layout needs a pin for this application in the already checked inventory.
    if let Some(exe) = installed {
        let game = format!("NativeGarden{}", std::env::consts::EXE_SUFFIX);
        let name = exe.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let player = module_engine_player::package::PLAYER_EXECUTABLE;
        if !(name == game || cfg!(windows) && name.eq_ignore_ascii_case(&game))
            || !files.contains_key(&game)
            || files
                .keys()
                .any(|file| file == player || cfg!(windows) && file.eq_ignore_ascii_case(player))
        {
            return Err("Adjacent package must pin Native Garden as its only application".into());
        }
    }
    accept(document)
}

pub fn accept(document: &GraphDocument) -> Result<(), String> {
    if !document.custom_sources.is_empty() {
        return Err("Native Garden rejects Custom Rust source data".into());
    }
    fn walk(graph: &Graph, depth: usize) -> Result<(), String> {
        if depth > 128 {
            return Err("Native Garden graph nesting exceeds application limit".into());
        }
        for node in &graph.nodes {
            if node.module == "custom.rust" {
                return Err(format!(
                    "Native Garden rejects Custom Rust node {}",
                    node.id
                ));
            }
            if let Some(child) = &node.subgraph {
                walk(child, depth + 1)?;
            }
        }
        Ok(())
    }
    walk(&document.root, 0)?;
    let game = document
        .game
        .as_ref()
        .ok_or("Native Garden requires a game")?;
    let systems = game
        .execution
        .stages
        .iter()
        .flat_map(|s| &s.nodes)
        .collect::<Vec<_>>();
    if systems.len() != 1 || systems[0].module != module_engine_g1::RULES.module {
        return Err("Native Garden requires exactly the installed native g1.rules system".into());
    }
    if game.scenes.is_empty() || !game.scenes.contains_key(&game.entry_scene) {
        return Err("Native Garden requires an authored entry scene".into());
    }
    Ok(())
}
// Resolve existing ancestors (including junctions) without creating any file.
// Ambiguous parent traversal is rejected instead of guessing its meaning.
fn resolved(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Private output must be absolute without parent traversal".into());
    }
    let mut at = path;
    let mut suffix = Vec::new();
    loop {
        match std::fs::symlink_metadata(at) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                suffix.push(
                    at.file_name()
                        .ok_or("Output path has no existing ancestor")?
                        .to_os_string(),
                );
                at = at.parent().ok_or("Output path parent")?;
            }
            Err(e) => return Err(format!("Inspect output path: {e}")),
        }
    }
    let mut result = at
        .canonicalize()
        .map_err(|e| format!("Resolve output ancestor: {e}"))?;
    for part in suffix.into_iter().rev() {
        result.push(part);
    }
    Ok(result)
}
fn contains(parent: &Path, child: &Path) -> bool {
    #[cfg(windows)]
    {
        let parent = parent.to_string_lossy().to_lowercase();
        let child = child.to_string_lossy().to_lowercase();
        Path::new(&child).starts_with(Path::new(&parent))
    }
    #[cfg(not(windows))]
    {
        child.starts_with(parent)
    }
}
pub fn outside_content(content: &Path, output: &Path) -> Result<(), String> {
    let content = resolved(content)?;
    let output = resolved(output)?;
    if contains(&content, &output) || contains(&output, &content) {
        return Err("Private output and sealed content must not overlap".into());
    }
    Ok(())
}
pub fn disjoint(a: &Path, b: &Path) -> Result<(), String> {
    let a = resolved(a)?;
    let b = resolved(b)?;
    if contains(&a, &b) || contains(&b, &a) {
        return Err("Profile and benchmark output must not overlap".into());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn garden() -> GraphDocument {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/garden-policy.json")).unwrap();
        let mut d = module_engine_core::demo_document(module_engine_core::WorldKind::Ecs);
        d.custom_sources.clear();
        d.root = serde_json::from_value(fixture["root"].clone()).unwrap();
        let mut game = module_engine_g1::project();
        game.execution = serde_json::from_value(fixture["execution"].clone()).unwrap();
        d.game = Some(game);
        assert_eq!(
            fixture["native_features"],
            serde_json::json!(["audio", "g1", "persistence", "ui", "vulkan"])
        );
        d
    }
    #[test]
    fn installed_game_requires_its_own_pin_while_development_can_use_player() {
        let doc = garden();
        let name = format!("NativeGarden{}", std::env::consts::EXE_SUFFIX);
        let exe = Path::new(&name);
        let player = module_engine_player::package::PLAYER_EXECUTABLE;
        let mut files = BTreeMap::from([(player.to_owned(), "a".repeat(64))]);
        assert!(accept_package(&doc, &files, None).is_ok());
        assert!(accept_package(&doc, &files, Some(exe)).is_err());
        files.insert(name.clone(), "b".repeat(64));
        assert!(accept_package(&doc, &files, Some(exe)).is_err());
        files.remove(player);
        assert!(accept_package(&doc, &files, Some(exe)).is_ok());
        assert!(accept_package(&doc, &files, Some(Path::new("other"))).is_err());
        if cfg!(windows) {
            files.insert(player.to_ascii_uppercase(), "a".repeat(64));
            assert!(accept_package(&doc, &files, Some(exe)).is_err());
        }
    }

    #[test]
    fn native_content_accepts_g1_and_rejects_custom_or_other_rules_without_mutation() {
        let d = garden();
        assert!(accept(&d).is_ok());
        let mut missing = d.clone();
        missing.game = None;
        assert!(accept(&missing).is_err());
        let mut duplicate = d.clone();
        let another = duplicate.game.as_ref().unwrap().execution.stages[0].nodes[0].clone();
        duplicate.game.as_mut().unwrap().execution.stages[0]
            .nodes
            .push(another);
        assert!(accept(&duplicate).is_err());
        for module in ["custom.rust", "arpg.rules", ""] {
            let mut changed = d.clone();
            changed.game.as_mut().unwrap().execution.stages[0].nodes[0].module = module.into();
            let before = changed.clone();
            assert!(accept(&changed).is_err());
            assert_eq!(before, changed);
        }
        let mut changed = d.clone();
        changed
            .custom_sources
            .insert("unused".into(), "fn main(){}".into());
        assert!(accept(&changed).is_err());
        let mut changed = d;
        changed.root.nodes.push(module_engine_core::Node {
            id: "nested".into(),
            module: "group".into(),
            label: String::new(),
            position: [0., 0.],
            params: serde_json::Value::Null,
            subgraph: Some(Box::new(module_engine_core::Graph {
                nodes: vec![module_engine_core::Node {
                    id: "hidden".into(),
                    module: "custom.rust".into(),
                    label: String::new(),
                    position: [0., 0.],
                    params: serde_json::Value::Null,
                    subgraph: None,
                }],
                edges: vec![],
            })),
        });
        assert!(accept(&changed).is_err());
    }
    #[test]
    fn private_output_cannot_overlap_sealed_content_or_profile() {
        let base = std::env::temp_dir().canonicalize().unwrap();
        let content = base.join("native-garden-sealed");
        assert!(outside_content(&content, &content.join("profile")).is_err());
        assert!(outside_content(&content, &base).is_err());
        assert!(outside_content(&content, &base.join("native-garden-profile")).is_ok());
        assert!(disjoint(&base.join("profile"), &base.join("profile/results")).is_err());
        assert!(outside_content(&content, &base.join("profile/../native-garden-sealed")).is_err());
    }
}
