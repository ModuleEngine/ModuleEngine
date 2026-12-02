use module_engine_core::GraphDocument;
use module_engine_game_ui::authoring::{
    AuthoringRegistry, ProjectTemplateContribution, TemplateResources,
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
