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
    fn v053_template_binds_native_feedback_and_the_exact_audio_request() {
        for with_physics in [false, true] {
            let mut registry = AuthoringRegistry::default();
            if with_physics {
                install(&mut registry).unwrap();
            } else {
                install_without_physics(&mut registry).unwrap();
            }
            let document =
                (registry.template("two-arenas").unwrap().populate)(demo_document(WorldKind::Ecs));
            let game = document.game.as_ref().unwrap();
            let feedback = module_engine_arpg::manifest::FEEDBACK
                .required_instance(&game.execution)
                .unwrap()
                .2;
            let audio = crate::AUDIO.required_instance(&game.execution).unwrap().2;
            assert_eq!(audio.id, "system-7");
            assert_eq!(feedback.after, std::slice::from_ref(&audio.id));
            assert_eq!(feedback.params["object"], 1);
            assert!(
                registry
                    .request_sites()
                    .iter()
                    .any(|site| site.service == "audio.wav" && site.module == audio.module)
            );
            assert!(
                serde_json::to_value(&document)
                    .unwrap()
                    .get("custom_sources")
                    .is_none()
            );
        }
    }
}
