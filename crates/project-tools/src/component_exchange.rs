//! Data-only exchange for an isolated component. Game code is only involved
//! when the authoring tool captures a view or accepts a proposed edit.
use crate::parse_authored_json;
use module_engine_core::{
    ComponentRegistry, ComponentSchema, PropertyType, SchemaPin, SdkIdentity,
    canonical_contract_hash, component_field, same_component_json, set_component_field,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    path::Path,
};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const FORMAT: u32 = 1;

/// A portable proposal. The producer must check it against its own current
/// binding and component before publishing. Hashes do not authenticate authors.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentSheet {
    format: u32,
    sdk: SdkIdentity,
    binding: String,
    schema: ComponentSchema,
    pin: SchemaPin,
    authored: Value,
    edits: BTreeMap<String, Value>,
}

impl ComponentSheet {
    /// Include the project and SDK pins, owner implementation, target identity
    /// and current source revision in the game's stable binding.
    pub fn capture(
        schema: &ComponentSchema,
        authored: &Value,
        binding: &impl Serialize,
    ) -> Result<Self, String> {
        let sheet = Self {
            format: FORMAT,
            sdk: SdkIdentity::current(),
            binding: canonical_contract_hash(binding)?,
            pin: SchemaPin::capture(schema)?,
            schema: schema.clone(),
            authored: authored.clone(),
            edits: BTreeMap::new(),
        };
        sheet.resolve()?;
        Ok(sheet)
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
            return Err("Expected a regular component sheet up to 2 MiB".into());
        }
        let mut text = String::new();
        fs::File::open(path)
            .map_err(|e| e.to_string())?
            .take(MAX_BYTES as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        if text.len() > MAX_BYTES {
            return Err("Component sheet exceeds 2 MiB".into());
        }
        let sheet: Self =
            serde_json::from_value(parse_authored_json(&text)?).map_err(|e| e.to_string())?;
        sheet.resolve()?;
        Ok(sheet)
    }

    pub fn schema(&self) -> &ComponentSchema {
        &self.schema
    }

    pub fn changes(&self) -> &BTreeMap<String, Value> {
        &self.edits
    }

    pub fn effective(&self) -> Result<Value, String> {
        self.resolve().map(|(_, value)| value)
    }

    /// Field IDs are fully qualified. Returning a field to its effective
    /// starting value removes the edit, including for an absent default.
    pub fn edit(&mut self, id: &str, value: Value) -> Result<(), String> {
        let (registry, _) = self.resolve()?;
        let field = self
            .schema
            .fields
            .iter()
            .find(|f| f.id == id)
            .ok_or_else(|| format!("Unknown editable field '{id}'"))?;
        field.value_type.validate(&value)?;
        let base = registry.resolve_component(&self.schema.id, &self.authored);
        let path = self.schema.field_path(field).ok_or("Invalid field path")?;
        if same_component_json(component_field(&base, path), Some(&value)) {
            self.edits.remove(id);
        } else {
            self.edits.insert(id.to_owned(), value);
        }
        Ok(())
    }

    /// This is a proposal for a *new* file. Never replace the publisher's
    /// original document or a competing result.
    pub fn write_new(&self, path: &Path) -> Result<(), String> {
        self.resolve()?;
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_BYTES {
            return Err("Component sheet exceeds 2 MiB".into());
        }
        crate::history::publish_new_file(path, |file| file.write_all(&bytes))
    }

    /// Called by the producer using the live composition and its own source.
    /// The result must still pass game-specific validation before publication.
    pub fn apply_to(
        &self,
        live: &ComponentSchema,
        authored: &Value,
        binding: &impl Serialize,
    ) -> Result<Value, String> {
        let (registry, edited) = self.resolve()?;
        if self.binding != canonical_contract_hash(binding)?
            || self.pin != SchemaPin::capture(live)?
            || self.schema.id != live.id
            || !same_component_json(Some(authored), Some(&self.authored))
        {
            return Err("Component sheet does not match the current game, source or schema".into());
        }
        let mut result = authored.clone();
        registry.apply_component_edits(&live.id, &mut result, &edited);
        Ok(result)
    }

    fn resolve(&self) -> Result<(ComponentRegistry, Value), String> {
        let schema = &self.schema;
        if self.format != FORMAT
            || self.sdk != SdkIdentity::current()
            || self.pin != SchemaPin::capture(schema)?
        {
            return Err("Component sheet format, SDK or schema pin mismatch".into());
        }
        if !self.authored.is_object()
            || !schema.requires_components.is_empty()
            || !schema.requires_modules.is_empty()
            || schema.fields.is_empty()
            || schema.fields.len() > 256
        {
            return Err("Expected an independent component with 1 to 256 editable fields".into());
        }
        let mut registry = ComponentRegistry::default();
        registry.register(schema.clone())?;
        let mut value = registry.resolve_component(&schema.id, &self.authored);
        let mut paths = BTreeSet::new();
        let mut applied = 0;
        for field in &schema.fields {
            if !field.requires_components.is_empty()
                || !field.requires_modules.is_empty()
                || !matches!(
                    field.value_type,
                    PropertyType::Number { .. }
                        | PropertyType::Text { .. }
                        | PropertyType::Boolean
                        | PropertyType::Enum { .. }
                )
            {
                return Err(format!("Field '{}' requires project context", field.id));
            }
            let path = schema.field_path(field).ok_or("Invalid field path")?;
            let old = component_field(&value, path)
                .ok_or_else(|| format!("Incompatible field '{}'", field.id))?;
            // Different dotted array indices may refer to the same element.
            if !paths.insert(std::ptr::from_ref(old)) {
                return Err(format!("Aliased component field '{}'", field.id));
            }
            field.value_type.validate(old)?;
            if let Some(next) = self.edits.get(&field.id) {
                field.value_type.validate(next)?;
                set_component_field(&mut value, path, next.clone())?;
                applied += 1;
            }
        }
        if applied != self.edits.len() {
            return Err("Unknown component edit".into());
        }
        Ok((registry, value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use module_engine_core::{PropertySchema, PropertyScope};
    use serde_json::json;

    fn metadata() -> ComponentSchema {
        ComponentSchema {
            id: "studio.motion".into(),
            owner_module: "studio.game".into(),
            version: "1".into(),
            label: "Motion".into(),
            defaults: json!({"nested":{"amount":1.0,"other":true}}),
            fields: vec![PropertySchema {
                id: "studio.motion.nested.amount".into(),
                label: "Amount".into(),
                scope: PropertyScope::Component {
                    component: "studio.motion".into(),
                },
                value_type: PropertyType::Number { min: 0., max: 2. },
                default: json!(1.0),
                requires_modules: vec![],
                requires_components: vec![],
            }],
            requires_modules: vec![],
            requires_components: vec![],
        }
    }

    #[test]
    fn edits_keep_unknown_payloads_and_do_not_materialize_sibling_defaults() {
        let schema = metadata();
        let input = json!({"newer":null,"values":[1,2,3]});
        let mut sheet = ComponentSheet::capture(&schema, &input, &"A").unwrap();
        let id = &schema.fields[0].id;
        sheet.edit(id, json!(1.0)).unwrap();
        assert!(sheet.changes().is_empty());
        assert_eq!(sheet.apply_to(&schema, &input, &"A").unwrap(), input);
        sheet.edit(id, json!(0.5)).unwrap();
        assert!(sheet.edit(id, json!(11.)).is_err());
        assert!(sheet.edit("unknown", json!(0.)).is_err());
        let output = sheet.apply_to(&schema, &input, &"A").unwrap();
        assert_eq!(
            output,
            json!({"nested":{"amount":0.5},"newer":null,"values":[1,2,3]})
        );
        assert!(sheet.apply_to(&schema, &output, &"A").is_err());
        assert!(sheet.apply_to(&schema, &input, &"B").is_err());
        let mut changed = schema.clone();
        changed.owner_module.push_str(".other");
        assert!(sheet.apply_to(&changed, &input, &"A").is_err());
        sheet.edit(id, json!(1.0)).unwrap();
        assert!(sheet.changes().is_empty());
        assert_eq!(sheet.apply_to(&schema, &input, &"A").unwrap(), input);
    }

    #[test]
    fn foreign_fields_and_changed_pins_fail_even_for_handwritten_proposals() {
        let schema = metadata();
        let input = json!({});
        let mut sheet = ComponentSheet::capture(&schema, &input, &"A").unwrap();
        sheet.edits.insert("unknown".into(), json!(null));
        assert!(
            sheet
                .effective()
                .unwrap_err()
                .contains("Unknown component edit")
        );
        sheet.edits.clear();
        sheet
            .edits
            .insert(schema.fields[0].id.clone(), json!("1.0"));
        assert!(sheet.effective().is_err());
        sheet.edits.clear();
        sheet.schema.label.push('!');
        assert!(sheet.effective().unwrap_err().contains("pin mismatch"));
        sheet.pin = SchemaPin::capture(&sheet.schema).unwrap();
        assert!(sheet.apply_to(&schema, &input, &"A").is_err());
        sheet.sdk.version.push_str(".next");
        assert!(sheet.effective().unwrap_err().contains("SDK"));
        let mut unsupported = schema.clone();
        unsupported.fields[0].requires_modules.push("other".into());
        assert!(ComponentSheet::capture(&unsupported, &input, &"A").is_err());
        assert!(ComponentSheet::capture(&schema, &json!({"nested":null}), &"A").is_err());
    }

    #[test]
    fn bounded_data_only_round_trip_rejects_duplicates_and_replacement() {
        let root =
            std::env::temp_dir().join(format!("engine-component-{}", crate::history::unique_id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("proposal.json");
        let mut sheet = ComponentSheet::capture(&metadata(), &json!({}), &"A").unwrap();
        sheet.write_new(&path).unwrap();
        sheet
            .edit("studio.motion.nested.amount", json!(0.75))
            .unwrap();
        assert!(sheet.write_new(&path).is_err());
        assert!(ComponentSheet::open(&path).unwrap().changes().is_empty());
        let text = fs::read_to_string(&path).unwrap();
        let duplicate = text.replacen('{', "{\"format\":1,", 1);
        fs::write(&path, duplicate).unwrap();
        assert!(ComponentSheet::open(&path).is_err());
        fs::write(&path, vec![b' '; MAX_BYTES + 1]).unwrap();
        assert!(ComponentSheet::open(&path).err().unwrap().contains("2 MiB"));
        fs::remove_file(&path).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
