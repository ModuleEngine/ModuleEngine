//! Exercise the same paint, save and reload APIs as the level editor.
//! Only run inside the newly created verification fixture.
use module_engine_g1::{Brush, Cell, GridDraft, level_catalog};
use module_engine_project::{read_project_source, save_project_with_state};
use std::{env, fs, path::Path};

fn main() -> Result<(), String> {
    let file = Path::new("project.json");
    // This tool takes no project path and consumes the runner's one-use marker.
    let current = env::current_dir().map_err(|e| e.to_string())?;
    if env::args_os().len() != 1
        || env::var_os("MODULE_ENGINE_G1_FIXTURE").as_deref() != Some(current.as_os_str())
        || !file.is_file()
        || file.is_symlink()
    {
        return Err("Expected a fresh G1 verification fixture".into());
    }
    fs::remove_file(".first-seed-verification").map_err(|e| e.to_string())?;
    let file = current.join(file);
    let loaded = read_project_source(&file)?;
    let game = loaded.document.game.as_ref().ok_or("No game")?;
    let mut draft = GridDraft::from_project(game, "level01")?;
    let wall = Cell::new(1, 1);
    let mut expected = draft.clone();
    assert!(expected.walls.insert(wall));
    draft.paint(wall, Brush::Wall)?;
    assert_eq!(draft, expected);
    let changed = draft.into_project(game)?;
    for (id, scene) in &game.scenes {
        if id != "level01" {
            assert_eq!(&changed.scenes[id], scene);
        }
    }
    let old = &game.scenes["level01"].objects;
    let new = &changed.scenes["level01"].objects;
    assert_eq!(new.len(), old.len() + 1);
    assert!(old.iter().all(|object| new.contains(object)));
    assert_eq!(GridDraft::from_project(&changed, "level01")?, expected);
    let mut next = loaded.document.clone();
    next.game = Some(changed);
    let saved = save_project_with_state(&file, &next, &loaded.files)?;
    assert!(saved.source_files.is_some());
    assert_eq!(read_project_source(&file)?.document, next);

    let routes: Vec<_> = level_catalog().iter().map(|l| (l.id, l.solution)).collect();
    println!(
        "{}",
        serde_json::to_string(&routes).map_err(|e| e.to_string())?
    );
    Ok(())
}
