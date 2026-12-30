//! Discovery of source-owned capabilities and routes to their authoring tools.
use super::{
    Editor, EditorType, Graph, WorkspaceKind, egui, panes::PaneMemory, post_effect_packages,
};
use module_engine_core::{
    CapabilityConfiguration as Route, CapabilityDependencyKind, CapabilityFact,
    CapabilityInventory, CapabilityKind, CapabilityOwner, CapabilityRecord, PoseRegistry,
    WorldKind,
};
use module_engine_game_ui::authoring::ServiceRequestSite;
use module_engine_host_services::AUDIO_SERVICE_MANIFEST;
use std::sync::Arc;

#[path = "configuration_pins.rs"]
mod configuration_pins;
#[path = "engine_overview/panel.rs"]
mod panel;
pub(super) use panel::OverviewPane;
use panel::{CapabilityKey, Section};

#[derive(Default)]
pub(super) struct OverviewCache {
    inventory: Option<Arc<CapabilityInventory>>,
    request_sites: Vec<(String, &'static ServiceRequestSite)>,
    basis: Option<Result<String, String>>,
    pose: Option<Arc<PoseRegistry>>,
    post_effects: Option<Result<post_effect_packages::PackageCatalog, String>>,
    invalidated_at: Option<f64>,
}

impl OverviewCache {
    pub(super) fn invalidate(&mut self, now: f64) {
        self.invalidated_at = Some(now);
    }
    fn needs_refresh(&self, now: f64) -> bool {
        self.inventory.is_none() || self.invalidated_at.is_some_and(|at| now - at >= 0.15)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OverviewTarget {
    Graph {
        scope: Vec<String>,
        node: Option<String>,
    },
    ExecutionNode {
        stage: String,
        node: String,
        module: String,
        instance: u64,
        revision: u64,
    },
    SystemModule(String),
    Rust(String),
    Hlsl(String),
    Window(EditorType),
}
impl OverviewTarget {
    fn editor(&self) -> EditorType {
        match self {
            Self::Graph { .. } => EditorType::ModuleGraph,
            Self::ExecutionNode { .. } => EditorType::GameSystems,
            Self::SystemModule(_) => EditorType::EngineOverview,
            Self::Rust(_) => EditorType::RustCustom,
            Self::Hlsl(_) => EditorType::Hlsl,
            Self::Window(editor) => editor.clone(),
        }
    }
}

fn owner_label(owner: CapabilityOwner) -> &'static str {
    match owner {
        CapabilityOwner::Engine => "Technical engine subsystems",
        CapabilityOwner::Gameplay => "Reusable gameplay packages",
        CapabilityOwner::Project => "Game-specific rules and tools",
        CapabilityOwner::Unknown => "Ownership not described",
    }
}
fn kind_label(kind: CapabilityKind) -> &'static str {
    match kind {
        CapabilityKind::SourceContract => "Source contract",
        CapabilityKind::WorldStorage => "World storage",
        CapabilityKind::Renderer => "Renderer",
        CapabilityKind::RenderPass => "Render pass",
        CapabilityKind::ExecutableSystem => "Executable system",
        CapabilityKind::ComponentData => "Component data",
        CapabilityKind::HostContribution => "Host contribution",
        CapabilityKind::Library => "Helper library",
        CapabilityKind::Service => "Host service",
        CapabilityKind::EditorTool => "Editor tool",
    }
}
fn fact_label(fact: &CapabilityFact) -> &'static str {
    match fact.value {
        Some(true) => "Yes",
        Some(false) => "No",
        None => "Unknown",
    }
}
fn participation_label(record: &CapabilityRecord) -> &'static str {
    match record.participation.value {
        Some(true) => "Participating",
        Some(false) => "Not selected",
        None => "Unknown participation",
    }
}

pub(super) fn manages_library(record: &CapabilityRecord) -> bool {
    !matches!(
        record.metadata.kind,
        CapabilityKind::Service
            | CapabilityKind::Library
            | CapabilityKind::HostContribution
            | CapabilityKind::EditorTool
    )
}

pub(super) fn overview_button(
    ui: &mut egui::Ui,
    label: &str,
    primary: bool,
    enabled: bool,
) -> egui::Response {
    use super::editor_ui::ON_ACCENT;
    let button = if primary {
        egui::Button::new(egui::RichText::new(label).color(ON_ACCENT))
            .fill(super::editor_ui::ACCENT)
            .wrap()
    } else {
        egui::Button::new(label).wrap()
    };
    let response = ui.add_enabled(enabled, button);
    if primary {
        super::editor_ui::paint_keyboard_focus(ui, &response, true);
    }
    response
}

fn matches_search(record: &CapabilityRecord, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty()
        || [&record.metadata.label, &record.id, &record.metadata.purpose]
            .into_iter()
            .any(|text| text.to_lowercase().contains(&query))
        || record
            .dependencies
            .iter()
            .any(|dependency| dependency.id.to_lowercase().contains(&query))
        || (record.metadata.kind == CapabilityKind::Service
            && AUDIO_SERVICE_MANIFEST.matches(&record.id)
            && AUDIO_SERVICE_MANIFEST
                .ids()
                .any(|alias| alias.contains(&query)))
}

fn visible_record(record: &CapabilityRecord, pane: &OverviewPane) -> bool {
    matches_search(record, &pane.search)
        && (!pane.search.trim().is_empty() || record.metadata.owner == pane.owner)
}

fn dependency_label(kind: CapabilityDependencyKind) -> &'static str {
    match kind {
        CapabilityDependencyKind::ActiveModule => "Requires active module",
        CapabilityDependencyKind::PrecedingSystem => "Runs after system",
        CapabilityDependencyKind::Service => "Requests service",
        CapabilityDependencyKind::Library => "Uses helper library",
        CapabilityDependencyKind::ActivatedByAny => "Activated by any of",
    }
}

/// Stable scope IDs, not indices: equal local IDs in alternate renderers are distinct.
fn graph_at<'a>(root: &'a Graph, scope: &[String]) -> Option<&'a Graph> {
    let mut graph = root;
    for id in scope {
        graph = graph
            .nodes
            .iter()
            .find(|node| node.id == *id)?
            .subgraph
            .as_deref()?;
    }
    Some(graph)
}
fn occurrences(root: &Graph, module: &str) -> Vec<(Vec<String>, String)> {
    fn visit(
        graph: &Graph,
        module: &str,
        scope: &mut Vec<String>,
        out: &mut Vec<(Vec<String>, String)>,
    ) {
        for node in &graph.nodes {
            if node.module == module {
                out.push((scope.clone(), node.id.clone()));
            }
            if let Some(inner) = node.subgraph.as_deref() {
                scope.push(node.id.clone());
                visit(inner, module, scope, out);
                scope.pop();
            }
        }
    }
    let mut out = vec![];
    visit(root, module, &mut vec![], &mut out);
    out
}
fn scope_label(scope: &[String]) -> String {
    if scope.is_empty() {
        "Root".into()
    } else {
        format!("Root / {}", scope.join(" / "))
    }
}

impl Editor {
    /// Shared read-only discovery surface. Project Settings remains available to
    /// Team; this does not expose Engine actions or change the document.
    pub(super) fn capability_usage_panel(&mut self, ui: &mut egui::Ui) {
        if self.overview.needs_refresh(self.last_tick) {
            self.refresh_overview();
        }
        let inventory = self.overview.inventory.as_ref().unwrap().clone();
        ui.label("Who uses this / what would stop working");
        ui.small("Read-only · authored requests and source declarations, not running services. No capability is removed here.");
        if self.overview.invalidated_at.is_some() {
            ui.label("Updating authored state… previous evidence shown");
        }
        if ui.button("Refresh usage map").clicked() {
            self.refresh_overview();
        }
        let inventory = self
            .overview
            .inventory
            .as_ref()
            .unwrap_or(&inventory)
            .clone();
        #[cfg(feature = "verification")]
        if std::env::var_os("MODULE_ENGINE_V051_USAGE").is_some()
            && self.v050_completed()
            && ui.is_visible()
            && !ui.is_sizing_pass()
            && !ui.ctx().will_discard()
        {
            let output = std::path::PathBuf::from(
                std::env::var_os("MODULE_ENGINE_UI_SCREENSHOT_TO").unwrap(),
            )
            .with_extension("usage.json");
            let rows = inventory.records.iter().map(|provider| serde_json::json!({
                "provider": provider,
                "consumers": module_engine_player::capabilities::capability_consumers(&inventory, provider)
                    .into_iter().map(|(record, relation)| serde_json::json!({"record":record,"relation":relation})).collect::<Vec<_>>()
            })).collect::<Vec<_>>();
            std::fs::write(output, serde_json::to_vec_pretty(&serde_json::json!({
                "origin":"live read-only usage panel", "can_author_engine":self.can_author_engine(),
                "frame":ui.ctx().cumulative_frame_nr(),"process_id":std::process::id(),
                "rows":rows,"diagnostics":inventory.diagnostics,"document":self.document,
            })).unwrap()).unwrap();
        }
        for diagnostic in &inventory.diagnostics {
            ui.label(diagnostic);
        }
        for provider in &inventory.records {
            let response = egui::CollapsingHeader::new(format!("{} · {}", provider.metadata.label, provider.id))
                .id_salt((
                    "capability-usage",
                    provider.id.as_str(),
                    provider.metadata.kind as u8,
                ))
                .default_open(
                    cfg!(feature = "verification")
                        && matches!(provider.id.as_str(), "audio.wav" | "audio.playback")
                        && std::env::var_os("MODULE_ENGINE_V051_USAGE").is_some(),
                )
                .show(ui, |ui| {
                    usage_detail(ui, &inventory, provider);
                    self.usage_audio_cues(ui, provider);
                    #[cfg(feature = "verification")]
                    if matches!(provider.id.as_str(), "audio.wav" | "audio.playback")
                        && std::env::var_os("MODULE_ENGINE_V051_USAGE").is_some()
                        && self.v050_completed() && ui.is_visible() && !ui.is_sizing_pass() && !ui.ctx().will_discard() {
                        let path = std::path::PathBuf::from(std::env::var_os("MODULE_ENGINE_UI_SCREENSHOT_TO").unwrap()).with_extension("usage-detail.json");
                        let rect = ui.min_rect();
                        let clip = ui.clip_rect();
                        std::fs::write(path, serde_json::to_vec_pretty(&serde_json::json!({
                            "provider":provider,"can_author_engine":self.can_author_engine(),
                            "origin":"actual expanded audio usage body", "frame":ui.ctx().cumulative_frame_nr(),"process_id":std::process::id(),
                            "consumers":module_engine_player::capabilities::capability_consumers(&inventory, provider).into_iter().map(|(record,relation)|serde_json::json!({"record":record,"relation":relation})).collect::<Vec<_>>(),
                            "content_rect":[rect.min.x,rect.min.y,rect.max.x,rect.max.y],
                            "clip_rect":[clip.min.x,clip.min.y,clip.max.x,clip.max.y],
                        })).unwrap()).unwrap();
                    }
                });
            #[cfg(feature = "verification")]
            if matches!(provider.id.as_str(), "audio.wav" | "audio.playback")
                && std::env::var_os("MODULE_ENGINE_V051_USAGE").is_some()
                && self.v050_completed()
            {
                response
                    .header_response
                    .scroll_to_me(Some(egui::Align::Min));
            }
            #[cfg(not(feature = "verification"))]
            let _ = response;
        }
    }

    fn usage_audio_cues(&self, ui: &mut egui::Ui, record: &CapabilityRecord) {
        if matches!(record.id.as_str(), "audio.wav" | "audio.playback")
            && record.participation.value == Some(true)
            && let Some(game) = &self.document.game
        {
            ui.label("Authored sound cue resources (not playback evidence)");
            for (cue, path) in &game.audio_cues {
                ui.label(format!("Sound.cue = {cue} -> {path}"));
            }
        }
    }

    fn refresh_overview(&mut self) {
        self.overview.request_sites.clear();
        self.overview.basis = Some(
            module_engine_project::EngineProfile::from_document(&self.document)
                .map(|profile| format!("{} @ {}", profile.identity.id, profile.identity.version)),
        );
        let root = self
            .distribution
            .as_ref()
            .map(|p| p.package_root.clone())
            .unwrap_or_else(crate::project::source_root);
        self.overview.pose = None;
        let result = crate::host::composition_at(&root).and_then(|composition| {
            self.overview.pose = Some(composition.animation.clone());
            let services = module_engine_player::service_registry_at(
                self.project_asset_root().join(".user/editor-play-state"),
            )?;
            let inventory = module_engine_player::capabilities::capability_inventory(
                &self.document,
                &composition,
                &services,
            );
            // The provider can be displayed under an alias. Only the live
            // inventory determines whether this contribution actually requests it.
            let sites = module_engine_editor_composition::authoring().request_sites();
            for service in inventory
                .records
                .iter()
                .filter(|r| r.metadata.kind == CapabilityKind::Service)
            {
                self.overview.request_sites.extend(
                    sites
                        .iter()
                        .filter(|site| {
                            services.canonical_id(site.service)
                                == services.canonical_id(&service.id)
                        })
                        .map(|site| (service.id.clone(), site)),
                );
            }
            Ok::<_, String>(inventory)
        });
        let mut inventory = result.unwrap_or_else(|error| CapabilityInventory {
            records: vec![],
            diagnostics: vec![format!("Capability inspection failed: {error}")],
        });
        inventory.records.extend(self.module_panel_capabilities());
        inventory.records.sort_by(|a, b| {
            (
                a.participation.value != Some(true),
                a.metadata.kind != CapabilityKind::Renderer,
                a.metadata.kind == CapabilityKind::RenderPass,
                &a.metadata.label,
                &a.id,
            )
                .cmp(&(
                    b.participation.value != Some(true),
                    b.metadata.kind != CapabilityKind::Renderer,
                    b.metadata.kind == CapabilityKind::RenderPass,
                    &b.metadata.label,
                    &b.id,
                ))
        });
        self.overview.inventory = Some(Arc::new(inventory));
        self.overview.invalidated_at = None;
    }

    pub(super) fn engine_overview_panel(&mut self, ui: &mut egui::Ui, pane: &mut OverviewPane) {
        let height = ui.available_height();
        if height < 316. {
            // Include messages and wrapped controls in the scrollable region. They
            // must not collapse the list or the detail pane to a zero-height rect.
            egui::ScrollArea::vertical()
                .id_salt("overview-short")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_height(height.max(154.));
                    ui.spacing_mut().item_spacing.y = 4.;
                    self.overview_body(ui, pane, true);
                });
        } else {
            self.overview_body(ui, pane, false);
        }
    }

    fn overview_sections(&mut self, ui: &mut egui::Ui, pane: &mut OverviewPane) {
        ui.selectable_value(&mut pane.section, Section::Capabilities, "Capabilities");
        ui.selectable_value(&mut pane.section, Section::Alternatives, "Alternatives");
        ui.selectable_value(&mut pane.section, Section::Pins, "Saved pins");
        if pane.section == Section::Alternatives && ui.button("Refresh").clicked() {
            self.overview.post_effects = None;
            self.refresh_overview();
        }
    }

    fn overview_body(&mut self, ui: &mut egui::Ui, pane: &mut OverviewPane, short: bool) {
        if self.overview.needs_refresh(self.last_tick) {
            self.refresh_overview();
        }
        let inventory = self.overview.inventory.as_ref().unwrap().clone();
        let compact_chrome = ui.available_width() < super::editor_ui::COMPACT_HOST_WIDTH
            || ui.available_height() < super::editor_ui::COMPACT_HOST_HEIGHT;
        let split = !compact_chrome && ui.available_width() >= 1120.;
        // Reserve the backdrop before shared controls are painted. Only the
        // capabilities view replaces the host surface; the other tabs retain it.
        let backdrop = split.then(|| {
            (
                ui.painter().add(egui::Shape::Noop),
                ui.available_rect_before_wrap()
                    .expand(super::editor_ui::PANE_BODY_INSET),
            )
        });
        let authority = if self.can_author_engine() {
            "Full · checked sources"
        } else {
            "Project · Engine locked"
        };
        ui.horizontal_wrapped(|ui| {
            if split || short {
                self.overview_sections(ui, pane);
            } else {
                ui.strong("Capabilities");
            }
            if !short {
                super::ui_kit::badge(ui, authority);
            }
            if self.overview.basis.as_ref().is_some_and(Result::is_err) {
                ui.colored_label(super::editor_ui::WARNING, "Basis unknown");
            }
            let label = if split {
                "Working configuration"
            } else {
                "Configuration details"
            };
            ui.menu_button(label, |ui| {
                if short {
                    ui.strong(authority);
                }
                ui.label(&self.document.name);
                ui.label(if self.dirty {
                    "Unsaved changes"
                } else {
                    "No unsaved changes"
                });
                if self.overview.invalidated_at.is_some() {
                    ui.label("Configuration basis update pending");
                }
                if let Some(basis) = &self.overview.basis {
                    match basis {
                        Ok(basis) => {
                            ui.label(format!("Configuration basis: {basis}"));
                        }
                        Err(error) => {
                            ui.colored_label(
                                super::editor_ui::WARNING,
                                format!("Configuration basis unknown: {error}"),
                            );
                        }
                    }
                }
            })
            .response
            .on_hover_text(&self.path);
        });
        if let Some(module) = self.composition_pending_module().map(str::to_owned)
            && (pane.section != Section::Capabilities
                || pane.selected.as_ref().is_none_or(|key| key.id != module)
                || (!pane.detail_open && ui.available_width() < 800.)
                || !inventory
                    .records
                    .iter()
                    .any(|r| r.id == module && visible_record(r, pane)))
        {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Pending library change: {module}"));
                if let Some(record) = inventory
                    .records
                    .iter()
                    .find(|r| r.id == module && manages_library(r))
                {
                    if ui.button("Review pending change").clicked() {
                        pane.selected = Some(CapabilityKey::from(record));
                        pane.owner = record.metadata.owner;
                        pane.search.clear();
                        pane.section = Section::Capabilities;
                        pane.detail_open = true;
                    }
                } else if ui.button("Cancel composition").clicked() {
                    self.composition_edit = Default::default();
                }
            });
        }
        if !short && !split {
            ui.add_space(8.);
            ui.horizontal_wrapped(|ui| self.overview_sections(ui, pane));
        }
        if pane.section == Section::Pins {
            egui::ScrollArea::vertical()
                .id_salt("configuration_pins")
                .show(ui, |ui| {
                    configuration_pins::show(ui, self.saved_configuration(), &self.document)
                });
            return;
        }
        if pane.section == Section::Alternatives {
            let inventory = self.overview.inventory.as_ref().unwrap().clone();
            egui::ScrollArea::vertical()
                .id_salt("alternatives")
                .show(ui, |ui| {
                    self.overview_world_alternatives(ui, &inventory);
                    self.overview_render_alternatives(ui, &inventory);
                    self.overview_post_effect_alternatives(ui);
                    self.overview_pose_alternatives(ui);
                });
            return;
        }
        if !short && !split {
            ui.add_space(8.);
        }
        // Leave room above the independent rounded surfaces after the shared chrome.
        if let Some((layer, rect)) = backdrop {
            ui.painter().set(
                layer,
                egui::Shape::rect_filled(rect, 0, super::editor_ui::FRAME),
            );
        }
        if split {
            ui.add_space(super::editor_ui::PANE_BODY_INSET);
        }
        let top = ui.available_rect_before_wrap().top();
        // Reserve background layers before drawing search and filters. Their final
        // height is known only after those controls have laid out.
        let surfaces = split.then(|| {
            [
                ui.painter().add(egui::Shape::Noop),
                ui.painter().add(egui::Shape::Noop),
            ]
        });
        ui.horizontal(|ui| {
            if split {
                ui.set_max_width(super::editor_ui::CAPABILITIES_WIDTH);
            }
            let search = ui.add(
                egui::TextEdit::singleline(&mut pane.search)
                    .hint_text("Search all groups")
                    .min_size(egui::vec2(0., super::editor_ui::FIELD_HEIGHT))
                    .desired_width((ui.available_width() - 146.).max(40.)),
            );
            if search.changed() {
                pane.detail_open = false;
            }
            if ui
                .add_enabled(!pane.search.is_empty(), egui::Button::new("Clear"))
                .clicked()
            {
                pane.search.clear();
            }
            if ui.button("Refresh").clicked() {
                self.refresh_overview();
            }
        });
        let inventory = self
            .overview
            .inventory
            .as_ref()
            .unwrap_or(&inventory)
            .clone();
        if self.overview.invalidated_at.is_some() {
            ui.small("Updating authored state… previous evidence shown");
        }
        if pane.selected.as_ref().is_none_or(|key| {
            !inventory
                .records
                .iter()
                .any(|r| CapabilityKey::from(r) == *key)
        }) {
            let active = super::registered_renderer(&self.document, &self.registry);
            pane.selected = inventory
                .records
                .iter()
                .find(|r| {
                    r.metadata.owner == pane.owner
                        && r.metadata.kind == CapabilityKind::Renderer
                        && active.is_some_and(|n| n.module == r.id)
                })
                .or_else(|| {
                    inventory
                        .records
                        .iter()
                        .find(|r| r.metadata.owner == pane.owner)
                })
                .map(CapabilityKey::from);
        }
        let groups = [
            (CapabilityOwner::Engine, "Technical systems"),
            (CapabilityOwner::Gameplay, "Gameplay packages"),
            (CapabilityOwner::Project, "Game project"),
            (CapabilityOwner::Unknown, "Unknown owner"),
        ];
        let width = ui.available_width();
        let searching = !pane.search.trim().is_empty();
        let compact = width < super::editor_ui::COMPACT_HOST_WIDTH;
        let choose_group = |ui: &mut egui::Ui, pane: &mut OverviewPane| {
            for (owner, label) in groups {
                let count = inventory
                    .records
                    .iter()
                    .filter(|r| r.metadata.owner == owner)
                    .count();
                if owner == CapabilityOwner::Unknown && count == 0 {
                    continue;
                }
                let caption = if split {
                    let name = match owner {
                        CapabilityOwner::Engine => "Technical",
                        CapabilityOwner::Gameplay => "Gameplay",
                        CapabilityOwner::Project => "Project",
                        CapabilityOwner::Unknown => "Unknown",
                    };
                    format!("{name} {count}")
                } else {
                    format!("{label} ({count})")
                };
                if ui
                    .selectable_value(&mut pane.owner, owner, caption)
                    .on_hover_text(label)
                    .clicked()
                {
                    pane.selected = None;
                    pane.detail_open = false;
                }
            }
        };
        if split {
            ui.scope(|ui| {
                ui.set_max_width(super::editor_ui::CAPABILITIES_WIDTH);
                if searching {
                    ui.small("Results from all groups · Clear restores the selected group");
                } else {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.;
                        choose_group(ui, pane);
                    });
                }
            });
        } else if !(short && compact) {
            if searching {
                ui.small("Results from all groups · Clear restores the selected group");
            } else {
                ui.horizontal_wrapped(|ui| choose_group(ui, pane));
            }
        }
        if compact {
            ui.horizontal_wrapped(|ui| {
                if short {
                    if searching {
                        ui.small("All groups");
                    } else {
                        let name = groups
                            .iter()
                            .find(|(id, _)| *id == pane.owner)
                            .map_or("All groups", |(_, label)| *label);
                        egui::ComboBox::from_id_salt("capability-group")
                            .selected_text(name)
                            .width(166.)
                            .show_ui(ui, |ui| choose_group(ui, pane));
                    }
                }
                let list = if short && pane.detail_open {
                    "Back to systems"
                } else {
                    "Systems"
                };
                ui.selectable_value(&mut pane.detail_open, false, list);
                ui.add_enabled_ui(pane.selected.is_some(), |ui| {
                    ui.selectable_value(&mut pane.detail_open, true, "Selected capability");
                });
            });
        }
        let mut body = ui.available_rect_before_wrap();
        if short {
            body.set_height(body.height().max(106.));
            ui.advance_cursor_after_rect(body);
        }
        let gap = 2. * super::editor_ui::PANE_BODY_INSET + super::editor_ui::ISLAND_GAP;
        let list_width = if compact {
            body.width()
        } else {
            super::editor_ui::CAPABILITIES_WIDTH
        };
        let mut x = body.left();
        // Navigation belongs to the left column. Keep actions and settings
        // aligned with the search box, including when a group label wraps.
        let detail_top = if split { top } else { body.top() };
        if let Some(surfaces) = surfaces {
            for (layer, rect) in surfaces
                .into_iter()
                .zip(panel::split_island_rects(body, top))
            {
                ui.painter().set(
                    layer,
                    egui::Shape::rect_filled(
                        rect,
                        super::editor_ui::ISLAND_RADIUS,
                        super::editor_ui::PANEL,
                    ),
                );
            }
        }
        if !compact || !pane.detail_open {
            let rect = egui::Rect::from_min_size(
                egui::pos2(x, body.top()),
                egui::vec2(list_width, body.height()),
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt("overview-list")
                    .max_rect(rect),
                |ui| {
                    ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                    if split {
                        let heading = groups.iter().find(|(owner,_)| *owner == pane.owner)
                            .map_or("All groups", |(_,label)| *label);
                        super::ui_kit::section_strip(ui, if searching { "Search results" } else { heading });
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("capabilities")
                        .show(ui, |ui| {
                            let records: Vec<_> = inventory
                                .records
                                .iter()
                                .filter(|record| visible_record(record, pane))
                                .collect();
                            if records.is_empty() {
                                ui.label("No matching capabilities. Clear search to return to the selected group.");
                            }
                            if split && !searching {
                                ui.spacing_mut().item_spacing.y = 0.;
                            }
                            for (index,record) in records.into_iter().enumerate() {
                                let style = if searching {
                                    panel::RowStyle::Search
                                } else if split {
                                    panel::RowStyle::Group { alternate: index % 2 == 1 }
                                } else {
                                    panel::RowStyle::Stacked
                                };
                                pane.record_row(ui, record, style);
                            }
                        });
                },
            );
            x += list_width + gap;
        }
        if !compact || pane.detail_open {
            let rect = egui::Rect::from_min_max(
                egui::pos2(if compact { body.left() } else { x }, detail_top),
                body.max,
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt("overview-detail")
                    .max_rect(rect),
                |ui| {
                    ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                    if compact && !short && ui.button("Back to systems").clicked() {
                        pane.detail_open = false;
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("capability-detail")
                        .show(ui, |ui| {
                            if let Some(record) = inventory.records.iter().find(|r| {
                                pane.selected.as_ref() == Some(&CapabilityKey::from(*r))
                                    && visible_record(r, pane)
                            }) {
                                if split {
                                    ui.spacing_mut().item_spacing.y = 4.;
                                }
                                self.overview_detail(ui, record);
                            } else {
                                ui.label(
                                "Select a result or choose Clear to see the previous selection.",
                                );
                            }
                            if !inventory.diagnostics.is_empty() {
                                egui::CollapsingHeader::new(format!(
                                    "Inventory diagnostics ({})",
                                    inventory.diagnostics.len()
                                ))
                                .show(ui, |ui| {
                                    for diagnostic in &inventory.diagnostics {
                                        ui.colored_label(super::editor_ui::WARNING, diagnostic);
                                    }
                                });
                            }
                        });
                },
            );
        }
    }

    fn overview_detail(&mut self, ui: &mut egui::Ui, record: &CapabilityRecord) {
        #[cfg(feature = "verification")]
        if let Ok(expected) = std::env::var("MODULE_ENGINE_V050_CAPABILITY")
            && self.v050_completed()
            && ui.is_visible()
            && !ui.is_sizing_pass()
            && !ui.ctx().will_discard()
        {
            assert!(
                ui.is_visible(),
                "Requested capability detail is not visible"
            );
            assert_eq!(
                record.metadata.label, expected,
                "Wrong live capability detail"
            );
            let output = std::path::PathBuf::from(
                std::env::var_os("MODULE_ENGINE_UI_SCREENSHOT_TO").unwrap(),
            )
            .with_extension("capability.json");
            std::fs::write(output, serde_json::to_vec_pretty(&serde_json::json!({
                "origin":"actual overview_detail UI rendering after callback completion",
                "id":record.id,"label":record.metadata.label,"kind":record.metadata.kind,
                "visible":ui.is_visible(),"sizing_pass":ui.is_sizing_pass(),"discarded_pass":ui.ctx().will_discard(),"frame":ui.ctx().cumulative_frame_nr(),"clip_rect":[ui.clip_rect().min.x,ui.clip_rect().min.y,ui.clip_rect().max.x,ui.clip_rect().max.y],
                "can_author_engine":self.can_author_engine(),"active_window":self.active_window(),
            })).unwrap()).unwrap();
        }
        ui.horizontal_wrapped(|ui| {
            ui.heading(&record.metadata.label)
                .on_hover_text(&record.metadata.purpose);
            ui.monospace(&record.id);
            if let Some(version) = &record.version {
                ui.monospace(version);
            }
        });
        let editable_module = manages_library(record);
        let service = record.metadata.kind == CapabilityKind::Service;
        let offered = if editable_module {
            "Allowed in project"
        } else {
            "Available in project"
        };
        panel::summary(ui, record, offered);
        ui.small("Runtime unverified")
            .on_hover_text("Play, device readiness and Player delivery are unverified here.");
        ui.add_space(6.);

        // For a service the actionable object is its requesting system.
        if service {
            self.overview_relationships_body(ui, record);
        }
        let (mut actions, notes) = self.overview_actions(record);
        let first_route = actions
            .iter()
            .position(|(_, target)| matches!(target, OverviewTarget::ExecutionNode { .. }))
            .or_else(|| {
                actions.iter().position(|(_, target)| {
                    matches!(target, OverviewTarget::Graph { node: None, .. })
                        && record.metadata.kind == CapabilityKind::Renderer
                })
            })
            .or_else(|| {
                actions.iter().position(|(_, target)| {
                    matches!(
                        target,
                        OverviewTarget::Graph { node: Some(_), .. }
                            | OverviewTarget::Rust(_)
                            | OverviewTarget::Hlsl(_)
                    )
                })
            });
        if let Some(index) = first_route {
            actions.swap(0, index);
        }
        let pending = self.composition_pending_module() == Some(record.id.as_str());
        let navigation_first = !pending && first_route.is_some();
        if editable_module && !navigation_first {
            self.composition_controls(ui, record, true);
        }
        if !actions.is_empty() {
            ui.add_space(6.);
            let multiple_nodes = actions
                .iter()
                .filter(|(_, target)| matches!(target, OverviewTarget::ExecutionNode { .. }))
                .count()
                > 1;
            if multiple_nodes {
                ui.strong("Choose the exact node to inspect");
            }
            let draw = |ui: &mut egui::Ui| {
                for (index, (label, target)) in actions.into_iter().enumerate() {
                    self.overview_action(
                        ui,
                        &label,
                        target,
                        navigation_first && !multiple_nodes && index == 0,
                    );
                }
            };
            if record.metadata.kind == CapabilityKind::Renderer
                && ui.available_width() >= super::editor_ui::COMPACT_HOST_WIDTH
            {
                ui.horizontal_wrapped(draw);
            } else {
                draw(ui);
            }
        }
        if editable_module && navigation_first {
            self.composition_controls(ui, record, false);
        }
        for note in notes {
            ui.small(note);
        }
        if !service {
            self.overview_relationships(ui, record);
        }
        if record.metadata.kind == CapabilityKind::Renderer {
            self.render_settings_islands_summary(ui);
            self.render_settings_feedback(ui);
        }
        egui::CollapsingHeader::new("Technical details and evidence")
            .id_salt(("capability-source", &record.id, record.metadata.kind as u8))
            .show(ui, |ui| {
                ui.label(&record.metadata.purpose);
                ui.monospace(&record.id);
                ui.small(format!("{} · {}", owner_label(record.metadata.owner), kind_label(record.metadata.kind)));
                ui.small("This view changes neither installed native code nor an existing Player export.");
                ui.label(format!(
                    "Implementation: {}",
                    record
                        .metadata
                        .source_package
                        .as_deref()
                        .unwrap_or("Source did not declare a package")
                ));
                ui.label(format!(
                    "Contract version: {}",
                    record
                        .version
                        .as_deref()
                        .unwrap_or("Not separately versioned")
                ));
                ui.strong("Evidence (not runtime readiness)");
                ui.label(format!("Available: {}", fact_label(&record.available)));
                ui.label(&record.available.evidence);
                ui.label(format!(
                    "Participating: {}",
                    fact_label(&record.participation)
                ));
                ui.label(&record.participation.evidence);
                for dependency in &record.dependencies {
                    ui.label(format!(
                        "{}: {}",
                        dependency_label(dependency.kind),
                        dependency.id
                    ));
                }
                if let Some(inventory) = &self.overview.inventory {
                    usage_detail(ui, inventory, record);
                }
                self.usage_audio_cues(ui, record);
                for id in &record.provided_components {
                    ui.label(format!("Provides: {id}"));
                }
                for id in &record.consumed_components {
                    ui.label(format!("Consumes (static): {id}"));
                }
                if record.metadata.configuration.contains(&Route::NativeSource) {
                    ui.small(
                        "Native source changes require rebuilding the implementation package.",
                    );
                }
            });
    }

    fn overview_action(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        target: OverviewTarget,
        primary: bool,
    ) {
        let validation = self.overview_target_valid(&target);
        let response = overview_button(ui, label, primary, validation.is_ok());
        if response.clicked() {
            self.overview_navigation = Some(target);
        }
        if let Err(reason) = validation {
            response.on_disabled_hover_text(&reason);
            ui.small(reason);
        }
    }

    fn overview_relationships(&mut self, ui: &mut egui::Ui, record: &CapabilityRecord) {
        super::ui_kit::collapsible_section(ui, "What depends on this", false, |ui| {
            self.overview_relationships_body(ui, record);
        });
    }

    fn overview_relationships_body(&mut self, ui: &mut egui::Ui, record: &CapabilityRecord) {
        let Some(inventory) = self.overview.inventory.clone() else {
            return;
        };
        let consumers =
            module_engine_player::capabilities::capability_consumers(&inventory, record);
        if consumers.is_empty() {
            if record.metadata.kind == CapabilityKind::Service {
                ui.small(match record.participation.value {
                    Some(false) => "No current request. The service stays installed.",
                    _ => "The requesting system could not be identified.",
                });
            } else {
                ui.small("No declared direct consumer. Prepare removal checks other uses.");
            }
            return;
        }
        let single = consumers.len() == 1;
        ui.add_space(4.);
        ui.strong(if record.metadata.kind == CapabilityKind::Service {
            "Requested by"
        } else {
            "Used by"
        });
        for (consumer, relation) in consumers {
            ui.label(format!(
                "{} · {}",
                consumer.metadata.label,
                participation_label(consumer)
            ));
            // Only a unique installed hint for a real service edge can identify
            // the request site. Activation alternatives alone are insufficient.
            if relation == CapabilityDependencyKind::Service {
                let mut sites = self
                    .overview
                    .request_sites
                    .iter()
                    .filter(|(id, site)| *id == record.id && site.contribution == consumer.id)
                    .map(|(_, site)| *site);
                if let (Some(site), None) = (sites.next(), sites.next()) {
                    let targets = self.execution_targets(site.module);
                    let primary = single && targets.len() == 1;
                    if targets.is_empty() {
                        ui.small("The requesting node is absent from the applied graph.");
                    }
                    for (label, target) in targets {
                        self.overview_action(ui, &label, target, primary);
                    }
                    if let Some(module) = inventory
                        .records
                        .iter()
                        .find(|r| r.id == site.module && manages_library(r))
                    {
                        self.overview_action(
                            ui,
                            &format!("View {}", module.metadata.label),
                            OverviewTarget::SystemModule(module.id.clone()),
                            false,
                        );
                    }
                    ui.small(site.explanation);
                    continue;
                }
            }
            ui.small(dependency_label(relation));
            let (actions, _) = self.overview_actions(consumer);
            for (label, target) in actions
                .into_iter()
                .filter(|(_, target)| matches!(target, OverviewTarget::ExecutionNode { .. }))
            {
                self.overview_action(ui, &label, target, false);
            }
        }
    }

    fn execution_targets(&self, module: &str) -> Vec<(String, OverviewTarget)> {
        self.document
            .game
            .as_ref()
            .into_iter()
            .flat_map(|game| &game.execution.stages)
            .flat_map(|stage| {
                stage
                    .nodes
                    .iter()
                    .filter(move |node| node.module == module)
                    .map(move |node| {
                        (
                            format!("Show {} / {} · {}", stage.name, node.id, node.module),
                            OverviewTarget::ExecutionNode {
                                stage: stage.name.clone(),
                                node: node.id.clone(),
                                module: node.module.clone(),
                                instance: self.module_document_instance,
                                revision: self.document_revision,
                            },
                        )
                    })
            })
            .collect()
    }

    fn overview_route(&mut self, ui: &mut egui::Ui, label: &str, target: OverviewTarget) {
        let availability = self.overview_target_valid(&target);
        let button = ui.add_enabled(availability.is_ok(), egui::Button::new(label).wrap());
        if button.clicked() {
            self.overview_navigation = Some(target);
        }
        if let Err(reason) = availability {
            button.on_disabled_hover_text(&reason);
            ui.small(reason);
        }
    }

    fn overview_world_alternatives(&mut self, ui: &mut egui::Ui, inventory: &CapabilityInventory) {
        super::editor_ui::section(ui, "World storage");
        let selected = self
            .registry
            .render_route(&self.document)
            .map(|route| route.world);
        let current = match &selected {
            Ok(world) => format!("Current: {} · {}", world.module, world.id),
            Err(error) => format!("Current world unavailable: {error}"),
        };
        ui.label(current);
        let editable = self.can_author_engine() && !self.json_dirty && selected.is_ok();
        let selected = selected.ok().map(|world| world.module.clone());
        for record in inventory.records.iter().filter(|record| {
            record.metadata.kind == CapabilityKind::WorldStorage && record.installed
        }) {
            let chosen = selected.as_deref() == Some(&record.id);
            show_implementation(ui, record, chosen);
            let kind = self
                .registry
                .world_metadata(&record.id)
                .map(|metadata| metadata.kind);
            if let Some(kind) = kind.filter(|kind| {
                *kind != WorldKind::Custom
                    && self.registry.world_module_for_kind(*kind) == Some(&record.id)
            }) {
                if !chosen
                    && ui
                        .add_enabled(
                            editable && record.available.value != Some(false),
                            egui::Button::new(format!("Use {}", record.metadata.label)).wrap(),
                        )
                        .clicked()
                {
                    self.switch_world(kind);
                }
            } else if !chosen && record.available.value != Some(false) {
                self.overview_route(
                    ui,
                    "Open root graph",
                    OverviewTarget::Graph {
                        scope: vec![],
                        node: None,
                    },
                );
            }
        }
    }

    fn overview_render_alternatives(&mut self, ui: &mut egui::Ui, inventory: &CapabilityInventory) {
        super::editor_ui::section(ui, "Renderer");
        let selected = super::registered_renderer(&self.document, &self.registry);
        ui.label(selected.map_or_else(
            || "No unique renderer is connected.".into(),
            |node| format!("Current: {} · {}", node.module, node.id),
        ));
        for record in inventory
            .records
            .iter()
            .filter(|record| record.metadata.kind == CapabilityKind::Renderer && record.installed)
        {
            show_implementation(
                ui,
                record,
                selected.is_some_and(|node| node.module == record.id),
            );
        }
        let node = selected.map(|node| node.id.clone());
        self.overview_route(
            ui,
            "Open root graph",
            OverviewTarget::Graph {
                scope: vec![],
                node,
            },
        );
        if !self.document.engine.exposure.variants.is_empty() {
            egui::CollapsingHeader::new("Prepared Project choices").show(ui, |ui| {
                for (id, group) in &self.document.engine.exposure.variants {
                    let selected = self
                        .document
                        .project
                        .variants
                        .get(id)
                        .unwrap_or(&group.default);
                    ui.label(format!(
                        "{id} · Current: {}",
                        super::render_settings_ui::variant_label(group, selected)
                    ));
                    for option in group.options.values() {
                        ui.small(&option.label);
                    }
                }
                self.overview_route(
                    ui,
                    "Open Project Settings",
                    OverviewTarget::Window(EditorType::ProjectSettings),
                );
            });
        }
    }

    fn overview_post_effect_alternatives(&mut self, ui: &mut egui::Ui) {
        super::editor_ui::section(ui, "Post-effect packages");
        let mut passes = vec![];
        if let Some(renderer) = super::registered_pass_renderer(&self.document, &self.registry)
            && let Some(graph) = renderer.subgraph.as_deref()
        {
            for node in graph
                .nodes
                .iter()
                .filter(|node| post_effect_packages::is_replaceable(node, &self.registry))
            {
                let binding = post_effect_packages::binding(node);
                let current = binding
                    .as_ref()
                    .map_or_else(|| "Inline HLSL".into(), ToString::to_string);
                passes.push((
                    node.id.clone(),
                    current,
                    OverviewTarget::Graph {
                        scope: vec![renderer.id.clone()],
                        node: Some(node.id.clone()),
                    },
                ));
            }
        }
        if passes.is_empty() {
            ui.label("The connected Vulkan graph has no compatible custom post-effect pass.");
        }
        for (pass, current, target) in passes {
            ui.label(format!("{pass} · Current: {current}"));
            self.overview_route(ui, &format!("Open pass {pass}"), target);
        }
        let root = self.project_asset_root();
        match self
            .overview
            .post_effects
            .get_or_insert_with(|| post_effect_packages::catalog(&root))
        {
            Ok(packages) if packages.is_empty() => {
                ui.small("No packages found under assets/gpu/passes.");
            }
            Ok(packages) => {
                ui.small(format!(
                    "{} package inputs · validated again on selection",
                    post_effect_packages::ABI
                ));
                for (key, compatibility) in packages {
                    ui.label(key.to_string());
                    if let Err(error) = compatibility {
                        ui.small(format!("Unavailable: {error}"));
                    }
                }
            }
            Err(error) => {
                ui.label(format!("Package catalog unavailable: {error}"));
            }
        }
    }

    fn overview_pose_alternatives(&mut self, ui: &mut egui::Ui) {
        super::editor_ui::section(ui, "Animation pose");
        let Some(solvers) = self.overview.pose.clone() else {
            ui.label("The pose provider registry is unavailable.");
            return;
        };
        let root = self.project_asset_root();
        let can_select = self.can_author_engine();
        self.game_workbench.set_animation_context(&root, can_select);
        let model = match self
            .game_workbench
            .inspect_pose_alternatives(&self.document, &solvers)
        {
            Ok(Some(pose)) => {
                if let Some(model) = pose.model {
                    let current = pose.selected.map_or_else(
                        || "Off".into(),
                        |solver| format!("{} ({})", solver.label, solver.id),
                    );
                    ui.label(format!("{} · Current: {current}", pose.object));
                    ui.small("Off · Rest pose");
                    self.overview_route(
                        ui,
                        "Open Inspector → Animation",
                        OverviewTarget::Window(EditorType::Inspector),
                    );
                    Some(model)
                } else {
                    ui.label(format!("{} has no model pose to select.", pose.object));
                    None
                }
            }
            Ok(None) => {
                if self.document.game.is_some() {
                    ui.label("Select a model object in Hierarchy to see its current and compatible providers.");
                    self.overview_route(
                        ui,
                        "Open Hierarchy",
                        OverviewTarget::Window(EditorType::Hierarchy),
                    );
                } else {
                    ui.label("This project has no authored game scene.");
                }
                None
            }
            Err(error) => {
                ui.label(format!("Model pose unavailable: {error}"));
                None
            }
        };
        for solver in solvers.solvers() {
            let availability = match model.as_ref() {
                Some(model) if model.supports_solver(solver) => "Compatible",
                Some(_) => "Unavailable for this model",
                None => "Installed",
            };
            ui.label(format!(
                "{} · {} @ {} · {availability}",
                solver.label, solver.id, solver.version
            ));
        }
        if solvers.solvers().next().is_none() {
            ui.small("No pose providers are installed.");
        }
    }

    fn overview_actions(
        &self,
        record: &CapabilityRecord,
    ) -> (Vec<(String, OverviewTarget)>, Vec<String>) {
        let mut actions = vec![];
        let mut notes = vec![];
        let mut add = |label: String, target: OverviewTarget| {
            if !actions.iter().any(|(_, existing)| existing == &target) {
                actions.push((label, target));
            }
        };
        let instances = occurrences(&self.document.root, &record.id);
        for route in &record.metadata.configuration {
            match route {
                Route::RootGraph => {
                    for (scope, node) in &instances {
                        add(
                            format!("Show {node} in {}", scope_label(scope)),
                            OverviewTarget::Graph {
                                scope: scope.clone(),
                                node: Some(node.clone()),
                            },
                        );
                    }
                    if instances.is_empty() && record.installed {
                        add(
                            "Open root graph (module not placed)".into(),
                            OverviewTarget::Graph {
                                scope: vec![],
                                node: None,
                            },
                        );
                    }
                }
                Route::RenderGraph => {
                    for (scope, id) in &instances {
                        let node = graph_at(&self.document.root, scope)
                            .and_then(|g| g.nodes.iter().find(|n| n.id == *id))
                            .unwrap();
                        if record.metadata.kind == CapabilityKind::Renderer {
                            if node.subgraph.is_some() {
                                let mut inner = scope.clone();
                                inner.push(id.clone());
                                add(
                                    format!("Open render graph: {}", scope_label(&inner)),
                                    OverviewTarget::Graph {
                                        scope: inner,
                                        node: None,
                                    },
                                );
                            }
                        } else {
                            add(
                                format!("Show {id} in {}", scope_label(scope)),
                                OverviewTarget::Graph {
                                    scope: scope.clone(),
                                    node: Some(id.clone()),
                                },
                            );
                        }
                    }
                    if instances.is_empty() || record.metadata.kind != CapabilityKind::Renderer {
                        if let Some(renderer) =
                            super::registered_pass_renderer(&self.document, &self.registry)
                                .filter(|n| n.subgraph.is_some())
                        {
                            add(
                                "Open active render graph".into(),
                                OverviewTarget::Graph {
                                    scope: vec![renderer.id.clone()],
                                    node: None,
                                },
                            );
                        } else {
                            notes.push(
                                "No connected Vulkan render graph exists in this project.".into(),
                            );
                        }
                    }
                }
                Route::ExecutionGraph => {
                    if self.document.game.is_some() {
                        let targets = self.execution_targets(&record.id);
                        if targets.is_empty() {
                            notes.push("No node of this module in the applied Gameplay Systems schedule. Library membership and placement are separate.".into());
                            add(
                                "Open Gameplay Systems (no placed node)".into(),
                                OverviewTarget::Window(EditorType::GameSystems),
                            );
                        }
                        for (label, target) in targets {
                            add(label, target);
                        }
                    } else {
                        notes
                            .push("This graph-only project has no game execution schedule.".into());
                    }
                }
                Route::RustSource | Route::HlslSource => {
                    let mut sources = std::collections::BTreeSet::new();
                    for (scope, id) in &instances {
                        if let Some(source) = graph_at(&self.document.root, scope)
                            .and_then(|g| g.nodes.iter().find(|n| n.id == *id))
                            .and_then(|n| n.params.get("source_id"))
                            .and_then(|v| v.as_str())
                        {
                            sources.insert(source.to_owned());
                        }
                    }
                    if let Some(game) = &self.document.game {
                        for node in game
                            .execution
                            .stages
                            .iter()
                            .flat_map(|s| &s.nodes)
                            .filter(|n| n.module == record.id)
                        {
                            if let Some(source) =
                                node.params.get("source_id").and_then(|v| v.as_str())
                            {
                                sources.insert(source.to_owned());
                            }
                        }
                    }
                    if sources.is_empty() {
                        notes.push("No source instance is assigned to this capability in the current project.".into());
                    }
                    for source in sources {
                        let (label, target) = if *route == Route::RustSource {
                            (format!("Edit Rust: {source}"), OverviewTarget::Rust(source))
                        } else {
                            (format!("Edit HLSL: {source}"), OverviewTarget::Hlsl(source))
                        };
                        add(label, target);
                    }
                }
                Route::ProjectSettings => add(
                    "Open permitted Project Settings".into(),
                    OverviewTarget::Window(EditorType::ProjectSettings),
                ),
                Route::ComponentFields => {
                    if self.document.game.is_some() {
                        add(
                            "Open Inspector (select a scene object)".into(),
                            OverviewTarget::Window(EditorType::Inspector),
                        );
                    } else {
                        notes.push("Component data is inspected in the owning graph/object tool; no authored game scene is present.".into());
                    }
                }
                Route::ModuleTool => {
                    for panel in &self.panel_registry {
                        if panel.module == record.id || record.id == panel.capability_id() {
                            add(
                                format!("Open {}", panel.label),
                                OverviewTarget::Window(EditorType::Extension(panel.id.clone())),
                            );
                        }
                    }
                }
                Route::NativeSource => {}
            }
        }
        if actions.is_empty() && manages_library(record) {
            notes.push(
                "No live editor target is provided for this capability in this project.".into(),
            );
        }
        (actions, notes)
    }

    fn overview_target_valid(&self, target: &OverviewTarget) -> Result<(), String> {
        if self.json_dirty {
            return Err("Apply or discard the Project File draft first".into());
        }
        let editor = target.editor();
        if editor.requires_engine() && !self.can_author_engine() {
            return Err("Full profile and checked matching sources are required".into());
        }
        if matches!(editor, EditorType::Extension(_))
            && !self
                .available_editors()
                .iter()
                .any(|item| item.editor == editor)
        {
            return Err(
                "This module tool is unavailable for the current project and editing rights".into(),
            );
        }
        match target {
            OverviewTarget::ExecutionNode {
                stage,
                node,
                module,
                instance,
                revision,
            } => {
                if *instance != self.module_document_instance || *revision != self.document_revision
                {
                    return Err(
                        "The project or applied revision changed; select the current request again"
                            .into(),
                    );
                }
                let game = self
                    .document
                    .game
                    .as_ref()
                    .ok_or("This project has no game execution schedule")?;
                let count = game
                    .execution
                    .stages
                    .iter()
                    .filter(|candidate| candidate.name == *stage)
                    .flat_map(|stage| &stage.nodes)
                    .filter(|candidate| candidate.id == *node && candidate.module == *module)
                    .count();
                let all_ids = game
                    .execution
                    .stages
                    .iter()
                    .flat_map(|stage| &stage.nodes)
                    .filter(|candidate| candidate.id == *node)
                    .count();
                let stages = game
                    .execution
                    .stages
                    .iter()
                    .filter(|candidate| candidate.name == *stage)
                    .count();
                if count != 1 || all_ids != 1 || stages != 1 {
                    return Err(
                        "The exact stage, node and module no longer identify a unique target"
                            .into(),
                    );
                }
            }
            OverviewTarget::Graph { scope, node } => {
                let graph = graph_at(&self.document.root, scope)
                    .ok_or("The graph scope no longer exists")?;
                if node
                    .as_ref()
                    .is_some_and(|id| !graph.nodes.iter().any(|node| node.id == *id))
                {
                    return Err("The node no longer exists in that graph scope".into());
                }
            }
            OverviewTarget::Rust(source) => {
                if !self.document.custom_sources.contains_key(source)
                    || !self.can_edit_source(source)
                {
                    return Err("This Rust source is missing or read-only".into());
                }
            }
            OverviewTarget::Hlsl(source) => {
                if !self.document.shader_sources.contains_key(source) {
                    return Err("This HLSL source is missing".into());
                }
            }
            OverviewTarget::Window(EditorType::GameSystems) if self.document.game.is_none() => {
                return Err("This project has no game execution schedule".into());
            }
            _ => {}
        }
        Ok(())
    }

    /// Deferred until pane swaps finish: navigation must not be overwritten by a
    /// target pane's old memory later in the same dock frame.
    pub(super) fn apply_overview_navigation(&mut self) {
        let Some(target) = self.overview_navigation.take() else {
            return;
        };
        if let Err(error) = self.overview_target_valid(&target) {
            self.status = error;
            return;
        }
        if let OverviewTarget::ExecutionNode {
            stage,
            node,
            module,
            ..
        } = &target
        {
            if let Err(error) =
                self.game_workbench
                    .focus_system_node(&self.document, stage, node, module)
            {
                self.status = error;
                return;
            }
            self.reveal_editor(EditorType::GameSystems);
            self.personal_dirty = true;
            return;
        }
        if matches!(target, OverviewTarget::SystemModule(_)) {
            // Returning immediately after Apply must not show the cached request.
            self.refresh_overview();
        }
        let kind = target.editor();
        self.reveal_editor(kind.clone());
        let Some(id) = self.active_window() else {
            return;
        };
        let (layout, panes) = match self.workspace {
            WorkspaceKind::Engine => (&self.engine_layout, &mut self.engine_panes),
            WorkspaceKind::Project => (&self.project_layout, &mut self.project_panes),
        };
        if !layout.panes().contains(&(id, kind)) {
            return;
        } // e.g. area limit; keep the existing navigation error.
        let memory = panes
            .entry(id)
            .or_insert_with(|| PaneMemory::new(Default::default(), &self.document));
        match target {
            OverviewTarget::SystemModule(module) => {
                let Some(record) = self.overview.inventory.as_ref().and_then(|inventory| {
                    inventory
                        .records
                        .iter()
                        .find(|r| r.id == module && manages_library(r))
                }) else {
                    self.status =
                        format!("The module '{module}' is missing from this project's inventory.");
                    return;
                };
                memory.overview.selected = Some(CapabilityKey::from(record));
                memory.overview.owner = record.metadata.owner;
                memory.overview.search.clear();
                memory.overview.section = Section::Capabilities;
                memory.overview.detail_open = true;
                memory.snapshot(&self.document);
            }
            OverviewTarget::Graph { scope, node } => {
                memory.snapshot.graph_scope = scope;
                memory.rebind_scope(&self.document);
                memory.graph_canvas.select_only(node.clone());
                memory.graph_canvas.pending = None;
                let zoom = if memory.graph_path.first().is_some_and(|index| {
                    super::has_render_pass_graph(
                        &self.registry,
                        &self.document.root.nodes[*index].module,
                    )
                }) {
                    1.
                } else {
                    0.65
                };
                memory.graph_canvas.zoom = zoom;
                memory.graph_canvas.pan = node
                    .as_ref()
                    .and_then(|id| {
                        graph_at(&self.document.root, &memory.snapshot.graph_scope)?
                            .nodes
                            .iter()
                            .find(|n| n.id == *id)
                    })
                    .map(|node| {
                        egui::vec2(32. - node.position[0] * zoom, 48. - node.position[1] * zoom)
                    })
                    .unwrap_or(egui::vec2(28., 35.));
                memory.snapshot(&self.document);
            }
            OverviewTarget::Rust(source) => {
                if memory.current_source != source {
                    memory.current_source = source;
                    memory.program = None;
                    memory.command_program = None;
                    memory.source_error = None;
                    memory.code_canvas.select_only(None);
                    memory.code_canvas.pending = None;
                    memory.code_positions.clear();
                }
                memory.snapshot(&self.document);
            }
            OverviewTarget::Hlsl(source) => {
                memory.current_shader = source;
                memory.snapshot(&self.document);
            }
            OverviewTarget::Window(_) | OverviewTarget::ExecutionNode { .. } => {}
        }
        self.personal_dirty = true;
    }
}

fn usage_detail(ui: &mut egui::Ui, inventory: &CapabilityInventory, provider: &CapabilityRecord) {
    let consumers = module_engine_player::capabilities::capability_consumers(inventory, provider);
    ui.label(format!(
        "Selected in this project: {}",
        fact_label(&provider.participation)
    ));
    if consumers.is_empty() {
        ui.label("No direct consumer declared in this inventory. This is not proof that removal is safe.");
    }
    for (consumer, relation) in consumers {
        let consequence = match relation {
            CapabilityDependencyKind::Service => {
                "Its declared service request would be unavailable"
            }
            CapabilityDependencyKind::ActiveModule => {
                "Its required active module would be unavailable"
            }
            CapabilityDependencyKind::Library => "Its implementation requires this helper library",
            CapabilityDependencyKind::PrecedingSystem => {
                "Its ordering references this system. This is not a required capability."
            }
            CapabilityDependencyKind::ActivatedByAny => {
                "One activation alternative would be absent. Other alternatives may remain."
            }
        };
        ui.label(format!(
            "{} ({}) · {}",
            consumer.metadata.label,
            consumer.id,
            participation_label(consumer)
        ));
        ui.small(consequence);
    }
    ui.small("Declared direct relationships only. Unknown or unselected consumers are not evidence of a running failure. No transitive removal simulation.");
}

fn show_implementation(ui: &mut egui::Ui, record: &CapabilityRecord, chosen: bool) {
    let state = if chosen {
        "Current"
    } else {
        match record.available.value {
            Some(true) => "Available",
            Some(false) => "Outside the project’s module library",
            None => "Installed · availability unknown",
        }
    };
    let version = record.version.as_deref().unwrap_or("unversioned");
    ui.label(format!(
        "{} · {} @ {version} · {state}",
        record.metadata.label, record.id
    ));
}

// Native diagnostic reads the same inventory/routes as the visible Overview.
// It never grants Engine rights or opens an otherwise unavailable window.
#[cfg(feature = "verification")]
impl Editor {
    pub(super) fn v050_discovery(&mut self) -> serde_json::Value {
        self.refresh_overview();
        let inventory = self.overview.inventory.as_ref().unwrap().clone();
        let records = inventory.records.iter().filter(|r| {
            r.id=="game.input" || matches!(r.metadata.label.as_str(), "Audio playback service" | "ARPG sound events" | "ARPG host integration")
        }).map(|record| {
            let (actions,notes)=self.overview_actions(record);
            serde_json::json!({"record":record,"live_actions":actions.into_iter().map(|(label,_)|label).collect::<Vec<_>>(),"notes":notes})
        }).collect::<Vec<_>>();
        let mut denied = None;
        if std::env::var_os("MODULE_ENGINE_V051_USAGE").is_some() {
            self.workspace = WorkspaceKind::Project;
            self.reveal_editor(EditorType::ProjectSettings);
        } else {
            match (
                self.can_author_engine(),
                std::env::var("MODULE_ENGINE_V050_CAPABILITY"),
            ) {
                (true, Ok(label)) => {
                    let record = inventory
                        .records
                        .iter()
                        .find(|r| r.metadata.label == label)
                        .expect("Requested real capability");
                    self.workspace = WorkspaceKind::Engine;
                    self.reveal_editor(EditorType::EngineOverview);
                    self.seed_capture_pane();
                    if let Some(id) = self.active_window() {
                        let pane = &mut self
                            .engine_panes
                            .get_mut(&id)
                            .expect("Overview pane")
                            .overview;
                        pane.selected = Some(CapabilityKey::from(record));
                        pane.owner = record.metadata.owner;
                        pane.detail_open = true;
                    }
                }
                (false, _) => {
                    self.reveal_editor(EditorType::EngineOverview);
                    assert_eq!(
                        self.status,
                        "Engine editor unavailable in this distribution"
                    );
                    denied = Some(self.status.clone());
                    self.workspace = WorkspaceKind::Project;
                    self.reveal_editor(EditorType::ProjectSettings);
                }
                _ => {}
            }
        }
        let cues=self.document.game.as_ref().map(|game| game.audio_cues.iter().map(|(event,path)| {
            let resource=self.project_asset_root().join(path);
            serde_json::json!({"event":event,"cue_path":path,"resource_sha256":module_engine_project::hash_file(&resource),"resource":resource})
        }).collect::<Vec<_>>()).unwrap_or_default();
        let requests = self
            .document
            .game
            .as_ref()
            .map(|game| {
                let root = self.distribution.as_ref().unwrap().package_root.clone();
                let composition = crate::host::composition_at(&root).unwrap();
                let mut requests = composition
                    .systems
                    .active_game_contributions(&game.execution)
                    .into_iter()
                    .flat_map(|c| (c.service_requests)(game).unwrap())
                    .collect::<Vec<_>>();
                let services = module_engine_player::service_registry_at(
                    self.project_asset_root().join(".user/editor-play-state"),
                )
                .unwrap();
                if let Some(request) = services.preferences_request(game).unwrap()
                    && !requests
                        .iter()
                        .any(|r| services.canonical_id(&r.id) == request.id)
                {
                    requests.push(request);
                }
                requests
            })
            .unwrap_or_default();
        serde_json::json!({"denied_overview_attempt":denied,"internal_inventory_is_not_author_visibility":true,"author_can_open_overview":self.can_author_engine(),"requests":requests,"records":records,"diagnostics":inventory.diagnostics,"audio_cues":cues,"scope":"Authored event-to-cue resources and declared service routes; no audio playback claim"})
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        dock::{Axis, DockLayout},
        panes,
    };
    use super::*;
    use module_engine_core::{WorldKind, demo_document, make_node};
    use module_engine_script::TestArtifactGuard;

    #[test]
    fn read_only_usage_map_is_visible_in_team_without_engine_access_or_document_changes() {
        for document in [
            crate::game_templates::demo_document(),
            crate::game_templates::puzzle_document(),
        ] {
            let guard = fixture(&document);
            let mut editor = Editor::new(document.clone(), guard.path().join("project.json"));
            editor.distribution.as_mut().unwrap().profile =
                crate::distribution::DistributionProfile::Team;
            assert!(!editor.can_author_engine());
            let ctx = egui::Context::default();
            let text = panel_frame(&ctx, [480., 960.], vec![], |ui| {
                editor.capability_usage_panel(ui)
            });
            assert!(
                text.iter()
                    .any(|(t, _)| t == "Who uses this / what would stop working")
            );
            assert_eq!(editor.document, document);
            assert!(!editor.dirty);
            assert!(editor.overview_navigation.is_none());
            assert!(
                editor
                    .overview_target_valid(&OverviewTarget::Window(EditorType::EngineOverview))
                    .is_err()
            );
        }
    }

    fn fixture(document: &module_engine_core::GraphDocument) -> TestArtifactGuard {
        let guard = TestArtifactGuard::new(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/test-temp"),
            "overview",
        )
        .unwrap();
        crate::distribution::copy_native_fixture(guard.path());
        crate::distribution::write_full_manifest(guard.path(), document).unwrap();
        guard
    }
    fn inventory(editor: &mut Editor) -> Arc<CapabilityInventory> {
        editor.refresh_overview();
        editor.overview.inventory.as_ref().unwrap().clone()
    }
    fn record<'a>(inventory: &'a CapabilityInventory, id: &str) -> &'a CapabilityRecord {
        inventory.records.iter().find(|r| r.id == id).unwrap()
    }
    fn frame(
        editor: &mut Editor,
        pane: &mut OverviewPane,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Pos2)> {
        panel_frame(ctx, [1440., 1080.], events, |ui| {
            editor.engine_overview_panel(ui, pane)
        })
    }

    fn panel_frame(
        ctx: &egui::Context,
        size: [f32; 2],
        events: Vec<egui::Event>,
        draw: impl FnMut(&mut egui::Ui),
    ) -> Vec<(String, egui::Pos2)> {
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(size[0], size[1]),
                )),
                focused: true,
                events,
                ..Default::default()
            },
            draw,
        );
        let text = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    text.pos + text.galley.size() * 0.5,
                )),
                _ => None,
            })
            .collect();
        output.drop_without_applying_deltas();
        text
    }

    fn click(label: &str, mut draw: impl FnMut(Vec<egui::Event>) -> Vec<(String, egui::Pos2)>) {
        let text = draw(vec![]);
        let pos = text
            .iter()
            .find(|(value, _)| value == label)
            .unwrap_or_else(|| {
                panic!(
                    "Missing {label} in {:?}",
                    text.iter().map(|(value, _)| value).collect::<Vec<_>>()
                )
            })
            .1;
        for pressed in [true, false] {
            draw(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
        }
    }

    fn assert_visible_fact(text: &[(String, egui::Pos2)], label: &str, value: &str) {
        let row = text
            .iter()
            .find(|(text, _)| text == label)
            .unwrap_or_else(|| panic!("Missing fact {label}"));
        assert!(
            text.iter().any(|(text, pos)| text == value
                && pos.x > row.1.x
                && (pos.y - row.1.y).abs() < 2.),
            "Missing value {value} next to {label}"
        );
    }

    #[test]
    fn short_overview_opens_the_first_visible_system_and_returns_to_the_list() {
        let document = crate::host::gpu_document(
            WorldKind::Objects,
            module_engine_vulkan::RenderPath::Forward,
        );
        let guard = fixture(&document);
        let mut editor = Editor::new(document.clone(), guard.path().join("project.json"));
        let ctx = egui::Context::default();
        super::super::editor_ui::configure(&ctx);
        let mut pane = OverviewPane::default();
        let mut draw = |events| {
            panel_frame(&ctx, [510., 150.], events, |ui| {
                editor.engine_overview_panel(ui, &mut pane)
            })
        };
        draw(vec![]);
        let visible = |text: &[(String, egui::Pos2)], label: &str| {
            assert!(
                text.iter().any(|(s, p)| s == label
                    && (0.0..510.).contains(&p.x)
                    && (0.0..150.).contains(&p.y)),
                "Missing {label}: {text:?}"
            );
        };
        visible(&draw(vec![]), "Vulkan renderer");
        click("Vulkan renderer", &mut draw);
        visible(&draw(vec![]), "Back to systems");
        click("Back to systems", &mut draw);
        visible(&draw(vec![]), "Vulkan renderer");
        assert!(!pane.detail_open);
        assert_eq!(editor.document, document);
    }

    #[test]
    fn compact_overview_keeps_the_selected_capability_accessible_without_editing() {
        let document = crate::game_templates::demo_document();
        let guard = fixture(&document);
        let mut editor = Editor::new(document.clone(), guard.path().join("project.json"));
        let ctx = egui::Context::default();
        super::super::editor_ui::configure(&ctx);
        let mut pane = OverviewPane::default();
        let mut draw = |events| {
            panel_frame(&ctx, [733., 467.], events, |ui| {
                editor.engine_overview_panel(ui, &mut pane)
            })
        };
        draw(vec![]);
        click("Selected capability", &mut draw);
        let text = draw(vec![]);
        assert!(
            text.iter()
                .any(|(label, pos)| label == "Summary" && pos.y < 467.)
        );
        assert!(text.iter().any(|(label, _)| label == "Installed"));
        assert_eq!(editor.document, document);
    }

    #[test]
    fn alternatives_world_selection_survives_save_and_reopen_in_a_compact_pane() {
        let mut document = demo_document(WorldKind::Objects);
        document.game = Some(module_engine_core::GameProject::empty());
        document.root.nodes.truncate(4);
        document.root.edges.truncate(3);
        document.custom_sources.clear();
        let fixture = fixture(&document);
        crate::engine_profiles::finish_template(
            &mut document,
            crate::engine_profiles::ProfileKind::Neutral,
            fixture.path(),
        )
        .unwrap();
        let path = fixture.path().join("project.json");
        crate::project::save(&path, &document).unwrap();
        let mut editor = Editor::new(document.clone(), path);
        assert!(editor.load(), "{}", editor.status);
        let ctx = egui::Context::default();
        let mut pane = OverviewPane::default();
        let mut draw = |editor: &mut Editor, events| {
            panel_frame(&ctx, [390., 360.], events, |ui| {
                editor.engine_overview_panel(ui, &mut pane)
            })
        };
        click("Alternatives", |events| draw(&mut editor, events));
        let records = inventory(&mut editor);
        let ecs = &record(&records, "world.ecs").metadata.label;
        click(&format!("Use {ecs}"), |events| draw(&mut editor, events));
        assert_eq!(
            editor.runtime.as_ref().unwrap().world_kind(),
            WorldKind::Ecs
        );
        assert_eq!(editor.document.root.edges, document.root.edges);
        assert_eq!(editor.document.module_versions, document.module_versions);
        assert!(editor.save() && editor.load(), "{}", editor.status);
        assert_eq!(
            editor.runtime.as_ref().unwrap().world_kind(),
            WorldKind::Ecs
        );
        assert!(
            module_engine_project::EngineProfile::from_document(&editor.document)
                .unwrap()
                .has_world_store_binding()
        );
        assert!(
            draw(&mut editor, vec![])
                .iter()
                .any(|(text, _)| text.starts_with("Current: world.ecs"))
        );
    }

    #[test]
    fn alternatives_follow_a_registered_viewport_alias() {
        let document = crate::host::gpu_document(
            WorldKind::Objects,
            module_engine_vulkan::RenderPath::Forward,
        );
        let fixture = fixture(&document);
        let mut editor = Editor::new(document, fixture.path().join("project.json"));
        let mut viewport = editor
            .registry
            .descriptor("viewport.output")
            .unwrap()
            .clone();
        viewport.id = "fixture.present-frame".into();
        editor.registry.register_module(viewport).unwrap();
        editor
            .document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "viewport")
            .unwrap()
            .module = "fixture.present-frame".into();
        let inventory = inventory(&mut editor);
        let ctx = egui::Context::default();
        let view = |editor: &mut Editor| {
            panel_frame(&ctx, [1000., 500.], vec![], |ui| {
                editor.overview_render_alternatives(ui, &inventory)
            })
        };
        assert!(
            view(&mut editor)
                .iter()
                .any(|(text, _)| text == "Current: render.vulkan · renderer")
        );
        assert!(
            super::super::registered_pass_renderer(&editor.document, &editor.registry).is_some()
        );
        let edge = editor
            .document
            .root
            .edges
            .iter_mut()
            .find(|edge| edge.to_node == "viewport")
            .unwrap();
        edge.from_node = "world".into();
        assert!(
            view(&mut editor)
                .iter()
                .any(|(text, _)| text == "No unique renderer is connected.")
        );
        assert!(
            super::super::registered_pass_renderer(&editor.document, &editor.registry).is_none()
        );
    }

    #[cfg(feature = "verification")]
    #[test]
    fn alternatives_open_the_real_pass_and_pose_controls_and_reopen_both_selections() {
        crate::requires_editor_vulkan!();
        use crate::post_effect_verification::{EFFECT, install_reference_pass};
        use module_engine_core::{
            AuthoredName, AuthoredObject, GameInput, GameProject, MESH_ANIMATION_KEY, WorldObject,
        };
        use serde_json::json;
        use std::fs;

        let mut document = crate::host::gpu_document(
            WorldKind::Objects,
            module_engine_vulkan::RenderPath::Forward,
        );
        install_reference_pass(&mut document).unwrap();
        let mut game = GameProject::empty();
        let mut object = AuthoredObject::new(WorldObject {
            id: 1,
            parent: None,
            transform: Default::default(),
            color: [255; 4],
        });
        object.name = AuthoredName::Text("Wave".into());
        let model = "assets/models/wave.gltf";
        object.components.insert("mesh".into(), json!({"path": model,
            (MESH_ANIMATION_KEY): {"solver": {"id": "animation.gltf", "version": 1}, "settings": {
                "animation.gltf": {"speed": 1.75},
                "animation.bone-sway": {"bone": "Right arm", "amplitude_degrees": 70.0}
            }}
        }));
        game.scenes.get_mut("empty").unwrap().objects.push(object);
        document.game = Some(game);
        let fixture = fixture(&document);
        let root = fixture.path();
        let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/modular-post-effect");
        fs::create_dir_all(root.join("assets/models")).unwrap();
        fs::copy(examples.join("wave.gltf"), root.join(model)).unwrap();
        for package in ["b/1.0.0", "b/2.0.0", "incompatible/1.0.0"] {
            let dir = root.join("assets/gpu/passes").join(package);
            fs::create_dir_all(&dir).unwrap();
            for name in ["pass.json", "effect.hlsl"] {
                fs::copy(
                    examples.join("passes").join(package).join(name),
                    dir.join(name),
                )
                .unwrap();
            }
        }
        crate::engine_profiles::finish_template(
            &mut document,
            crate::engine_profiles::ProfileKind::Neutral,
            root,
        )
        .unwrap();
        let path = root.join("project.json");
        crate::project::save(&path, &document).unwrap();
        let mut editor = Editor::new(document.clone(), path);
        assert!(editor.load(), "{}", editor.status);
        editor.workspace = WorkspaceKind::Engine;
        editor.playing = false;
        let ctx = egui::Context::default();
        let mut pane = OverviewPane::default();
        let mut draw = |editor: &mut Editor, events| {
            panel_frame(&ctx, [1200., 1300.], events, |ui| {
                editor.engine_overview_panel(ui, &mut pane)
            })
        };
        click("Alternatives", |events| draw(&mut editor, events));
        click("Open Hierarchy", |events| draw(&mut editor, events));
        editor.apply_overview_navigation();
        let ctx_hierarchy = egui::Context::default();
        let select_wave = |editor: &mut Editor| {
            click("Wave", |events| {
                panel_frame(&ctx_hierarchy, [720., 500.], events, |ui| {
                    editor.scene_hierarchy_panel(ui)
                })
            });
            assert_eq!(editor.scene_selection(), Some(("empty".into(), 1)));
        };
        select_wave(&mut editor);
        let text = draw(&mut editor, vec![]);
        for label in ["b 1.0.0", "b 2.0.0", "incompatible 1.0.0"] {
            assert!(text.iter().any(|(value, _)| value == label), "{label}");
        }
        assert!(
            text.iter().any(
                |(value, _)| value.starts_with("Unavailable: Input") && value.contains("color")
            )
        );
        let extension = editor
            .overview
            .pose
            .as_ref()
            .unwrap()
            .solvers()
            .find(|solver| solver.id == "animation.bone-sway")
            .unwrap();
        assert!(
            text.iter()
                .any(|(value, _)| value.contains(extension.id) && value.ends_with("Compatible")),
            "{text:?}"
        );

        click(&format!("Open pass {EFFECT}"), |events| {
            draw(&mut editor, events)
        });
        editor.apply_overview_navigation();
        let id = editor.active_window().unwrap();
        let mut memory = editor.engine_panes.remove(&id).unwrap();
        assert_eq!(memory.graph_canvas.selected.as_deref(), Some(EFFECT));
        assert_eq!(memory.graph_canvas.zoom, 1.);
        memory.swap(&mut editor);
        let graph = editor.graph().clone();
        let ctx_pass = egui::Context::default();
        for label in ["Inline HLSL", "b 1.0.0"] {
            click(label, |events| {
                panel_frame(&ctx_pass, [760., 800.], events, |ui| {
                    editor.node_inspector(ui)
                })
            });
        }
        assert_eq!(editor.graph().edges, graph.edges);
        let pass = editor
            .graph()
            .nodes
            .iter()
            .find(|node| node.id == EFFECT)
            .unwrap();
        assert_eq!(
            pass.params["gain"],
            graph
                .nodes
                .iter()
                .find(|node| node.id == EFFECT)
                .unwrap()
                .params["gain"]
        );
        assert_eq!(
            post_effect_packages::binding(pass).unwrap().version,
            "1.0.0",
            "{}",
            editor.status
        );
        let accepted = editor.document.clone();
        for label in ["b 1.0.0", "incompatible 1.0.0"] {
            click(label, |events| {
                panel_frame(&ctx_pass, [760., 800.], events, |ui| {
                    editor.node_inspector(ui)
                })
            });
        }
        assert!(editor.status.contains("Input 'color'"), "{}", editor.status);
        assert_eq!(editor.document, accepted);
        memory.swap(&mut editor);
        editor.engine_panes.insert(id, memory);

        click("Open Inspector → Animation", |events| {
            draw(&mut editor, events)
        });
        editor.apply_overview_navigation();
        assert!(
            editor
                .engine_layout
                .panes()
                .contains(&(editor.active_window().unwrap(), EditorType::Inspector))
        );
        let ctx_pose = egui::Context::default();
        let default = editor
            .overview
            .pose
            .as_ref()
            .unwrap()
            .default_solver()
            .unwrap();
        for label in ["Animation", default.label, extension.label] {
            click(label, |events| {
                panel_frame(&ctx_pose, [820., 1200.], events, |ui| {
                    editor.scene_inspector_panel(ui)
                })
            });
        }
        assert!(editor.save() && editor.load(), "{}", editor.status);
        let game = editor.document.game.as_ref().unwrap();
        let binding = &game.scenes["empty"].objects[0].components["mesh"][MESH_ANIMATION_KEY];
        assert_eq!(binding["solver"], extension.selection());
        assert_eq!(binding["settings"][default.id]["speed"], 1.75);
        select_wave(&mut editor);
        let text = draw(&mut editor, vec![]);
        assert!(
            text.iter()
                .any(|(value, _)| value.ends_with("Current: b 1.0.0"))
        );
        assert!(text.iter().any(|(value, _)| {
            value.ends_with(&format!("Current: {} ({})", extension.label, extension.id))
        }));
        let reopened_graph =
            super::super::registered_pass_renderer(&editor.document, &editor.registry)
                .unwrap()
                .subgraph
                .as_deref()
                .unwrap();
        assert_eq!(reopened_graph.edges, graph.edges);
        let reopened_pass = reopened_graph
            .nodes
            .iter()
            .find(|node| node.id == EFFECT)
            .unwrap();
        let source = reopened_pass.params["source_id"].as_str().unwrap();
        assert_eq!(
            editor.document.shader_sources[source],
            fs::read_to_string(root.join("assets/gpu/passes/b/1.0.0/effect.hlsl")).unwrap()
        );
        let distribution = editor.distribution.as_ref().unwrap();
        let compiler = distribution.compile_root().unwrap();
        let mut host = crate::game_host::new_at(
            editor.document.clone(),
            root,
            &distribution.package_root,
            Some(&compiler),
            WorldKind::Objects,
        )
        .unwrap();
        host.set_detailed_stats(true);
        let geometry = |host: &mut module_engine_host::GameHost| {
            let snapshot = host.author_snapshot().unwrap();
            super::super::animation_verification::geometry_digest(
                snapshot
                    .items
                    .iter()
                    .filter(|item| item.id == 1)
                    .map(|item| (&item.mesh, item.model)),
            )
            .unwrap()
        };
        let rest = geometry(&mut host);
        for _ in 0..3 {
            host.step(1. / 60., &GameInput::default()).unwrap();
        }
        let posed = geometry(&mut host);
        assert_ne!(posed, rest);
        let frame = host.render(192, 108).unwrap();
        assert!(frame.is_valid());
        assert_eq!(frame.stats.visible_objects, 1);
        println!(
            "Reopened B 1.0.0 and {}: {:?}, pose {rest} → {posed}",
            extension.id, host.device
        );
    }

    #[test]
    fn search_crosses_groups_and_hidden_selection_cannot_offer_actions() {
        let document = crate::game_templates::demo_document();
        let guard = fixture(&document);
        let mut editor = Editor::new(document.clone(), guard.path().join("project.json"));
        let inv = inventory(&mut editor);
        let audio = record(&inv, "game.audio");
        let ctx = egui::Context::default();
        let mut pane = OverviewPane {
            search: "game.audio".into(),
            ..Default::default()
        };
        let label = audio.metadata.label.clone();
        click(&label, |events| frame(&mut editor, &mut pane, &ctx, events));
        assert_eq!(pane.owner, CapabilityOwner::Gameplay);
        assert_eq!(pane.selected.as_ref().unwrap().id, "game.audio");
        let selected = pane.selected.clone();
        pane.search = "no-such-capability-472".into();
        for width in [480., 699., 700., 999., 1000.] {
            let text = panel_frame(&ctx, [width, 800.], vec![], |ui| {
                editor.engine_overview_panel(ui, &mut pane)
            });
            assert!(!text.iter().any(|(label, _)| label == "Prepare removal"
                || label == "Apply composition"
                || label.starts_with("Show Audio events /")));
            assert_eq!(pane.selected, selected);
        }
        click("Clear", |events| {
            frame(&mut editor, &mut pane, &ctx, events)
        });
        assert!(pane.search.is_empty());
        assert_eq!(pane.selected, selected);
        assert!(matches_search(record(&inv, "audio.wav"), "audio.playback"));
        assert!(matches_search(record(&inv, "audio.wav"), "audio.wav"));
        assert_eq!(editor.document, document);
        assert!(editor.overview_navigation.is_none());
    }

    #[test]
    fn compact_service_search_edits_the_target_and_returns_to_its_library_card() {
        use super::super::editor_workflow::workflow_tests::Fixture;
        let (fixture, mut editor) = Fixture::new(true);
        editor.workspace = WorkspaceKind::Engine;
        editor.game_workbench.set_deferred_preparation(true);
        let original = editor.document.clone();
        let bytes = std::fs::read(&fixture.path).unwrap();
        let inventory = inventory(&mut editor);
        let service = record(&inventory, "audio.wav");
        let module = record(&inventory, "game.audio");
        let ctx = egui::Context::default();
        super::super::editor_ui::configure(&ctx);
        let size = [480., 720.];
        let mut pane = OverviewPane {
            detail_open: true,
            ..Default::default()
        };
        let mut draw = |editor: &mut Editor, events| {
            panel_frame(&ctx, size, events, |ui| {
                editor.engine_overview_panel(ui, &mut pane)
            })
        };
        click("Search all groups", |events| draw(&mut editor, events));
        draw(
            &mut editor,
            vec![egui::Event::Text("audio.playback".into())],
        );
        click(&service.metadata.label, |events| draw(&mut editor, events));
        let card = draw(&mut editor, vec![]);
        assert!(
            card.iter()
                .any(|(label, _)| label == &format!("View {}", module.metadata.label))
        );
        assert!(!card.iter().any(|(label, _)| label == "Prepare removal"));
        let target = editor.execution_targets(&module.id)[0].0.clone();
        let point = card.iter().find(|(label, _)| label == &target).unwrap().1;
        assert!(point.x > 0. && point.x < size[0] && point.y > 0. && point.y < size[1]);
        click(&target, |events| draw(&mut editor, events));
        editor.apply_overview_navigation();
        assert_eq!(editor.document, original);
        let graph = |editor: &mut Editor, events| {
            panel_frame(&ctx, size, events, |ui| editor.game_systems_panel(ui))
        };
        click("Delete selected node", |events| graph(&mut editor, events));
        assert!(editor.game_workbench.has_graph_draft());
        assert_eq!(editor.document, original);
        click("Apply graph draft", |events| graph(&mut editor, events));
        assert!(
            editor.game_workbench.preparing_graph(),
            "{:?}",
            editor.game_workbench.error
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while editor.game_workbench.preparing_graph() {
            editor.poll_graph_apply().unwrap();
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(editor.execution_targets(&module.id).is_empty());
        click("Back to Engine Overview", |events| {
            graph(&mut editor, events)
        });
        editor.apply_overview_navigation();
        let id = editor.active_window().unwrap();
        let mut returned = editor.engine_panes[&id].overview.clone();
        assert!(returned.detail_open && returned.search.is_empty());
        assert_eq!(returned.selected.as_ref().unwrap().id, module.id);
        let mut card = |editor: &mut Editor, events| {
            panel_frame(&ctx, size, events, |ui| {
                editor.engine_overview_panel(ui, &mut returned)
            })
        };
        click("Prepare removal", |events| card(&mut editor, events));
        let prepared = card(&mut editor, vec![]);
        assert!(!prepared.iter().any(|(label, _)| label == "Prepare removal"));
        click("Apply composition", |events| card(&mut editor, events));
        assert!(
            !module_engine_project::EngineProfile::from_document(&editor.document)
                .unwrap()
                .blueprint
                .available_modules
                .contains(&module.id)
        );
        assert_eq!(std::fs::read(&fixture.path).unwrap(), bytes);
        editor.undo();
        editor.undo();
        assert_eq!(editor.document, original);
    }

    #[test]
    fn audio_service_explains_the_request_and_navigates_to_the_exact_node() {
        let document = crate::game_templates::demo_document();
        let guard = fixture(&document);
        let mut editor = Editor::new(document.clone(), guard.path().join("project.json"));
        editor.workspace = WorkspaceKind::Engine;
        let inv = inventory(&mut editor);
        let service = record(&inv, "audio.wav");
        let ctx = egui::Context::default();
        let text = panel_frame(&ctx, [640., 960.], vec![], |ui| {
            editor.overview_detail(ui, service)
        });
        assert!(
            text.iter()
                .any(|(label, _)| label.contains("ARPG requests playback only"))
        );
        assert!(!text.iter().any(|(label, _)| label == "Prepare removal"
            || label == "Edit service request in Gameplay Systems"));
        let label = editor.execution_targets("game.audio")[0].0.clone();
        click(&label, |events| {
            panel_frame(&ctx, [640., 960.], events, |ui| {
                editor.overview_detail(ui, service)
            })
        });
        let target = editor.overview_navigation.clone().unwrap();
        assert!(
            matches!(&target, OverviewTarget::ExecutionNode { module, .. } if module == "game.audio")
        );
        assert!(editor.overview_target_valid(&target).is_ok());
        editor.apply_overview_navigation();
        assert!(
            editor
                .engine_layout
                .panes()
                .iter()
                .any(|(_, kind)| *kind == EditorType::GameSystems)
        );
        assert_eq!(editor.document, document);
        assert!(!editor.dirty);
        // Reusing the same local ID for another module must invalidate the link.
        let OverviewTarget::ExecutionNode { node, .. } = &target else {
            unreachable!()
        };
        editor
            .document
            .game
            .as_mut()
            .unwrap()
            .execution
            .stages
            .iter_mut()
            .flat_map(|stage| &mut stage.nodes)
            .find(|item| item.id == *node)
            .unwrap()
            .module = "game.input".into();
        assert!(editor.overview_target_valid(&target).is_err());
    }

    #[test]
    fn scheduled_module_lists_multiple_exact_nodes_and_distinguishes_no_placement() {
        let document = crate::game_templates::demo_document();
        let guard = fixture(&document);
        let mut editor = Editor::new(document, guard.path().join("project.json"));
        let inv = inventory(&mut editor);
        let audio = record(&inv, "game.audio");
        let stage = editor
            .document
            .game
            .as_mut()
            .unwrap()
            .execution
            .stages
            .iter_mut()
            .find(|stage| stage.nodes.iter().any(|node| node.module == "game.audio"))
            .unwrap();
        let mut second = stage
            .nodes
            .iter()
            .find(|node| node.module == "game.audio")
            .unwrap()
            .clone();
        second.id = "second-audio-node".into();
        stage.nodes.push(second);
        let ctx = egui::Context::default();
        let text = panel_frame(&ctx, [640., 1100.], vec![], |ui| {
            editor.overview_detail(ui, audio)
        });
        assert!(
            text.iter()
                .any(|(label, _)| label == "Choose the exact node to inspect")
        );
        let targets = editor.execution_targets("game.audio");
        assert_eq!(targets.len(), 2);
        assert_ne!(targets[0].1, targets[1].1);
        for stage in &mut editor.document.game.as_mut().unwrap().execution.stages {
            stage.nodes.retain(|node| node.module != "game.audio");
        }
        let text = panel_frame(&ctx, [640., 1100.], vec![], |ui| {
            editor.overview_detail(ui, audio)
        });
        assert!(
            text.iter()
                .any(|(label, _)| label == "Open Gameplay Systems (no placed node)")
        );
        assert!(editor.execution_targets("game.audio").is_empty());
        assert!(
            targets
                .iter()
                .all(|(_, target)| editor.overview_target_valid(target).is_err())
        );
    }

    #[test]
    fn fresh_engine_starts_at_overview_without_rewriting_saved_layouts() {
        let document = demo_document(WorldKind::Objects);
        let fixture = fixture(&document);
        let path = fixture.path().join("layout.json");
        let (fresh, _) = panes::load(&path, WorkspaceKind::Engine, &document).unwrap();
        assert_eq!(fresh.panes(), vec![(1, EditorType::EngineOverview)]);
        let mut saved = DockLayout::single(EditorType::ModuleGraph);
        let second = saved.split(1, Axis::Horizontal).unwrap();
        saved.choose(second, EditorType::Diagnostics);
        let mut memories =
            std::collections::BTreeMap::from([(1, PaneMemory::new(Default::default(), &document))]);
        memories.get_mut(&1).unwrap().graph_canvas.zoom = 1.2;
        panes::save(&path, &saved, &mut memories, &document).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let (loaded, panes) = panes::load(&path, WorkspaceKind::Engine, &document).unwrap();
        assert_eq!(loaded, saved);
        assert_eq!(panes[&1].graph_canvas.zoom, 1.2);
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert!(
            super::super::EditorDescriptor::builtins(true)
                .iter()
                .any(|e| e.editor == EditorType::EngineOverview)
        );
        assert!(
            !super::super::EditorDescriptor::builtins(false)
                .iter()
                .any(|e| e.editor == EditorType::EngineOverview)
        );
    }

    #[test]
    fn saved_pins_track_composition_save_refusal_and_undo_in_a_compact_pane() {
        use super::super::editor_workflow::workflow_tests::{Fixture, save_fixture};
        let (fixture, mut editor) = Fixture::new(true);
        let ctx = egui::Context::default();
        let mut pane = OverviewPane::default();
        let mut draw = |editor: &mut Editor, events| {
            panel_frame(&ctx, [390., 780.], events, |ui| {
                editor.engine_overview_panel(ui, &mut pane)
            })
        };
        let original = editor.document.clone();
        let bytes = std::fs::read(&fixture.path).unwrap();
        let history = editor.history.current_id();
        click("Saved pins", |events| draw(&mut editor, events));
        let text = draw(&mut editor, vec![]);
        assert!(text.iter().any(|(label, _)| label == "Recorded pins match"));
        assert_eq!(editor.document, original);
        assert_eq!(editor.history.current_id(), history);
        assert!(!editor.has_unsaved_work());

        editor.prepare_composition("game.motion", false).unwrap();
        assert!(
            draw(&mut editor, vec![])
                .iter()
                .any(|(t, _)| t == "Recorded pins match")
        );
        editor.apply_composition().unwrap();
        let applied = editor.document.clone();
        assert_eq!(applied.module_versions, original.module_versions);
        assert_ne!(applied.engine_lock, original.engine_lock);
        let text = draw(&mut editor, vec![]);
        for label in [
            "Unsaved pin changes",
            "Engine · Profile",
            "Engine · Lock fingerprint",
        ] {
            assert!(text.iter().any(|(t, _)| t == label), "missing {label}");
        }
        for doc in [&original, &applied] {
            let identity = &doc.engine_lock.as_ref().unwrap().profile;
            assert!(text.iter().any(|(t, _)| t.contains(&identity.fingerprint)));
        }
        assert_eq!(std::fs::read(&fixture.path).unwrap(), bytes);

        // Force a conflicting disk generation on this disposable fixture.
        let mut external = bytes.clone();
        external.push(b' ');
        std::fs::write(&fixture.path, &external).unwrap();
        assert!(!save_fixture(&mut editor));
        assert_eq!(std::fs::read(&fixture.path).unwrap(), external);
        assert_eq!(editor.saved_configuration().unwrap(), Some(&original));
        assert!(
            draw(&mut editor, vec![])
                .iter()
                .any(|(t, _)| t == "Unsaved pin changes")
        );
        std::fs::write(&fixture.path, &bytes).unwrap();
        assert!(save_fixture(&mut editor), "{}", editor.status);
        assert!(
            draw(&mut editor, vec![])
                .iter()
                .any(|(t, _)| t == "Recorded pins match")
        );
        editor.undo();
        assert_eq!(editor.document, original);
        assert_eq!(editor.saved_configuration().unwrap(), Some(&applied));
        assert!(
            draw(&mut editor, vec![])
                .iter()
                .any(|(t, _)| t == "Unsaved pin changes")
        );
        editor.redo();
        assert!(
            draw(&mut editor, vec![])
                .iter()
                .any(|(t, _)| t == "Recorded pins match")
        );
    }

    #[test]
    fn saved_pins_do_not_invent_a_previous_file_or_treat_missing_evidence_as_equal() {
        let document = demo_document(WorldKind::Objects);
        let fixture = fixture(&document);
        let path = fixture.path().join("never-saved.json");
        let mut editor = Editor::new(document, path.clone());
        let ctx = egui::Context::default();
        let mut pane = OverviewPane {
            section: Section::Pins,
            ..Default::default()
        };
        let text = frame(&mut editor, &mut pane, &ctx, vec![]);
        assert!(
            text.iter()
                .any(|(t, _)| t == "This project has no saved version.")
        );
        editor.source_files = Err("Invalid source generation".into());
        let text = frame(&mut editor, &mut pane, &ctx, vec![]);
        assert!(
            text.iter()
                .any(|(t, _)| t.contains("Invalid source generation"))
        );
        assert!(!text.iter().any(|(t, _)| t == "Recorded pins match"));
        assert!(!path.exists());
    }

    #[test]
    fn opening_alternatives_keeps_the_existing_layout_format() {
        let old = serde_json::json!({"selected":null, "search":"pose", "owner":"engine", "detail_open": true});
        let mut pane: OverviewPane = serde_json::from_value(old.clone()).unwrap();
        assert!(pane.section == Section::Capabilities);
        for section in [Section::Alternatives, Section::Pins] {
            pane.section = section;
            assert_eq!(serde_json::to_value(&pane).unwrap(), old);
        }
    }

    #[test]
    fn primary_action_has_a_distinct_inset_only_while_focused() {
        let ctx = egui::Context::default();
        super::super::editor_ui::configure(&ctx);
        let mut id = egui::Id::NULL;
        for focused in [false, true, false] {
            let mut inset = egui::Rect::NOTHING;
            let output = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    let action = overview_button(ui, "Apply composition", true, true);
                    id = action.id;
                    inset = action.rect.shrink(2.);
                },
            );
            let marked = output.shapes.iter().any(|s| {
                matches!(&s.shape, egui::Shape::Rect(shape)
                    if shape.rect == inset
                    && shape.stroke == egui::Stroke::new(2., super::super::editor_ui::ON_ACCENT)
                    && shape.stroke_kind == egui::StrokeKind::Inside)
            });
            output.drop_without_applying_deltas();
            assert_eq!(marked, focused);
            ctx.memory_mut(|memory| {
                if focused {
                    memory.surrender_focus(id);
                } else {
                    memory.request_focus(id);
                }
            });
        }
    }

    #[test]
    fn debounced_inventory_explicitly_marks_previous_authored_evidence_until_refresh() {
        let document = module_engine_core::demo_document(module_engine_core::WorldKind::Objects);
        let fixture = fixture(&document);
        let mut editor = Editor::new(document.clone(), fixture.path().join("project.json"));
        editor.last_tick = 5.;
        inventory(&mut editor);
        editor.overview.invalidate(5.);
        let ctx = egui::Context::default();
        let mut pane = OverviewPane::default();
        let text = frame(&mut editor, &mut pane, &ctx, vec![]);
        assert!(
            text.iter()
                .any(|(t, _)| t.starts_with("Updating authored state…"))
        );
        editor.last_tick = 5.2;
        let text = frame(&mut editor, &mut pane, &ctx, vec![]);
        assert!(
            !text
                .iter()
                .any(|(t, _)| t.starts_with("Updating authored state…"))
        );
        assert!(editor.overview.invalidated_at.is_none());
        assert_visible_fact(&text, "Authored participation", "Yes");
        assert!(text.iter().any(|(t, _)| t == "Runtime unverified"));
        assert_eq!(editor.document, document);
    }

    #[test]
    fn wide_overview_keeps_navigation_and_project_choices_visible_together() {
        let document = crate::host::gpu_document(
            WorldKind::Objects,
            module_engine_vulkan::RenderPath::Forward,
        );
        let fixture = fixture(&document);
        let mut editor = Editor::new(document.clone(), fixture.path().join("project.json"));
        editor.workspace = WorkspaceKind::Engine;
        let ctx = egui::Context::default();
        let mut pane = OverviewPane::default();
        crate::app::editor_ui::configure(&ctx);
        let mut draw = |events| {
            let frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1550., 832.),
                    )),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| editor.engine_overview_panel(ui, &mut pane),
            );
            let islands: Vec<_> = frame
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Rect(r)
                        if r.fill == crate::app::editor_ui::PANEL
                            && r.corner_radius
                                == egui::CornerRadius::same(
                                    crate::app::editor_ui::ISLAND_RADIUS,
                                )
                            && r.rect.height() > 500. =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(islands.len(), 2);
            assert_eq!(
                islands[1].left() - islands[0].right(),
                crate::app::editor_ui::ISLAND_GAP
            );
            assert_eq!(islands[0].top(), islands[1].top());
            assert_eq!(islands[0].bottom(), islands[1].bottom());
            let visible = frame
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text)
                        if !text.galley.elided
                            && shape.clip_rect.contains_rect(text.visual_bounding_rect()) =>
                    {
                        Some((
                            text.galley.text().to_owned(),
                            text.pos + text.galley.size() * 0.5,
                        ))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            frame.drop_without_applying_deltas();
            visible
        };
        draw(vec![]);
        let text = draw(vec![]);
        let find = |label: &str| {
            text.iter()
                .find(|(value, _)| value == label)
                .unwrap_or_else(|| panic!("Missing {label}"))
                .1
        };
        let group = find("Technical systems");
        let summary = find("Summary");
        let choices = find("Project choices");
        assert!(find("Node").x - find("Pass").x > 480.);
        assert!(group.x < summary.x && group.x < choices.x);
        assert!(summary.y < choices.y && choices.y < 832.);
        click("Working configuration", &mut draw);
        draw(vec![]);
        assert!(
            draw(vec![])
                .iter()
                .any(|(text, _)| text.starts_with("Configuration basis"))
        );
        assert_eq!(editor.document, document);
    }

    #[test]
    fn render_graph_starts_at_body_size_and_gives_unused_inspector_space_back() {
        let document = crate::host::gpu_document(
            WorldKind::Objects,
            module_engine_vulkan::RenderPath::Forward,
        );
        let fixture = fixture(&document);
        let mut editor = Editor::new(document.clone(), fixture.path().join("project.json"));
        editor.workspace = WorkspaceKind::Engine;
        editor.authoring_intent = true;
        editor.engine_actions(vec![crate::canvas::CanvasAction::Open("renderer".into())]);
        let ctx = egui::Context::default();
        super::super::editor_ui::configure(&ctx);
        let draw = |editor: &mut Editor, events| {
            panel_frame(&ctx, [1000., 520.], events, |ui| {
                editor.module_graph_area(ui)
            })
        };
        let labels = draw(&mut editor, vec![]);
        assert!(labels.iter().any(|(label, _)| label == "100%"));
        assert_eq!(editor.graph_canvas.layout.rect.unwrap().width(), 1000.);
        let header = editor.graph_canvas.layout.headers["ao"];
        let pos = header.center();
        assert!(editor.graph_canvas.layout.rect.unwrap().contains(pos));
        for pressed in [true, false] {
            draw(
                &mut editor,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        let labels = draw(&mut editor, vec![]);
        assert!(labels.iter().any(|(label, _)| label == "Selected node"));
        let area = editor.graph_canvas.layout.rect.unwrap();
        assert!(area.width() < 1000.);
        assert!(
            area.shrink(6.)
                .contains_rect(editor.graph_canvas.layout.headers["ao"])
        );
        assert_eq!(editor.graph_canvas.zoom, 1.);
        editor.graph_canvas.select_only(None);
        editor.graph_canvas.zoom = 0.48;
        let pan = editor.graph_canvas.pan;
        draw(&mut editor, vec![]);
        assert_eq!(editor.graph_canvas.layout.rect.unwrap().width(), 1000.);
        assert_eq!(editor.graph_canvas.zoom, 0.48);
        assert_eq!(editor.graph_canvas.pan, pan);
        assert_eq!(editor.document, document);
        assert!(!editor.dirty);
    }

    #[test]
    fn renderer_is_explained_and_real_egui_click_opens_and_reuses_its_inner_graph() {
        let document = crate::host::gpu_document(
            WorldKind::Objects,
            module_engine_vulkan::RenderPath::Forward,
        );
        let fixture = fixture(&document);
        let mut editor = Editor::new(document.clone(), fixture.path().join("project.json"));
        editor.workspace = WorkspaceKind::Engine;
        let ctx = egui::Context::default();
        // Inspect the expanded body, not the first few clipped frames of its animation.
        ctx.all_styles_mut(|style| style.animation_time = 0.);
        let mut pane = OverviewPane::default();
        let text = frame(&mut editor, &mut pane, &ctx, vec![]);
        assert_eq!(pane.selected.as_ref().unwrap().id, "render.vulkan");
        assert!(text.iter().any(|(text, _)| text == "Working configuration"));
        assert!(
            text.iter()
                .any(|(text, _)| text.contains("Full · checked sources"))
        );
        assert_visible_fact(&text, "Installed", "Yes");
        assert_visible_fact(&text, "Allowed in project", "Yes");
        assert_visible_fact(&text, "Authored participation", "Yes");
        assert!(
            !text
                .iter()
                .any(|(text, _)| text.starts_with("Implementation:"))
        );
        click("Technical details and evidence", |events| {
            frame(&mut editor, &mut pane, &ctx, events)
        });
        let text = frame(&mut editor, &mut pane, &ctx, vec![]);
        assert!(
            text.iter()
                .any(|(text, _)| text.contains("module-engine-vulkan"))
        );
        assert!(
            text.iter()
                .any(|(text, _)| text.contains(owner_label(CapabilityOwner::Engine)))
        );
        assert!(
            text.iter()
                .any(|(text, _)| text == "Evidence (not runtime readiness)")
        );
        let label = "Open render graph: Root / renderer";
        let pos = text
            .iter()
            .find(|(text, _)| text == label)
            .expect("Renderer's real graph action is visible")
            .1;
        for pressed in [true, false] {
            frame(
                &mut editor,
                &mut pane,
                &ctx,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert!(editor.overview_navigation.is_some());
        editor.apply_overview_navigation();
        let target = editor.active_window().unwrap();
        assert_eq!(
            editor.engine_panes[&target].snapshot.graph_scope,
            vec!["renderer"]
        );
        assert_eq!(editor.engine_panes[&target].graph_canvas.zoom, 1.);
        let areas = editor.engine_layout.clone();
        editor.overview_navigation = Some(OverviewTarget::Graph {
            scope: vec!["renderer".into()],
            node: None,
        });
        editor.apply_overview_navigation();
        assert_eq!(editor.active_window(), Some(target));
        assert_eq!(editor.engine_layout, areas);
        assert_eq!(editor.document, document);
        assert!(!editor.dirty);
    }

    #[test]
    fn nested_instances_and_source_targets_keep_exact_scope_and_reject_missing_targets() {
        let mut document = crate::host::gpu_document(
            WorldKind::Objects,
            module_engine_vulkan::RenderPath::Forward,
        );
        let mut other = document
            .root
            .nodes
            .iter()
            .find(|n| n.id == "renderer")
            .unwrap()
            .clone();
        other.id = "alternate".into();
        document.root.nodes.push(other);
        let fixture = fixture(&document);
        let mut editor = Editor::new(document.clone(), fixture.path().join("project.json"));
        editor.workspace = WorkspaceKind::Engine;
        let inv = inventory(&mut editor);
        let (actions, _) = editor.overview_actions(record(&inv, "gpu.fxaa"));
        let (scope, node) = actions
            .iter()
            .find_map(|(_, t)| match t {
                OverviewTarget::Graph {
                    scope,
                    node: Some(node),
                } if scope == &["alternate"] => Some((scope.clone(), node.clone())),
                _ => None,
            })
            .unwrap();
        editor.overview_navigation = Some(OverviewTarget::Graph {
            scope: scope.clone(),
            node: Some(node.clone()),
        });
        editor.apply_overview_navigation();
        let id = editor.active_window().unwrap();
        assert_eq!(editor.engine_panes[&id].snapshot.graph_scope, scope);
        assert_eq!(editor.engine_panes[&id].graph_canvas.selected, Some(node));
        let layout = editor.engine_layout.clone();
        editor.overview_navigation = Some(OverviewTarget::Graph {
            scope: vec!["deleted".into()],
            node: None,
        });
        editor.apply_overview_navigation();
        assert!(editor.status.contains("no longer exists"));
        assert_eq!(editor.engine_layout, layout);
        assert_eq!(editor.document, document);

        editor.reveal_editor(EditorType::RustCustom);
        let rust_id = editor.active_window().unwrap();
        let memory = editor
            .engine_panes
            .entry(rust_id)
            .or_insert_with(|| PaneMemory::new(Default::default(), &editor.document));
        memory.current_source = "previous-source".into();
        memory.code_canvas.selected = Some("previous-node".into());
        memory.code_canvas.pending = Some(("previous-node".into(), "output".into()));
        memory
            .code_positions
            .insert("previous-node".into(), [7., 8.]);
        editor.overview_navigation = Some(OverviewTarget::Rust("speed".into()));
        editor.apply_overview_navigation();
        assert_eq!(editor.engine_panes[&rust_id].code_canvas.selected, None);
        assert_eq!(editor.engine_panes[&rust_id].code_canvas.pending, None);
        assert!(editor.engine_panes[&rust_id].code_positions.is_empty());
        editor
            .engine_panes
            .get_mut(&rust_id)
            .unwrap()
            .code_canvas
            .selected = Some("keep-current-selection".into());
        editor.overview_navigation = Some(OverviewTarget::Rust("speed".into()));
        editor.apply_overview_navigation();
        assert_eq!(
            editor.engine_panes[&rust_id]
                .code_canvas
                .selected
                .as_deref(),
            Some("keep-current-selection")
        );
        assert_eq!(
            editor.engine_panes[&editor.active_window().unwrap()].current_source,
            "speed"
        );
        assert!(
            editor
                .overview_target_valid(&OverviewTarget::Hlsl("missing".into()))
                .is_err()
        );
        editor
            .document
            .shader_sources
            .insert("owned".into(), "// authored text".into());
        editor.overview_navigation = Some(OverviewTarget::Hlsl("owned".into()));
        editor.apply_overview_navigation();
        assert_eq!(
            editor.engine_panes[&editor.active_window().unwrap()].current_shader,
            "owned"
        );
    }

    #[test]
    fn inspection_is_cached_and_edits_history_and_project_adoption_refresh_participation() {
        let document = demo_document(WorldKind::Objects);
        let fixture = fixture(&document);
        let path = fixture.path().join("project.json");
        let mut editor = Editor::new(document.clone(), path.clone());
        let initial = inventory(&mut editor);
        assert_eq!(
            record(&initial, "world.objects").participation.value,
            Some(true)
        );
        assert_eq!(
            record(&initial, "world.ecs").participation.value,
            Some(false)
        );
        assert_eq!(editor.document, document);
        assert!(!path.exists());
        assert!(!fixture.path().join(".user/editor-play-state").exists());
        assert!(!editor.overview.needs_refresh(100.));
        editor
            .document
            .root
            .nodes
            .iter_mut()
            .find(|n| n.id == "world")
            .unwrap()
            .module = "world.ecs".into();
        editor.changed(false);
        assert!(!editor.overview.needs_refresh(0.05));
        assert!(editor.overview.needs_refresh(0.2));
        let edited = inventory(&mut editor);
        assert!(!Arc::ptr_eq(&initial, &edited));
        assert_eq!(record(&edited, "world.ecs").participation.value, Some(true));
        editor.restore_saved_version(&document).unwrap();
        assert!(editor.overview.invalidated_at.is_some());
        assert_eq!(
            record(&inventory(&mut editor), "world.objects")
                .participation
                .value,
            Some(true)
        );

        let g1 = crate::game_templates::g1_document();
        crate::distribution::write_full_manifest(fixture.path(), &g1).unwrap();
        std::fs::write(&path, serde_json::to_vec(&g1).unwrap()).unwrap();
        editor.overview_navigation = Some(OverviewTarget::Rust("speed".into()));
        assert!(editor.load(), "{}", editor.status);
        assert!(editor.overview_navigation.is_none());
        let inv = inventory(&mut editor);
        assert_eq!(
            record(&inv, "g1.rules").metadata.owner,
            CapabilityOwner::Project
        );
        assert_eq!(record(&inv, "g1.rules").participation.value, Some(true));
        assert_eq!(
            record(&inv, "game.combat").metadata.owner,
            CapabilityOwner::Gameplay
        );
        assert_eq!(record(&inv, "game.combat").participation.value, Some(false));
        assert_eq!(record(&inv, "editor.panel.110").available.value, Some(true));
        assert_eq!(editor.document, g1);
    }

    #[test]
    fn team_missing_sources_json_drafts_and_absent_optional_targets_do_not_gain_permissions() {
        let document = demo_document(WorldKind::Objects);
        let fixture = fixture(&document);
        let mut editor = Editor::new(document.clone(), fixture.path().join("project.json"));
        let inv = inventory(&mut editor);
        let (_, notes) = editor.overview_actions(record(&inv, "gpu.ssao"));
        assert!(notes.iter().any(|s| s.contains("No connected Vulkan")));
        let graph = OverviewTarget::Graph {
            scope: vec![],
            node: None,
        };
        editor.json_dirty = true;
        assert!(
            editor
                .overview_target_valid(&graph)
                .unwrap_err()
                .contains("draft")
        );
        editor.json_dirty = false;
        editor.distribution.as_mut().unwrap().profile =
            crate::distribution::DistributionProfile::Team;
        editor.overview_navigation = Some(graph.clone());
        let before = editor.engine_layout.clone();
        editor.apply_overview_navigation();
        assert_eq!(editor.engine_layout, before);
        assert!(
            editor
                .overview_target_valid(&OverviewTarget::Window(EditorType::EngineOverview))
                .is_err()
        );
        editor.distribution.as_mut().unwrap().profile =
            crate::distribution::DistributionProfile::Full;
        editor
            .distribution
            .as_mut()
            .unwrap()
            .source_status
            .available = false;
        assert!(editor.overview_target_valid(&graph).is_err());
        assert_eq!(editor.document, document);
    }

    #[test]
    fn unknown_evidence_and_metadata_are_shown_without_a_fake_active_or_ready_state() {
        let mut document = demo_document(WorldKind::Objects);
        document.engine_profile = None;
        document
            .engine
            .enabled_modules
            .insert("external.no-description".into());
        document.root.nodes.push(make_node(
            "unknown",
            "external.no-description",
            "Opaque",
            [0., 0.],
            serde_json::Value::Null,
        ));
        let fixture = fixture(&demo_document(WorldKind::Objects));
        // Begin with a normally validated installation; inspect a subsequent
        // invalid author candidate without pretending it passed source checks.
        let mut editor = Editor::new(
            demo_document(WorldKind::Objects),
            fixture.path().join("project.json"),
        );
        editor.document = document.clone();
        let inv = inventory(&mut editor);
        let unknown = record(&inv, "external.no-description");
        assert_eq!(unknown.metadata.owner, CapabilityOwner::Unknown);
        assert_eq!(unknown.available.value, Some(false));
        let unproven = record(&inv, "world.objects");
        assert_eq!(unproven.available.value, None);
        assert_eq!(fact_label(&unproven.available), "Unknown");
        assert_eq!(editor.document, document);
        assert!(!inv.diagnostics.is_empty());
    }

    #[test]
    fn actual_dock_frame_keeps_graph_and_rust_navigation_after_later_pane_swaps() {
        let mut document = crate::host::gpu_document(
            WorldKind::Objects,
            module_engine_vulkan::RenderPath::Forward,
        );
        let mut other = document
            .root
            .nodes
            .iter()
            .find(|n| n.id == "renderer")
            .unwrap()
            .clone();
        other.id = "alternate".into();
        document.root.nodes.push(other);
        document
            .custom_sources
            .insert("other".into(), "fn other() -> f64 { 1.0 }".into());
        let fixture = fixture(&document);
        let mut editor = Editor::new(document.clone(), fixture.path().join("project.json"));
        editor.playing = false;
        editor.workspace = WorkspaceKind::Engine;
        editor.engine_layout = DockLayout::single(EditorType::EngineOverview);
        let later = editor.engine_layout.split(1, Axis::Horizontal).unwrap();
        editor.engine_layout.choose(later, EditorType::ModuleGraph);
        let mut memory = PaneMemory::new(Default::default(), &document);
        memory.snapshot.graph_scope = vec!["alternate".into()];
        memory.rebind_scope(&document);
        editor.engine_panes.insert(later, memory);
        let ctx = egui::Context::default();
        let mut time = 1.0;
        let mut frame = |editor: &mut Editor, events: Vec<egui::Event>| {
            time += 0.04;
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(2400., 1500.),
                    )),
                    time: Some(time),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| editor.draw(ui),
            );
            let text: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some((
                        text.galley.text().to_owned(),
                        text.pos + text.galley.size() * 0.5,
                    )),
                    _ => None,
                })
                .collect();
            output.drop_without_applying_deltas();
            text
        };
        let text = frame(&mut editor, vec![]);
        let pos = text
            .iter()
            .find(|(t, _)| t == "Open render graph: Root / renderer")
            .unwrap()
            .1;
        for pressed in [true, false] {
            frame(
                &mut editor,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert_eq!(editor.active_window(), Some(later));
        assert_eq!(
            editor.engine_panes[&later].snapshot.graph_scope,
            vec!["renderer"]
        );
        frame(&mut editor, vec![]);
        assert_eq!(
            editor.engine_panes[&later].snapshot.graph_scope,
            vec!["renderer"]
        );
        // The same real dock path must replace a reused source pane's old source.
        editor.engine_layout.choose(later, EditorType::RustCustom);
        editor.engine_panes.get_mut(&later).unwrap().current_source = "other".into();
        editor.engine_panes.get_mut(&1).unwrap().overview.selected = Some(CapabilityKey {
            id: "custom.rust".into(),
            kind: CapabilityKind::SourceContract,
        });
        let text = frame(&mut editor, vec![]);
        let pos = text
            .iter()
            .find(|(t, _)| t == "Edit Rust: speed")
            .unwrap()
            .1;
        for pressed in [true, false] {
            frame(
                &mut editor,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        frame(&mut editor, vec![]);
        assert_eq!(editor.engine_panes[&later].current_source, "speed");
        assert_eq!(editor.engine_layout.panes().len(), 2);
        assert_eq!(editor.document, document);
        assert!(!editor.dirty);
    }
}
