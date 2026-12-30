//! Source-installed authoring callbacks. The application owns validation and IO.
use module_engine_core::{GraphDocument, ModuleRegistry, ModuleToolContext, ModuleToolResponse};
use std::collections::BTreeMap;

/// A trusted source owner may prove that one exact executable source does not
/// read files, including through its SDK calls. False or no unique owner keeps
/// the conservative asset-library export. This is not Rust source analysis.
pub type AssetFreeSourceProof = fn(&GraphDocument, &str) -> bool;

pub type ToolCallback = fn(
    &mut egui::Ui,
    &GraphDocument,
    &ModuleRegistry,
    &ModuleToolContext,
) -> Result<ModuleToolResponse, String>;

/// Returns the name within the module panel namespace for a valid ID.
pub fn module_panel_name(id: &str) -> Option<&str> {
    let name = id.strip_prefix("module.")?;
    name.split('.')
        .all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
        .then_some(name)
}

pub struct ToolContribution {
    pub pane_id: &'static str,
    pub owner: &'static str,
    pub label: &'static str,
    pub package: &'static str,
    pub engine_only: bool,
    pub description: &'static str,
    pub draw: ToolCallback,
}

#[derive(Clone, Copy)]
pub enum TemplateResources {
    CurrentProject,
    Package,
    Example(&'static str),
}

pub struct ProjectTemplateContribution {
    pub id: &'static str,
    pub owner: &'static str,
    pub label: &'static str,
    pub menu_label: &'static str,
    pub engine_profile: EngineProfileContribution,
    pub resources: TemplateResources,
    pub populate: fn(GraphDocument) -> GraphDocument,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineProfileContribution {
    pub id: &'static str,
    pub label: &'static str,
    pub source_feature: &'static str,
}

/// An installed authoring hint for one real contribution → service edge.
/// It neither creates a service request nor determines project participation.
pub struct ServiceRequestSite {
    pub contribution: &'static str,
    pub service: &'static str,
    pub module: &'static str,
    pub explanation: &'static str,
}

#[derive(Default)]
pub struct AuthoringRegistry {
    request_sites: Vec<ServiceRequestSite>,
    templates: Vec<ProjectTemplateContribution>,
    tools: BTreeMap<&'static str, ToolContribution>,
    asset_free_sources: BTreeMap<&'static str, AssetFreeSourceProof>,
}

impl AuthoringRegistry {
    pub fn register_request_site(&mut self, site: ServiceRequestSite) -> Result<(), String> {
        if [
            site.contribution,
            site.service,
            site.module,
            site.explanation,
        ]
        .iter()
        .any(|text| text.trim().is_empty() || text.chars().any(char::is_control))
            || self
                .request_sites
                .iter()
                .any(|old| old.contribution == site.contribution && old.service == site.service)
        {
            return Err(format!(
                "Invalid or duplicate request site for '{}' and '{}'",
                site.contribution, site.service
            ));
        }
        self.request_sites.push(site);
        Ok(())
    }

    pub fn request_sites(&self) -> &[ServiceRequestSite] {
        &self.request_sites
    }

    pub fn register_asset_free_source(
        &mut self,
        owner: &'static str,
        proof: AssetFreeSourceProof,
    ) -> Result<(), String> {
        if owner.trim().is_empty()
            || owner.chars().any(char::is_control)
            || self.asset_free_sources.contains_key(owner)
        {
            return Err(format!(
                "Invalid or duplicate asset-free source owner '{owner}'"
            ));
        }
        self.asset_free_sources.insert(owner, proof);
        Ok(())
    }

    /// Only installed owner declarations can establish this fact; project data
    /// cannot supply a proof. Ambiguity is conservative, just like unknown code.
    pub fn asset_free_source_owner(
        &self,
        document: &GraphDocument,
        source: &str,
    ) -> Option<&'static str> {
        if !document.custom_sources.contains_key(source) {
            return None;
        }
        let mut owners = self
            .asset_free_sources
            .iter()
            .filter_map(|(owner, proof)| proof(document, source).then_some(*owner));
        let owner = owners.next()?;
        owners.next().is_none().then_some(owner)
    }

    pub fn register_template(&mut self, entry: ProjectTemplateContribution) -> Result<(), String> {
        if entry.id.is_empty()
            || entry.owner.is_empty()
            || entry.engine_profile.id.is_empty()
            || entry.engine_profile.source_feature.is_empty()
            || self
                .templates
                .iter()
                .any(|template| template.id == entry.id)
        {
            return Err(format!(
                "Invalid or duplicate project template {}",
                entry.id
            ));
        }
        if self.templates.iter().any(|template| {
            template.engine_profile.id == entry.engine_profile.id
                && template.engine_profile != entry.engine_profile
        }) {
            return Err(format!(
                "Conflicting engine profile {}",
                entry.engine_profile.id
            ));
        }
        self.templates.push(entry);
        Ok(())
    }

    pub fn register_tool(&mut self, entry: ToolContribution) -> Result<(), String> {
        if entry.owner.is_empty()
            || module_panel_name(entry.pane_id).is_none()
            || self.tools.contains_key(entry.pane_id)
        {
            return Err(format!(
                "Invalid or duplicate authoring pane {}",
                entry.pane_id
            ));
        }
        self.tools.insert(entry.pane_id, entry);
        Ok(())
    }

    pub fn template(&self, id: &str) -> Result<&ProjectTemplateContribution, String> {
        self.templates
            .iter()
            .find(|template| template.id == id)
            .ok_or_else(|| format!("Project template '{id}' is not installed"))
    }

    pub fn templates(&self) -> impl Iterator<Item = &ProjectTemplateContribution> {
        self.templates.iter()
    }

    pub fn tools(&self) -> impl Iterator<Item = &ToolContribution> {
        self.tools.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn independent_template() -> ProjectTemplateContribution {
        ProjectTemplateContribution {
            id: "independent",
            owner: "independent.rules",
            label: "Independent game",
            menu_label: "Independent game",
            resources: TemplateResources::CurrentProject,
            engine_profile: EngineProfileContribution {
                id: "independent.profile",
                label: "Independent",
                source_feature: "independent",
            },
            populate: |mut document| {
                let mut project = module_engine_core::GameProject::empty();
                project.entry_scene = "independent".into();
                document.game = Some(project);
                document
            },
        }
    }

    #[test]
    fn independent_game_registers_and_duplicate_keeps_original_template() {
        let mut registry = AuthoringRegistry::default();
        registry.register_template(independent_template()).unwrap();
        let mut duplicate = independent_template();
        duplicate.populate = |_| panic!("Duplicate must never replace the first registration");
        assert!(registry.register_template(duplicate).is_err());
        let template = registry.template("independent").unwrap();
        let document = module_engine_core::demo_document(module_engine_core::WorldKind::Objects);
        let document = (template.populate)(document);
        assert_eq!(document.game.unwrap().entry_scene, "independent");
        assert!(registry.template("g1").is_err());
        assert_eq!(registry.templates().count(), 1);
    }

    #[test]
    fn v053_asset_free_proof_requires_a_unique_registered_owner_and_exact_source() {
        let mut document =
            module_engine_core::demo_document(module_engine_core::WorldKind::Objects);
        document
            .custom_sources
            .insert("arbitrary-id".into(), "known exact code".into());
        let mut registry = AuthoringRegistry::default();
        assert_eq!(
            registry.asset_free_source_owner(&document, "arbitrary-id"),
            None
        );
        let proof: AssetFreeSourceProof = |document, id| {
            document
                .custom_sources
                .get(id)
                .is_some_and(|code| code == "known exact code")
        };
        registry
            .register_asset_free_source("independent.owner", proof)
            .unwrap();
        assert_eq!(
            registry.asset_free_source_owner(&document, "arbitrary-id"),
            Some("independent.owner")
        );
        assert_eq!(
            registry.asset_free_source_owner(&document, "missing-id"),
            None
        );
        assert!(
            registry
                .register_asset_free_source("independent.owner", |_, _| true)
                .is_err()
        );
        assert!(registry.register_asset_free_source("", proof).is_err());
        document
            .custom_sources
            .get_mut("arbitrary-id")
            .unwrap()
            .push(' ');
        assert_eq!(
            registry.asset_free_source_owner(&document, "arbitrary-id"),
            None
        );
        document
            .custom_sources
            .insert("arbitrary-id".into(), "known exact code".into());
        registry
            .register_asset_free_source("second.owner", proof)
            .unwrap();
        assert_eq!(
            registry.asset_free_source_owner(&document, "arbitrary-id"),
            None,
            "Ambiguous ownership cannot prune content"
        );
    }
}
