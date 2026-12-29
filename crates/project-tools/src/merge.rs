use module_engine_core::GraphDocument;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone, Debug, PartialEq)]
pub struct DocumentChange {
    pub path: String,
    pub kind: String,
    pub before: Option<Value>,
    pub after: Option<Value>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct MergeConflict {
    pub path: String,
    pub base: Option<Value>,
    pub ours: Option<Value>,
    pub theirs: Option<Value>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MergeResult {
    pub document: GraphDocument,
    pub conflicts: Vec<MergeConflict>,
}
// Versioned report values separate absent keys from explicit JSON null.
#[derive(Serialize, Deserialize)]
#[serde(
    tag = "state",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum ReportValue {
    Missing,
    Present(Value),
}
impl From<&Option<Value>> for ReportValue {
    fn from(value: &Option<Value>) -> Self {
        match value {
            None => Self::Missing,
            Some(value) => Self::Present(value.clone()),
        }
    }
}

// Decode before Value/Map can discard duplicate keys, including nested envelopes.
struct StrictReportJson(Value);
impl<'de> Deserialize<'de> for StrictReportJson {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = StrictReportJson;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON without duplicate object keys")
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(StrictReportJson(v.into()))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(StrictReportJson(v.into()))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(StrictReportJson(v.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(StrictReportJson(v.into()))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(StrictReportJson(v.into()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(StrictReportJson(v.into()))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(StrictReportJson(Value::Null))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(StrictReportJson(value)) = seq.next_element()? {
                    values.push(value);
                }
                Ok(StrictReportJson(Value::Array(values)))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut input: A,
            ) -> Result<Self::Value, A::Error> {
                use serde::de::Error;
                let mut values = Map::new();
                while let Some(key) = input.next_key::<String>()? {
                    if values.contains_key(&key) {
                        return Err(A::Error::custom(format!(
                            "Duplicate merge report key: {key}"
                        )));
                    }
                    let StrictReportJson(value) = input.next_value()?;
                    values.insert(key, value);
                }
                Ok(StrictReportJson(Value::Object(values)))
            }
        }
        d.deserialize_any(Visitor)
    }
}

// Keep the public Option<Value> API; never guess what legacy null meant.
macro_rules! report_record_serde {
    ($record:ident, [$($plain:ident : $plain_type:ty),*], [$($value:ident),+]) => {
        impl Serialize for $record {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                use serde::ser::SerializeMap;
                let mut map = serializer.serialize_map(None)?;
                map.serialize_entry("schema_version", &1u32)?;
                $(map.serialize_entry(stringify!($plain), &self.$plain)?;)*
                $(map.serialize_entry(stringify!($value), &ReportValue::from(&self.$value))?;)+
                map.end()
            }
        }
        impl<'de> Deserialize<'de> for $record {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                use serde::de::Error;
                let StrictReportJson(raw) = StrictReportJson::deserialize(deserializer)?;
                let Value::Object(mut map) = raw else { return Err(D::Error::custom("Expected merge report object")); };
                let versioned = match map.remove("schema_version") {
                    None => false,
                    Some(Value::Number(n)) if n.as_u64() == Some(1) => true,
                    Some(_) => return Err(D::Error::custom("Unsupported merge report schema_version")),
                };
                $(let $plain: $plain_type = serde_json::from_value(map.remove(stringify!($plain))
                    .ok_or_else(|| D::Error::missing_field(stringify!($plain)))?)
                    .map_err(D::Error::custom)?;)*
                $(let raw = map.remove(stringify!($value))
                    .ok_or_else(|| D::Error::missing_field(stringify!($value)))?;
                let $value = if versioned {
                    match serde_json::from_value::<ReportValue>(raw).map_err(D::Error::custom)? {
                        ReportValue::Missing => None,
                        ReportValue::Present(value) => Some(value),
                    }
                } else if raw.is_null() {
                    return Err(D::Error::custom(concat!(
                        "Ambiguous legacy merge report field '", stringify!($value),
                        "': null may mean missing or explicit null; prepare a new report from original documents"
                    )));
                } else {
                    Some(raw)
                };)+
                Ok(Self { $($plain,)* $($value,)+ })
            }
        }
    };
}
report_record_serde!(DocumentChange, [path: String, kind: String], [before, after]);
report_record_serde!(MergeConflict, [path: String], [base, ours, theirs]);

pub enum ConflictChoice {
    Base,
    Ours,
    Theirs,
    Custom(Option<Value>),
}
impl MergeResult {
    pub fn is_resolved(&self) -> bool {
        self.conflicts.is_empty()
    }
    /// Persist both sides; existing conflict reports are never overwritten.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        crate::history::write_new_json(path, self)
    }
    pub fn resolve(&mut self, index: usize, choice: ConflictChoice) -> Result<(), String> {
        let conflict = self.conflicts.get(index).ok_or("Unknown conflict")?;
        let value = match choice {
            ConflictChoice::Base => conflict.base.clone(),
            ConflictChoice::Ours => conflict.ours.clone(),
            ConflictChoice::Theirs => conflict.theirs.clone(),
            ConflictChoice::Custom(v) => v,
        };
        let mut normalized = normalize(&self.document)?;
        let parts: Vec<String> = conflict
            .path
            .split('/')
            .skip(1)
            .map(|p| p.replace("~1", "/").replace("~0", "~"))
            .collect();
        let (last, parents) = parts.split_last().ok_or("Invalid conflict path")?;
        let mut target = &mut normalized;
        for part in parents {
            target = target
                .get_mut(part)
                .ok_or("Conflict parent was removed by another resolution")?;
        }
        let object = target
            .as_object_mut()
            .ok_or("Conflict parent is not an object")?;
        if let Some(v) = value {
            object.insert(last.clone(), v);
        } else {
            object.remove(last);
        }
        let document = denormalize(normalized)?;
        self.document = document;
        self.conflicts.remove(index);
        Ok(())
    }
}
pub fn diff_documents(
    base: &GraphDocument,
    changed: &GraphDocument,
) -> Result<Vec<DocumentChange>, String> {
    let (a, b) = (normalize(base)?, normalize(changed)?);
    let mut result = vec![];
    diff_value("", Some(&a), Some(&b), &mut result);
    Ok(result)
}
pub fn merge_documents(
    base: &GraphDocument,
    ours: &GraphDocument,
    theirs: &GraphDocument,
) -> Result<MergeResult, String> {
    let (base, ours, theirs) = (normalize(base)?, normalize(ours)?, normalize(theirs)?);
    let mut conflicts = vec![];
    let result = merge_value("", Some(&base), Some(&ours), Some(&theirs), &mut conflicts)
        .ok_or("Merge removed the document")?;
    Ok(MergeResult {
        document: denormalize(result)?,
        conflicts,
    })
}
fn segment(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}
fn path_join(path: &str, key: &str) -> String {
    format!("{path}/{}", segment(key))
}
fn kind(path: &str) -> String {
    if path.starts_with("/custom_sources/") || path.starts_with("/shader_sources/") {
        "source"
    } else if path.contains("/edges/") {
        "connection"
    } else if path.contains("/nodes/") {
        "node"
    } else {
        "project"
    }
    .into()
}
fn keys(values: &[Option<&Value>]) -> BTreeSet<String> {
    values
        .iter()
        .filter_map(|v| v.and_then(Value::as_object))
        .flat_map(|m| m.keys().cloned())
        .collect()
}
fn diff_value(path: &str, a: Option<&Value>, b: Option<&Value>, out: &mut Vec<DocumentChange>) {
    if a == b {
        return;
    }
    if a.is_some_and(Value::is_object) && b.is_some_and(Value::is_object) {
        for key in keys(&[a, b]) {
            diff_value(
                &path_join(path, &key),
                a.and_then(|v| v.get(&key)),
                b.and_then(|v| v.get(&key)),
                out,
            );
        }
        return;
    }
    out.push(DocumentChange {
        path: path.into(),
        kind: kind(path),
        before: a.cloned(),
        after: b.cloned(),
    });
}
// Private order vectors live only in the keyed merge representation. Use
// exact graph paths: arbitrary module parameters may contain the same keys.
const NODE_ORDER: &str = "$node_order";
const EDGE_ORDER: &str = "$edge_order";

fn graph_scope(path: &str) -> bool {
    let mut parts = path.split('/');
    if parts.next() != Some("") || parts.next() != Some("root") {
        return false;
    }
    while let Some(part) = parts.next() {
        if part != "nodes" || parts.next().is_none() || parts.next() != Some("subgraph") {
            return false;
        }
    }
    true
}

// An edit against a deletion keeps the base entry in the preview. Retain
// its position if the author only removed keys. Otherwise the graph needs
// a single decision rather than inventing a position during resolution.
fn graph_order(
    base: &Value,
    ours: &Value,
    theirs: &Value,
    merged: &Map<String, Value>,
    field: &str,
    order: &str,
) -> Option<Value> {
    let b = base[order].as_array()?;
    let a = ours[order].as_array()?;
    let t = theirs[order].as_array()?;
    let chosen = if a == t || t == b {
        a
    } else if a == b {
        t
    } else {
        return None;
    };
    let records = merged.get(field)?.as_object()?;
    let mut order = chosen.as_slice();
    let seen: BTreeSet<_> = chosen.iter().map(Value::as_str).collect::<Option<_>>()?;
    if records.keys().any(|id| !seen.contains(id.as_str())) {
        let filtered = b
            .iter()
            .filter(|v| v.as_str().is_some_and(|id| seen.contains(id)));
        if !filtered.eq(chosen.iter()) {
            return None;
        }
        order = b;
    }
    // A contested addition has no slot in the base preview. A single
    // trailing addition can be appended on resolve. A non-terminal one
    // or several cannot be reconstructed from the saved preview alone.
    let mut missing = order.iter().filter(|v| {
        let Some(id) = v.as_str() else {
            return true;
        };
        !records.contains_key(id) && base[field].get(id).is_none()
    });
    if let Some(id) = missing.next()
        && (Some(id) != order.last() || missing.next().is_some())
    {
        return None;
    }
    Some(Value::Array(order.to_vec()))
}

// Select a complete record. Opaque component values, nulls and absent
// fields must travel together; independent fields are not a schema.
fn agree<T: PartialEq>(base: T, ours: T, theirs: T) -> Option<T> {
    if ours == theirs || theirs == base {
        Some(ours)
    } else if ours == base {
        Some(theirs)
    } else {
        None
    }
}

struct SceneRows<'a> {
    ids: Vec<u64>,
    rows: BTreeMap<u64, &'a Value>,
}

impl<'a> SceneRows<'a> {
    fn index(objects: &'a [Value]) -> Option<Self> {
        let mut ids = Vec::with_capacity(objects.len());
        let mut rows = BTreeMap::new();
        for obj in objects {
            let id = obj["object"]["id"].as_u64()?;
            if id == 0 || rows.insert(id, obj).is_some() {
                return None;
            }
            ids.push(id);
        }
        Some(Self { ids, rows })
    }

    fn same_layout(&self, base: &Self) -> bool {
        self.ids == base.ids
            && self.rows.iter().all(|(id, value)| {
                base.rows.get(id).is_some_and(|old| {
                    old["object"]["parent"] == value["object"]["parent"]
                        && old["references"] == value["references"]
                })
            })
    }
}

fn scene_objects(base: &[Value], ours: &[Value], theirs: &[Value]) -> Option<Vec<Value>> {
    let b = SceneRows::index(base)?;
    let a = SceneRows::index(ours)?;
    let t = SceneRows::index(theirs)?;
    // Combining two independent hierarchy edits can create a cycle or
    // remove a reference target. Keep the complete topology of one side.
    if !a.same_layout(&b) && !t.same_layout(&b) && !a.same_layout(&t) {
        return None;
    }
    let order = agree(&b.ids, &a.ids, &t.ids)?;
    for id in b.rows.keys() {
        if (!a.rows.contains_key(id) || !t.rows.contains_key(id))
            && agree(b.rows.get(id), a.rows.get(id), t.rows.get(id)).is_none()
        {
            return None;
        }
    }
    order
        .iter()
        .map(|id| {
            agree(b.rows.get(id), a.rows.get(id), t.rows.get(id))?
                .copied()
                .cloned()
        })
        .collect()
}

// Stage names are not persistent IDs. Match a schedule only when every
// stage, instance, module, binding and dependency is still in place.
fn stage_params(base: &[Value], ours: &[Value], theirs: &[Value]) -> Option<Vec<Value>> {
    if base.len() != ours.len() || base.len() != theirs.len() {
        return None;
    }
    let mut stages = BTreeSet::new();
    let mut instances = BTreeSet::new();
    let mut result = Vec::with_capacity(base.len());
    for ((b, a), t) in base.iter().zip(ours).zip(theirs) {
        let name = b["name"].as_str()?;
        if name.trim().is_empty()
            || !stages.insert(name)
            || a.as_object()?.len() != b.as_object()?.len()
            || t.as_object()?.len() != b.as_object()?.len()
        {
            return None;
        }
        let (bs, aa, tt) = (
            b["nodes"].as_array()?,
            a["nodes"].as_array()?,
            t["nodes"].as_array()?,
        );
        if bs.len() != aa.len() || bs.len() != tt.len() {
            return None;
        }
        let mut rows = Vec::with_capacity(bs.len());
        for ((node, left), right) in bs.iter().zip(aa).zip(tt) {
            let id = node["id"].as_str()?;
            if id.trim().is_empty()
                || !instances.insert(id)
                || ["id", "module", "bindings", "after"]
                    .into_iter()
                    .any(|k| node[k] != left[k] || node[k] != right[k])
            {
                return None;
            }
            rows.push(agree(node, left, right)?.clone());
        }
        let mut stage = Map::new();
        for (key, value) in b.as_object()? {
            if key != "nodes" {
                if a.get(key) != Some(value) || t.get(key) != Some(value) {
                    return None;
                }
                stage.insert(key.clone(), value.clone());
            }
        }
        stage.insert("nodes".into(), Value::Array(rows));
        result.push(Value::Object(stage));
    }
    Some(result)
}

fn merge_authored_array(path: &str, b: &[Value], a: &[Value], t: &[Value]) -> Option<Vec<Value>> {
    if path == "/game/execution/stages" {
        return stage_params(b, a, t);
    }
    let scene = path
        .strip_prefix("/game/scenes/")?
        .strip_suffix("/objects")?;
    if scene.is_empty() || scene.contains('/') {
        return None;
    }
    scene_objects(b, a, t)
}

fn merge_value(
    path: &str,
    base: Option<&Value>,
    ours: Option<&Value>,
    theirs: Option<&Value>,
    conflicts: &mut Vec<MergeConflict>,
) -> Option<Value> {
    if ours == theirs {
        return ours.cloned();
    }
    if ours == base {
        return theirs.cloned();
    }
    if theirs == base {
        return ours.cloned();
    }
    if let (Some(b @ Value::Object(_)), Some(a @ Value::Object(_)), Some(t @ Value::Object(_))) =
        (base, ours, theirs)
    {
        let start = conflicts.len();
        let graph = graph_scope(path);
        let mut map = Map::new();
        for key in keys(&[base, ours, theirs]) {
            if graph && matches!(key.as_str(), NODE_ORDER | EDGE_ORDER) {
                continue;
            }
            if let Some(value) = merge_value(
                &path_join(path, &key),
                b.get(&key),
                a.get(&key),
                t.get(&key),
                conflicts,
            ) {
                map.insert(key, value);
            }
        }
        if !graph {
            return Some(Value::Object(map));
        }
        if let (Some(nodes), Some(edges)) = (
            graph_order(b, a, t, &map, "nodes", NODE_ORDER),
            graph_order(b, a, t, &map, "edges", EDGE_ORDER),
        ) {
            map.insert(NODE_ORDER.into(), nodes);
            map.insert(EDGE_ORDER.into(), edges);
            return Some(Value::Object(map));
        }
        conflicts.truncate(start);
    }
    if let (Some(Value::Array(b)), Some(Value::Array(a)), Some(Value::Array(t))) =
        (base, ours, theirs)
        && let Some(merged) = merge_authored_array(path, b, a, t)
    {
        return Some(Value::Array(merged));
    }
    let merged_source = if kind(path) == "source" {
        base.and_then(Value::as_str)
            .zip(ours.and_then(Value::as_str))
            .zip(theirs.and_then(Value::as_str))
            .and_then(|((a, b), c)| merge_text(a, b, c))
    } else {
        None
    };
    if let Some(text) = merged_source {
        return Some(Value::String(text));
    }
    conflicts.push(MergeConflict {
        path: path.into(),
        base: base.cloned(),
        ours: ours.cloned(),
        theirs: theirs.cloned(),
    });
    base.cloned()
}
fn normalize(document: &GraphDocument) -> Result<Value, String> {
    let mut value = serde_json::to_value(document).map_err(|e| e.to_string())?;
    normalize_graph(value.get_mut("root").ok_or("Missing root")?)?;
    Ok(value)
}
fn normalize_graph(graph: &mut Value) -> Result<(), String> {
    let nodes = graph
        .get_mut("nodes")
        .and_then(Value::as_array_mut)
        .ok_or("Missing nodes")?;
    let mut ids = Vec::with_capacity(nodes.len());
    let mut map = Map::new();
    for mut node in std::mem::take(nodes) {
        let id = node["id"].as_str().ok_or("Missing node ID")?.to_owned();
        if map.contains_key(&id) {
            return Err(format!(
                "Duplicate node ID {id}: merge cannot identify nodes safely"
            ));
        }
        if let Some(inner) = node.get_mut("subgraph").filter(|v| !v.is_null()) {
            normalize_graph(inner)?;
        }
        ids.push(Value::String(id.clone()));
        map.insert(id, node);
    }
    graph["nodes"] = Value::Object(map);
    graph[NODE_ORDER] = Value::Array(ids);
    let edges = graph
        .get_mut("edges")
        .and_then(Value::as_array_mut)
        .ok_or("Missing edges")?;
    let mut targets = Vec::with_capacity(edges.len());
    let mut map: Map<String, Value> = Map::new();
    for edge in std::mem::take(edges) {
        let key = serde_json::to_string(&[
            edge["to_node"].as_str().ok_or("Missing edge target")?,
            edge["to_port"].as_str().ok_or("Missing target port")?,
        ])
        .map_err(|e| e.to_string())?;
        targets.push(Value::String(key.clone()));
        map.entry(key)
            .or_insert_with(|| Value::Array(vec![]))
            .as_array_mut()
            .unwrap()
            .push(edge);
    }
    graph["edges"] = Value::Object(map);
    graph[EDGE_ORDER] = Value::Array(targets);
    Ok(())
}
fn denormalize(mut value: Value) -> Result<GraphDocument, String> {
    denormalize_graph(value.get_mut("root").ok_or("Missing root")?)?;
    serde_json::from_value(value).map_err(|e| e.to_string())
}
fn denormalize_graph(graph: &mut Value) -> Result<(), String> {
    let obj = graph.as_object_mut().ok_or("Missing normalized graph")?;
    let mut nodes = std::mem::take(
        obj.get_mut("nodes")
            .and_then(Value::as_object_mut)
            .ok_or("Missing normalized nodes")?,
    );
    let mut array = Vec::with_capacity(nodes.len());
    for key in take_order(obj, NODE_ORDER)? {
        if let Some(node) = nodes.remove(&key) {
            array.push(node);
        }
    }
    // Also support old normalized conflict records without order vectors
    // and an appended node that was absent before resolving its conflict.
    array.extend(nodes.into_values());
    for node in &mut array {
        if let Some(inner) = node.get_mut("subgraph").filter(|v| !v.is_null()) {
            denormalize_graph(inner)?;
        }
    }
    obj.insert("nodes".into(), Value::Array(array));
    let order = take_order(obj, EDGE_ORDER)?;
    let edges = obj
        .get_mut("edges")
        .and_then(Value::as_object_mut)
        .ok_or("Missing normalized edges")?;
    for group in edges.values_mut() {
        group.as_array_mut().ok_or("Invalid edge group")?.reverse();
    }
    let mut array = Vec::with_capacity(order.len());
    for key in order {
        if let Some(edge) = edges
            .get_mut(&key)
            .and_then(Value::as_array_mut)
            .and_then(Vec::pop)
        {
            array.push(edge);
        }
    }
    for group in edges.values_mut() {
        array.extend(
            group
                .as_array_mut()
                .ok_or("Invalid edge group")?
                .drain(..)
                .rev(),
        );
    }
    obj.insert("edges".into(), Value::Array(array));
    Ok(())
}

fn take_order(obj: &mut Map<String, Value>, key: &str) -> Result<Vec<String>, String> {
    match obj.remove(key) {
        Some(order) => serde_json::from_value(order).map_err(|e| e.to_string()),
        None => Ok(Vec::new()),
    }
}
#[derive(Clone, PartialEq)]
struct Edit {
    start: usize,
    end: usize,
    lines: Vec<String>,
}
fn line_edits(base: &[&str], changed: &[&str]) -> Option<Vec<Edit>> {
    let n = base.len();
    let m = changed.len();
    if (n + 1).checked_mul(m + 1)? > 4_000_000 {
        return None;
    }
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if base[i] == changed[j] {
                1 + lcs[i + 1][j + 1]
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut edits = vec![];
    while i < n || j < m {
        if i < n && j < m && base[i] == changed[j] {
            i += 1;
            j += 1;
            continue;
        }
        let start = i;
        let mut lines = vec![];
        while i < n || j < m {
            if i < n && j < m && base[i] == changed[j] {
                break;
            }
            if j < m && (i == n || lcs[i][j + 1] >= lcs[i + 1][j]) {
                lines.push(changed[j].into());
                j += 1;
            } else {
                i += 1;
            }
        }
        edits.push(Edit {
            start,
            end: i,
            lines,
        });
    }
    Some(edits)
}
fn overlapping(a: &Edit, b: &Edit) -> bool {
    if a.start == a.end && b.start == b.end {
        return a.start == b.start;
    }
    if a.start == a.end {
        return a.start >= b.start && a.start <= b.end;
    }
    if b.start == b.end {
        return b.start >= a.start && b.start <= a.end;
    }
    a.start < b.end && b.start < a.end
}
fn merge_text(base: &str, ours: &str, theirs: &str) -> Option<String> {
    let lines: Vec<_> = base.split_inclusive('\n').collect();
    let mut edits = line_edits(&lines, &ours.split_inclusive('\n').collect::<Vec<_>>())?;
    for edit in line_edits(&lines, &theirs.split_inclusive('\n').collect::<Vec<_>>())? {
        if edits.contains(&edit) {
            continue;
        }
        if edits.iter().any(|other| overlapping(other, &edit)) {
            return None;
        }
        edits.push(edit);
    }
    edits.sort_by_key(|e| (e.start, e.end));
    let mut result: String = String::new();
    let mut cursor = 0;
    for edit in edits {
        result.extend(lines[cursor..edit.start].iter().copied());
        result.extend(edit.lines);
        cursor = edit.end;
    }
    result.extend(lines[cursor..].iter().copied());
    Some(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    use module_engine_core::{WorldKind, demo_document, make_edge};
    #[test]
    fn merges_independent_nested_fields_and_separate_source_lines() {
        let base = demo_document(WorldKind::Objects);
        let mut a = base.clone();
        let mut b = base.clone();
        a.root
            .nodes
            .iter_mut()
            .find(|n| n.id == "renderer")
            .unwrap()
            .subgraph
            .as_mut()
            .unwrap()
            .nodes[1]
            .label = "Alternative".into();
        b.root
            .nodes
            .iter_mut()
            .find(|n| n.id == "base")
            .unwrap()
            .params["value"] = 2.0.into();
        let source = "fn speed(time:f64, base:f64)->f64 {\n let x = time * 2.0;\n base + x\n}\n";
        let mut base = base;
        base.custom_sources.insert("speed".into(), source.into());
        a.custom_sources
            .insert("speed".into(), source.replace("2.0", "3.0"));
        b.custom_sources
            .insert("speed".into(), source.replace("base + x", "base - x"));
        let result = merge_documents(&base, &a, &b).unwrap();
        assert!(result.is_resolved());
        let source = &result.document.custom_sources["speed"];
        assert!(source.contains("3.0"));
        assert!(source.contains("base - x"));
        let changes = diff_documents(&base, &result.document).unwrap();
        assert!(changes.iter().any(|c| c.path.contains("rasterizer/label")));
        assert!(changes.iter().any(|c| c.kind == "source"));
    }
    #[test]
    fn same_input_rewire_and_source_conflicts_preserve_every_side_until_choice() {
        let base = demo_document(WorldKind::Objects);
        let mut a = base.clone();
        let mut b = base.clone();
        for d in [&mut a, &mut b] {
            d.root
                .edges
                .retain(|e| !(e.to_node == "world" && e.to_port == "speed"));
        }
        a.root
            .edges
            .push(make_edge("base", "value", "world", "speed"));
        b.root
            .edges
            .push(make_edge("clock", "value", "world", "speed"));
        a.custom_sources
            .insert("speed".into(), "fn ours() {}".into());
        b.custom_sources
            .insert("speed".into(), "fn theirs() {}".into());
        let mut result = merge_documents(&base, &a, &b).unwrap();
        assert_eq!(result.conflicts.len(), 2);
        assert_eq!(result.document.custom_sources, base.custom_sources);
        let index = result
            .conflicts
            .iter()
            .position(|c| c.path.starts_with("/custom_sources"))
            .unwrap();
        assert_eq!(
            result.conflicts[index].ours.as_ref().unwrap().as_str(),
            Some("fn ours() {}")
        );
        result.resolve(index, ConflictChoice::Theirs).unwrap();
        assert_eq!(result.document.custom_sources["speed"], "fn theirs() {}");
        let report =
            std::env::temp_dir().join(format!("merge-{}.json", crate::history::unique_id()));
        result.save(&report).unwrap();
        let recovered: MergeResult =
            serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
        assert_eq!(recovered.conflicts, result.conflicts);
        std::fs::remove_file(report).unwrap();
    }
    #[test]
    fn deletion_against_edit_is_conflict_not_data_loss() {
        let base = demo_document(WorldKind::Ecs);
        let mut a = base.clone();
        let mut b = base.clone();
        a.root.nodes.retain(|n| n.id != "base");
        b.root
            .nodes
            .iter_mut()
            .find(|n| n.id == "base")
            .unwrap()
            .label = "Keep me".into();
        let result = merge_documents(&base, &a, &b).unwrap();
        assert_eq!(result.conflicts.len(), 1);
        assert!(result.conflicts[0].ours.is_none());
        assert!(result.document.root.nodes.iter().any(|n| n.id == "base"));
    }
    #[test]
    fn divergent_new_node_keeps_whole_conflict_and_can_be_resolved() {
        let base = demo_document(WorldKind::Objects);
        let mut ours = base.clone();
        let mut theirs = base.clone();
        ours.root.nodes.push(module_engine_core::make_node(
            "new",
            "scalar.value",
            "Ours",
            [0., 0.],
            serde_json::json!({"value":2.0}),
        ));
        theirs.root.nodes.push(module_engine_core::make_node(
            "new",
            "clock.time",
            "Theirs",
            [0., 0.],
            serde_json::json!({}),
        ));
        let mut merged = merge_documents(&base, &ours, &theirs).unwrap();
        assert_eq!(merged.conflicts.len(), 1);
        assert_eq!(merged.conflicts[0].path, "/root/nodes/new");
        assert!(merged.conflicts[0].base.is_none());
        assert_eq!(
            merged.conflicts[0].ours.as_ref().unwrap()["module"],
            "scalar.value"
        );
        assert_eq!(
            merged.conflicts[0].theirs.as_ref().unwrap()["module"],
            "clock.time"
        );
        assert!(!merged.document.root.nodes.iter().any(|n| n.id == "new"));
        merged.resolve(0, ConflictChoice::Ours).unwrap();
        assert!(merged.is_resolved());
        assert_eq!(
            merged
                .document
                .root
                .nodes
                .iter()
                .find(|n| n.id == "new")
                .unwrap()
                .module,
            "scalar.value"
        );
    }
}
