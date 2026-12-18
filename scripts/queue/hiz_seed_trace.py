"""Queue-only trace/reference injection; the product does not expose the legacy policy."""

def replace(path, before, after):
    text=path.read_text(encoding="utf-8-sig")
    if text.count(before)!=1: raise RuntimeError((str(path),text.count(before),before))
    path.write_text(text.replace(before,after),encoding="utf-8",newline="\n")

def instrument(source):
    c=source/"crates/render-vulkan/src/culling.rs"
    with c.open("a",encoding="utf-8") as out:
        out.write("\npub(super) static HIZ_PROBE_FLAGS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);\nstd::thread_local! {pub(super) static HIZ_PROBE_TRACE: std::cell::RefCell<Vec<u32>> = const {std::cell::RefCell::new(Vec::new())};}\n")
    with (source/"crates/render-vulkan/src/vulkan.rs").open("a",encoding="utf-8") as out:
        out.write("\nimpl VulkanRenderer {pub fn set_hiz_probe_flags(&mut self,flags:u32) {culling::HIZ_PROBE_FLAGS.store(flags,std::sync::atomic::Ordering::Relaxed);} pub fn hiz_probe_visibility(&self)->Vec<u32>{culling::HIZ_PROBE_TRACE.with(|v|v.borrow().clone())}}\n")
    replace(c,"counters: Option<Buffer>,","counters: Option<Buffer>,\n    traced_objects: u32,")
    replace(c,"            counters,","            counters,\n            traced_objects: objects,")
    replace(c,"Some(buffer) => buffer,","Some(buffer) if buffer.size >= COUNT_BYTES + u64::from(objects)*4 => buffer,")
    replace(c,"None => renderer.buffer(COUNT_BYTES, vk::BufferUsageFlags::TRANSFER_DST)?","_ => renderer.buffer(COUNT_BYTES + u64::from(objects)*4, vk::BufferUsageFlags::TRANSFER_DST)?")
    replace(c,"push[27] = u32::from(self.counters.is_some());",'''push[27] = u32::from(self.counters.is_some())
            | HIZ_PROBE_FLAGS.load(std::sync::atomic::Ordering::Relaxed);''')
    replace(c,"&[vk::BufferCopy::default().size(COUNT_BYTES)]","&[vk::BufferCopy::default().size(COUNT_BYTES + if HIZ_PROBE_FLAGS.load(std::sync::atomic::Ordering::Relaxed)&4 != 0 {u64::from(objects)*4} else {0})]")
    replace(c,"let mut data = [0_u8; COUNT_BYTES as usize];","let mut data = vec![0_u8; (COUNT_BYTES + if HIZ_PROBE_FLAGS.load(std::sync::atomic::Ordering::Relaxed)&4 != 0 {u64::from(self.traced_objects)*4} else {0}) as usize];")
    replace(c,"        let [\n            visible,\n            occluders,\n            frustum_candidates,\n            seed_low,\n            seed_high,\n            visible_low,\n            visible_high,\n        ] = data",'''if HIZ_PROBE_FLAGS.load(std::sync::atomic::Ordering::Relaxed)&4 != 0 {
            let flags: Vec<u32> = data[COUNT_BYTES as usize..].chunks_exact(4).map(|x|u32::from_ne_bytes(x.try_into().unwrap())).collect();
            HIZ_PROBE_TRACE.with(|v|*v.borrow_mut()=flags);
        }
        let [
            visible,
            occluders,
            frustum_candidates,
            seed_low,
            seed_high,
            visible_low,
            visible_high,
        ] = data''')
    h=source/"assets/gpu/scene_culling.hlsl"
    replace(h,"if (config.counts.x > seedTileCount && instances[slot].depthSeedEligible != 0",
            "if ((config.viewport.w & 2) != 0 && instances[slot].depthSeedEligible != 0")
    replace(h,"uint4 tiles = seedTiles(rectangle);\n                    for", """uint index;
                    work.InterlockedAdd(seedCount, 1, index);
                    storeDraw(index, draw.x, draw.z, 0, slot);
                    addIndexCount(12, draw.x);
                    flag=2;
                } else if ((config.viewport.w & 2) == 0 && config.counts.x > seedTileCount
                    && instances[slot].depthSeedEligible != 0 && nearest > 0.0
                    && all(rectangle.zw - rectangle.xy >= 31)) {
                    uint4 tiles = seedTiles(rectangle);
                    for""")
    replace(h,"} else if ((config.viewport.w & 2) == 0 && config.counts.x > seedTileCount",
            "} else if ((config.viewport.w & 2) == 0 && ((config.viewport.w & 8) != 0 || config.counts.x > seedTileCount)")
    replace(c,"let use_gather = objects <= SEED_TILE_COUNT;",
            "let use_gather = objects <= SEED_TILE_COUNT && HIZ_PROBE_FLAGS.load(std::sync::atomic::Ordering::Relaxed)&8 == 0;")
    for entry,signature in [("estimateSeeds", "uint3 thread : SV_DispatchThreadID"),
                            ("gatherSeeds", "uint3 thread : SV_DispatchThreadID, uint lane : SV_GroupIndex"),
                            ("selectSeeds", "uint3 thread : SV_DispatchThreadID")]:
        header="void "+entry+"("+signature+") {"
        replace(h,header,header+"\n    if ((config.viewport.w & 2) != 0) { return; }")
    replace(h,"work.Store(flagsBegin + ordinal * 4, keep ? 1 : 0);","work.Store(flagsBegin + ordinal * 4, flag*2 + (keep ? 1 : 0));")
    replace(h,"work.Load(flagsBegin + ordinal * 4) != 0;","(work.Load(flagsBegin + ordinal * 4) & 1) != 0;")
    replace(h,"    uint localIndex = exclusivePrefix(lane, keep ? 1 : 0);",'''    if (ordinal < config.counts.x && (config.viewport.w & 4) != 0) {
        uint raw=work.Load(flagsBegin + ordinal*4);
        uint bits=config.counts.w != 0 ? raw : raw*2+(keep ? 1 : 0);
        uint indices=draws[drawRecord(ordinal).x].x;
        work.Store(flagsBegin + ordinal*4,bits | (indices<<3));
    }
    uint localIndex = exclusivePrefix(lane, keep ? 1 : 0);''')
