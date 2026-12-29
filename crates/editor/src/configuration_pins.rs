//! Display recorded contracts from the two existing editor documents. No file
//! reads, registry lookups, migration, recapture or serialized pane state.
use super::egui;
use module_engine_core::{GraphDocument, ProfileIdentity, SchemaPin, SdkIdentity};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq)]
enum Pin<'a> {
    Text(&'a str),
    Profile(&'a ProfileIdentity),
    Sdk(&'a SdkIdentity),
    Component(&'a SchemaPin),
}

impl Pin<'_> {
    fn display(self) -> String {
        match self {
            Self::Text(value) => value.to_owned(),
            Self::Profile(p) => format!("{} @ {}\n{}", p.id, p.version, p.fingerprint),
            Self::Sdk(s) => format!("{}\n{}", s.version, s.data_api_fingerprint),
            Self::Component(c) => {
                format!("{} @ {}\n{}", c.owner_module, c.version, c.contract_hash)
            }
        }
    }
}

type Rows<'a> = BTreeMap<(&'static str, &'a str), [Option<Pin<'a>>; 2]>;

fn rows<'a>(saved: Option<&'a GraphDocument>, working: &'a GraphDocument) -> Rows<'a> {
    let mut pins = Rows::new();
    for (index, doc) in [saved, Some(working)].into_iter().enumerate() {
        let Some(doc) = doc else { continue };
        let mut add = |group: &'static str, id: &'a str, value: Pin<'a>| {
            pins.entry((group, id)).or_default()[index] = Some(value);
        };
        for (id, version) in &doc.module_versions {
            add("Module", id, Pin::Text(version));
        }
        if let Some(lock) = &doc.engine_lock {
            add("Engine", "Profile", Pin::Profile(&lock.profile));
            add(
                "Engine",
                "Lock fingerprint",
                Pin::Text(&lock.lock_fingerprint),
            );
            if let Some(sdk) = &lock.sdk {
                add("Engine", "SDK", Pin::Sdk(sdk));
            }
            for (id, schema) in &lock.component_schemas {
                add("Component", id, Pin::Component(schema));
            }
            for (id, version) in &lock.system_state_schemas {
                add("System state", id, Pin::Text(version));
            }
        }
    }
    pins
}

fn value(ui: &mut egui::Ui, name: &str, pin: Option<Pin<'_>>) {
    let text = pin.map_or_else(|| "Not pinned".into(), Pin::display);
    ui.add(
        egui::Label::new(format!("{name} · {text}"))
            .selectable(true)
            .wrap(),
    );
}

fn list(ui: &mut egui::Ui, pins: &Rows<'_>, changed: bool, compare: bool) {
    for (&(group, id), &[saved, working]) in pins {
        if changed != (saved != working) {
            continue;
        }
        ui.separator();
        ui.add(egui::Label::new(egui::RichText::new(format!("{group} · {id}")).strong()).wrap());
        if compare && changed {
            value(ui, "Saved", saved);
        }
        value(
            ui,
            if compare && !changed {
                "Both"
            } else {
                "Working"
            },
            working,
        );
    }
}

pub(super) fn show(
    ui: &mut egui::Ui,
    saved: Result<Option<&GraphDocument>, &str>,
    working: &GraphDocument,
) {
    ui.label("Last open or save compared with the applied document.");
    ui.small("Excludes pending drafts and external edits. Pins do not imply active modules.");
    let prior = match saved {
        Err(error) => {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("Saved configuration unavailable. {error}"),
            );
            None
        }
        Ok(None) => {
            ui.strong("This project has no saved version.");
            None
        }
        Ok(Some(doc)) => Some(doc),
    };
    if working.engine_lock.is_none() {
        ui.label("The working document has no captured Engine lock.");
    }
    if prior.is_some_and(|doc| doc.engine_lock.is_none()) {
        ui.label("The saved document has no captured Engine lock.");
    }
    if prior.is_some_and(|doc| {
        doc.module_versions == working.module_versions && doc.engine_lock == working.engine_lock
    }) {
        if working.engine_lock.is_none() && working.module_versions.is_empty() {
            ui.label("Neither version records any pins.");
            return;
        }
        ui.strong("Recorded pins match");
        ui.collapsing("View matching pins", |ui| {
            list(ui, &rows(prior, working), false, true)
        });
        return;
    }
    let pins = rows(prior, working);
    if prior.is_none() {
        if pins.is_empty() {
            ui.label("No working pins recorded.");
        }
        list(ui, &pins, true, false);
        return;
    }
    ui.strong("Unsaved pin changes");
    list(ui, &pins, true, true);
    if pins.values().any(|[a, b]| a == b) {
        ui.collapsing("View matching pins", |ui| list(ui, &pins, false, true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use module_engine_core::{EngineLock, WorldKind, demo_document};

    #[test]
    fn pin_diff_keeps_inactive_entries_and_detects_changed_owners_and_sdk_fingerprints() {
        let mut saved = demo_document(WorldKind::Objects);
        saved.module_versions.insert("old".into(), "1".into());
        // Compare the recorded fields themselves, even for an incomplete
        // document whose declared lock fingerprint has not been updated.
        saved.engine_lock = Some(EngineLock {
            profile: ProfileIdentity {
                id: "sample".into(),
                version: "1".into(),
                fingerprint: "a".repeat(64),
            },
            lock_fingerprint: "b".repeat(64),
            sdk: Some(SdkIdentity::current()),
            component_schemas: BTreeMap::from([(
                "id".into(),
                SchemaPin {
                    owner_module: "before".into(),
                    version: "1".into(),
                    contract_hash: "c".repeat(64),
                },
            )]),
            system_state_schemas: BTreeMap::from([("id".into(), "1".into())]),
        });
        let mut working = saved.clone();
        working.module_versions.remove("old");
        working.module_versions.insert("new".into(), "1".into());
        let lock = working.engine_lock.as_mut().unwrap();
        lock.sdk.as_mut().unwrap().data_api_fingerprint.push('x');
        lock.component_schemas.get_mut("id").unwrap().owner_module = "after".into();
        lock.system_state_schemas.remove("id");
        let pins = rows(Some(&saved), &working);
        let differs = |key| {
            let [a, b] = pins[&key];
            a != b
        };
        assert!(differs(("Engine", "SDK")));
        assert!(differs(("Component", "id")));
        assert!(matches!(
            pins[&("System state", "id")],
            [Some(Pin::Text("1")), None]
        ));
        assert!(matches!(
            pins[&("Module", "old")],
            [Some(Pin::Text("1")), None]
        ));
        assert!(matches!(
            pins[&("Module", "new")],
            [None, Some(Pin::Text("1"))]
        ));
        assert!(!differs(("Engine", "Lock fingerprint")));
    }
}
