"""Identical, fail-closed diagnostic patch for disposable A/B source archives.
No shader or algorithm changes. Images are copied at their last graph use, before
alias reuse. All frames are hashed; only an explicitly requested serial is dumped.
This synchronous probe is never performance evidence.
"""
from pathlib import Path
import hashlib



def once(text, old, new):
    if text.count(old) != 1:
        raise ValueError(f"Capture anchor count {text.count(old)}: {old[:100]}")
    return text.replace(old, new, 1)


READBACK = r"""
    if std::env::var_os("ME_TEMPORAL_CAPTURE").is_some() {
        for pass in &plan.passes {
            for spec in &pass.manifest.outputs {
                let name = pass.resource(&spec.name);
                if name == plan.output { continue; }
                let bytes = match spec.format.as_str() {
                    "rgba8" | "rgba8unorm" | "r32float" | "d32float" => 4,
                    "rgba32float" => 16,
                    other => panic!("Unsupported diagnostic image format {other}"),
                };
                push(name, 99, bytes);
            }
        }
        return readback;
    }
"""

DUMP = r"""
        if std::env::var_os("ME_TEMPORAL_CAPTURE").is_some() {
            use sha2::{Digest, Sha256};
            let dump = std::env::var("ME_TEMPORAL_DUMP_SERIAL").ok()
                .and_then(|s| s.parse::<u64>().ok()) == Some(serial);
            let output = std::path::PathBuf::from(std::env::var_os("ME_TEMPORAL_CAPTURE").unwrap());
            eprintln!("ME_TEMPORAL_INVENTORY {}",serde_json::json!({"serial":serial,"domain":"graph",
                "resources":readback.iter().map(|p|serde_json::json!({"resource":p.resource,"bytes":p.size})).collect::<Vec<_>>()}));
            for plane in &readback {
                let bytes = &data[plane.offset..plane.end()];
                eprintln!("ME_TEMPORAL_IMAGE {}", serde_json::json!({
                    "serial":serial,"resource":plane.resource,"kind":plane.kind,
                    "bytes":bytes.len(),"sha256":format!("{:x}",Sha256::digest(bytes))
                }));
                if dump {
                    let name = plane.resource.replace(['/', '\\', ':'], "_");
                    std::fs::write(output.join(format!("serial-{serial:03}-{name}.bin")),bytes)
                        .expect("write requested diagnostic image");
                }
            }
        }
"""

TEMPORAL = r"""
        if std::env::var_os("ME_TEMPORAL_CAPTURE").is_some() {
            use sha2::{Digest, Sha256};
            let bytes: Vec<u8> = rows.iter().flatten().flat_map(|v|v.to_le_bytes()).collect();
            let dump = std::env::var("ME_TEMPORAL_DUMP_SERIAL").ok()
                .and_then(|s|s.parse::<u64>().ok()) == Some(renderer.serial + 1);
            if dump {
                let output = std::path::PathBuf::from(std::env::var_os("ME_TEMPORAL_CAPTURE").unwrap());
                std::fs::write(output.join(format!("serial-{:03}-previousScene.bin", renderer.serial+1)),&bytes)
                    .expect("write temporal records");
            }
            eprintln!("ME_TEMPORAL_STATE {}",serde_json::json!({
                "serial":renderer.serial+1,"sequence":sequence,"jitter":jitter,
                "has_previous":previous.is_some(),"fresh":prior.is_none(),"view":view,
                "time":scene.time,"rows":rows.len(),"rows_sha256":format!("{:x}",Sha256::digest(&bytes)),
                "models":scene.items.iter().map(|i|(i.id,i.model)).collect::<Vec<_>>()
            }));
        }
"""


def instrument(repo):
    repo = Path(repo)
    if (repo / '.git').exists():
        raise ValueError('Only a disposable Git archive may be instrumented')
    paths = [repo / 'crates/render-vulkan/src/vulkan.rs', repo / 'crates/render-vulkan/src/temporal.rs', repo / 'crates/render-vulkan/src/skinning.rs']
    before = {p.relative_to(repo).as_posix():hashlib.sha256(p.read_bytes()).hexdigest() for p in paths}
    vk = paths[0].read_text(encoding='utf-8')
    vk = once(vk, '        let previous = self.slots[index].last_serial;', r'''        if std::env::var_os("ME_TEMPORAL_CAPTURE").is_some() && std::env::var("ME_TEMPORAL_RESET_SERIALS").ok().is_some_and(|value|
            value.split(',').any(|s|s.parse::<u64>().ok()==Some(serial))) {
            self.temporal_history = None;
            eprintln!("ME_TEMPORAL_RESET serial={serial} reason=explicit-diagnostic-control");
        }
        let previous = self.slots[index].last_serial;''')
    vk = once(vk, '    push(plan.output.clone(), 0, 4);' , '    push(plan.output.clone(), 0, 4);\n'+READBACK)
    vk = once(vk, '        let early_readback = !self.frame_profiling;',
              '        let early_readback = !self.frame_profiling || std::env::var_os("ME_TEMPORAL_CAPTURE").is_some();')
    vk = once(vk, '        self.performance.cpu_readback_bytes += staging.size;', DUMP+'\n        self.performance.cpu_readback_bytes += staging.size;')
    vk = once(vk, "        let slot = &mut self.slots[index];\n        let flight = slot.pending.take().unwrap();", "        let flight = self.slots[index].pending.take().unwrap();\n        temporal_gpu_capture(self, &flight)?;\n        let slot = &mut self.slots[index];")
    vk = once(vk,"struct Buffer {\n", "struct Buffer {\n    diagnostic_usage: vk::BufferUsageFlags,\n")
    vk = once(vk,"            let mut allocated = Buffer {\n", "            let mut allocated = Buffer {\n                diagnostic_usage: usage,\n")
    vk += "\n" + Path(__file__).with_name("gpu_capture.rs").read_text(encoding="utf-8")
    with paths[0].open('w',encoding='utf-8',newline='\n') as stream: stream.write(vk)
    temporal = paths[1].read_text(encoding='utf-8')
    temporal = once(temporal,'        let records = renderer.write_host_storage(&rows)?;',TEMPORAL+'\n        let records = renderer.write_host_storage(&rows)?;')
    temporal += "\nimpl State { pub(super) fn diagnostic_current(&self) -> (&Image,[usize;2]) { (&self.images.images[self.last],self.scope.size) } }\n"
    with paths[1].open('w',encoding='utf-8',newline='\n') as stream: stream.write(temporal)
    skin=paths[2].read_text(encoding='utf-8')
    skin=once(skin,"    geometry: Arc<dyn SkinGeometry>,","    pub(super) geometry: Arc<dyn SkinGeometry>,")
    skin=once(skin,"    vertex: u32,","    pub(super) vertex: u32,")
    with paths[2].open('w',encoding='utf-8',newline='\n') as stream: stream.write(skin)
    return {'before':before,'after':{p.relative_to(repo).as_posix():hashlib.sha256(p.read_bytes()).hexdigest() for p in paths}}
