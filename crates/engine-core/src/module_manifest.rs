//! Source module declarations. Authored graph schemas and exact package pins
//! remain owned by the registries and formats that consume them.

use crate::{CapabilityOwner, DeliverySourceKind, RendererDelivery};
use serde::Serialize;
use std::{fmt, num::NonZeroU32, str::FromStr};

pub const RUST_STATIC_ABI: &str = "rust-static@1";

/// Stable name of a contract, independent of the providing module.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct ContractId(String);

impl ContractId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ContractId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ContractId {
    type Err = String;

    fn from_str(id: &str) -> Result<Self, Self::Err> {
        if id.is_empty() || id.chars().any(|ch| ch.is_whitespace() || ch == '@') {
            return Err(format!("Invalid contract ID '{id}'"));
        }
        Ok(Self(id.into()))
    }
}

/// A consumer accepts an exact contract major. Module and ABI versions have
/// their own identities and do not widen this match.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct ContractRef {
    pub id: ContractId,
    pub major: NonZeroU32,
}

impl FromStr for ContractRef {
    type Err = String;

    fn from_str(reference: &str) -> Result<Self, Self::Err> {
        let (id, major) = reference
            .split_once('@')
            .ok_or_else(|| format!("Expected a contract reference id@major, got '{reference}'"))?;
        let id = id.parse()?;
        let number = major
            .parse::<NonZeroU32>()
            .ok()
            .filter(|number| number.to_string() == major)
            .ok_or_else(|| format!("Invalid contract major in '{reference}'"))?;
        Ok(Self { id, major: number })
    }
}

impl fmt::Display for ContractRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.id, self.major)
    }
}

impl ContractRef {
    /// Check the contract at a named input of a registration or candidate.
    pub fn require(&self, input: &str, available: &[Self]) -> Result<(), String> {
        if available.contains(self) {
            return Ok(());
        }
        let offered = if available.is_empty() {
            "no contract".into()
        } else {
            available
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        Err(format!(
            "Input '{input}' expects {self}, provider offers {offered}"
        ))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleCost {
    Hot,
    #[default]
    Cold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleImplementation {
    Builtin,
    Data,
    Crate,
    Process,
}

/// Source-owned panel and template IDs from the authoring registries.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ModuleEditor {
    pub panels: Vec<String>,
    pub templates: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ModuleExport {
    pub renderer: RendererDelivery,
    pub authored_source: Option<DeliverySourceKind>,
}

/// Metadata derived by a module's existing installer or package loader. A
/// manifest alone does not install a provider or grant an authoring permission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ModuleManifest {
    pub id: String,
    pub version: String,
    pub owner: String,
    pub abi: ContractRef,
    pub provides: Vec<ContractRef>,
    pub requires: Vec<ContractRef>,
    pub components: Vec<String>,
    pub settings: Vec<String>,
    pub assets: Vec<String>,
    pub editor: ModuleEditor,
    pub export: ModuleExport,
    pub cost: ModuleCost,
    #[serde(rename = "impl")]
    pub implementation: ModuleImplementation,
}

impl ModuleManifest {
    pub fn new(
        id: &str,
        version: &str,
        owner: &str,
        abi: ContractRef,
        implementation: ModuleImplementation,
    ) -> Self {
        Self {
            id: id.into(),
            version: version.into(),
            owner: owner.into(),
            abi,
            provides: Vec::new(),
            requires: Vec::new(),
            components: Vec::new(),
            settings: Vec::new(),
            assets: Vec::new(),
            editor: ModuleEditor::default(),
            export: ModuleExport::default(),
            cost: ModuleCost::Cold,
            implementation,
        }
    }

    pub fn native(id: &str, version: &str, owner: CapabilityOwner) -> Self {
        let owner = match owner {
            CapabilityOwner::Engine => "engine",
            CapabilityOwner::Gameplay => "gameplay",
            CapabilityOwner::Project => "project",
            CapabilityOwner::Unknown => "unknown",
        };
        let abi = RUST_STATIC_ABI.parse().expect("native ABI constant");
        Self::new(id, version, owner, abi, ModuleImplementation::Crate)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("Module manifest needs a nonempty ID".into());
        }
        if self.version.trim().is_empty() || self.owner.trim().is_empty() {
            return Err(format!("Module '{}' needs a version and an owner", self.id));
        }
        Ok(())
    }

    /// Check only the declared requirements for the input being connected.
    pub fn check_requirements(&self, input: &str, available: &[ContractRef]) -> Result<(), String> {
        self.requires
            .iter()
            .try_for_each(|required| required.require(input, available))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_keep_exact_names_and_nonzero_canonical_majors() {
        let reference: ContractRef = "animation.pose@1".parse().unwrap();
        assert_eq!(reference.id.as_str(), "animation.pose");
        assert_eq!(reference.major.get(), 1);
        assert_eq!(reference.to_string(), "animation.pose@1");
        for invalid in [
            "",
            "@1",
            " @1",
            "x@0",
            "x@01",
            "x@+1",
            "x@1@2",
            "x@4294967296",
        ] {
            assert!(invalid.parse::<ContractRef>().is_err(), "{invalid}");
        }
        assert!("".parse::<ContractId>().is_err());
    }

    #[test]
    fn manifest_checks_the_input_major_independently_of_module_version_and_abi() {
        let mut manifest = ModuleManifest::native("demo", "3.5.2", CapabilityOwner::Gameplay);
        manifest
            .provides
            .push("render.post_effect@1".parse().unwrap());
        manifest.requires.push("render.frame@1".parse().unwrap());
        manifest.validate().unwrap();
        let good = ["render.frame@1".parse().unwrap()];
        manifest.check_requirements("color", &good).unwrap();

        let wrong = ["render.frame@2".parse().unwrap()];
        assert_eq!(
            manifest.check_requirements("color", &wrong).unwrap_err(),
            "Input 'color' expects render.frame@1, provider offers render.frame@2",
        );
        assert_eq!(
            manifest.check_requirements("color", &[]).unwrap_err(),
            "Input 'color' expects render.frame@1, provider offers no contract",
        );
        let json = serde_json::to_value(&manifest).unwrap();
        assert_eq!(
            json["abi"],
            serde_json::json!({"id":"rust-static","major":1})
        );
        assert_eq!(json["impl"], "crate");
        assert_eq!(json["version"], "3.5.2");
        manifest.id.clear();
        assert_eq!(
            manifest.validate().unwrap_err(),
            "Module manifest needs a nonempty ID"
        );
    }
}
