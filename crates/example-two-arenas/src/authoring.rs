use module_engine_core::GraphDocument;
use module_engine_game_ui::authoring::{
    AuthoringRegistry, ProjectTemplateContribution, ServiceRequestSite, TemplateResources,
};

pub fn install(registry: &mut AuthoringRegistry) -> Result<(), String> {
    install_with(registry, crate::document_with_rapier)
}

pub fn install_without_physics(registry: &mut AuthoringRegistry) -> Result<(), String> {
    install_with(registry, crate::document)
}

fn install_with(
    registry: &mut AuthoringRegistry,
    populate: fn(GraphDocument) -> GraphDocument,
) -> Result<(), String> {
    registry.register_request_site(ServiceRequestSite {
        contribution: module_engine_arpg::manifest::MANIFEST.contribution,
        service: module_engine_arpg::AUDIO_REQUEST_ID,
        module: module_engine_arpg::manifest::AUDIO.module,
        explanation: "ARPG requests playback only with an Audio events node and configured cues. Removing the node keeps the cue resources.",
    })?;
    registry.register_asset_free_source(env!("CARGO_PKG_NAME"), |document, source_id| {
        let Some(game) = &document.game else {
            return false;
        };
        // The generator below only uses JSON state/events/input and queues
        // SetColor/Sound through the SDK. Those calls do not read asset files;
        // requested services retain their own declared resource dependencies.
        crate::controller_source_for_project(game).is_some_and(|expected| {
            document
                .custom_sources
                .get(source_id)
                .is_some_and(|source| source.as_bytes() == expected.as_bytes())
        })
    })?;
    registry.register_template(ProjectTemplateContribution {
        id: "two-arenas",
        owner: "game.input",
        label: "Two arenas",
        menu_label: "Two arenas example",
        engine_profile: module_engine_game_ui::authoring::EngineProfileContribution {
            id: "module-engine.arpg",
            label: "ARPG",
            source_feature: "arpg",
        },
        resources: TemplateResources::Package,
        populate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use module_engine_core::{WorldKind, demo_document};

    #[test]
    fn v053_owner_recognizes_generated_bytes_from_roles_not_source_or_node_names() {
        for with_physics in [false, true] {
            let mut registry = AuthoringRegistry::default();
            if with_physics {
                install(&mut registry).unwrap();
            } else {
                install_without_physics(&mut registry).unwrap();
            }
            let mut document =
                (registry.template("two-arenas").unwrap().populate)(demo_document(WorldKind::Ecs));
            let source_id = document.custom_sources.keys().next().unwrap().clone();
            let source = document.custom_sources.remove(&source_id).unwrap();
            document
                .custom_sources
                .insert("renamed-source".into(), source.clone());
            assert_eq!(
                registry.asset_free_source_owner(&document, "renamed-source"),
                Some(env!("CARGO_PKG_NAME"))
            );
            document
                .custom_sources
                .get_mut("renamed-source")
                .unwrap()
                .push('\n');
            assert_eq!(
                registry.asset_free_source_owner(&document, "renamed-source"),
                None
            );
            document
                .custom_sources
                .insert("renamed-source".into(), source);
            let player = document
                .game
                .as_mut()
                .unwrap()
                .scenes
                .get_mut("arena")
                .unwrap()
                .objects
                .iter_mut()
                .find(|object| object.components.contains_key(crate::PLAYER_COMPONENT))
                .unwrap();
            player.object.id += 100;
            assert_eq!(
                registry.asset_free_source_owner(&document, "renamed-source"),
                None,
                "Different input cannot borrow the proof"
            );
        }
    }
}
