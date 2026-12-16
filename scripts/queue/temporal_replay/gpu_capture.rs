// Diagnostic-only post-completion transfer; injected into disposable sources.
fn temporal_gpu_capture(renderer: &VulkanRenderer, flight: &ProducerFlight) -> Result<(), VulkanError> {
    use sha2::{Digest, Sha256};
    let Some(output) = std::env::var_os("ME_TEMPORAL_CAPTURE") else { return Ok(()); };
    let mut regions = Vec::new();
    let validate = |buffer: &Buffer, start: u64, size: u64| -> Result<(), VulkanError> {
        if size == 0 || start % 4 != 0 || size % 4 != 0
            || start.checked_add(size).is_none_or(|end|end > buffer.size)
            || !buffer.diagnostic_usage.contains(vk::BufferUsageFlags::TRANSFER_SRC) {
            return Err(VulkanError::Resource("Invalid temporal diagnostic buffer range/usage".into()));
        }
        Ok(())
    };
    if let (Some((buffers, _)), Some(skin)) = (&flight._scene_buffers, &flight._skin_frame) {
        for (index, range) in skin.layout.ranges.iter().enumerate() {
            let start=u64::from(range.vertex) * geometry::RESIDENT_VERTEX_BYTES as u64;
            let size=(range.geometry.bind_mesh().vertices.len() * geometry::RESIDENT_VERTEX_BYTES) as u64;
            validate(&buffers.vertices,start,size)?;
            regions.push((format!("skin-{index:03}"), buffers.vertices.buffer,start,size));
            if let Some(culling) = &buffers.culling {
                validate(&culling.bounds,u64::from(range.bounds)*32,32)?;
                regions.push((format!("bounds-{index:03}"),culling.bounds.buffer,u64::from(range.bounds)*32,32));
            }
        }
    }
    let history = renderer.temporal_history.as_ref().map(temporal::State::diagnostic_current);
    if let Some((image,size))=history {
        if size!=flight.size || image.format!=vk::Format::R32G32B32A32_SFLOAT || image.levels!=1
            || image.layers!=1 || image.aspect!=vk::ImageAspectFlags::COLOR {
            return Err(VulkanError::Resource("Invalid temporal diagnostic history format/extent".into()));
        }
    }
    let buffer_bytes: u64 = regions.iter().map(|r|r.3).sum();
    let history_offset=buffer_bytes.next_multiple_of(16);
    let history_bytes = if history.is_some() { flight.size[0] as u64*flight.size[1] as u64*16 } else { 0 };
    if buffer_bytes+history_bytes == 0 { return Ok(()); }
    let staging = renderer.buffer(history_offset+history_bytes, vk::BufferUsageFlags::TRANSFER_DST)?;
    let pool = crate::frames::CommandPool::new(&renderer.context, renderer.family)?;
    let completion = Completion::new(&renderer.context,None,0)?;
    // Retain all transfer sources if the new diagnostic completion becomes unknown.
    let owners=(flight._scene_buffers.clone(),renderer.temporal_history.as_ref().map(|s|s.images.clone()));
    pool.begin()?;
    let command=pool.command;
    // SAFETY: The original frame completed. Source ranges are exact current posed
    // geometry/bounds, not unused capacity; all are TRANSFER_SRC device buffers.
    unsafe {
        let barrier=[vk::MemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ)];
        renderer.device.cmd_pipeline_barrier(command,vk::PipelineStageFlags::ALL_COMMANDS,
            vk::PipelineStageFlags::TRANSFER,vk::DependencyFlags::empty(),&barrier,&[],&[]);
        let mut offset=0;
        for (_,buffer,start,size) in &regions {
            renderer.device.cmd_copy_buffer(command,*buffer,staging.buffer,&[
                vk::BufferCopy::default().src_offset(*start).dst_offset(offset).size(*size)]);
            offset+=size;
        }
        if let Some((image,_))=history {
            let barrier=[vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
                .old_layout(vk::ImageLayout::GENERAL).new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED).dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image.image).subresource_range(range(image.aspect))];
            renderer.device.cmd_pipeline_barrier(command,vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::TRANSFER,vk::DependencyFlags::empty(),&[],&[],&barrier);
            renderer.device.cmd_copy_image_to_buffer(command,image.image,vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                staging.buffer,&[vk::BufferImageCopy::default().buffer_offset(history_offset)
                    .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(image.aspect).layer_count(1))
                    .image_extent(vk::Extent3D{width:flight.size[0] as u32,height:flight.size[1] as u32,depth:1})]);
            let restore=[vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::TRANSFER_READ)
                .dst_access_mask(vk::AccessFlags::SHADER_READ|vk::AccessFlags::SHADER_WRITE)
                .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL).new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED).dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image.image).subresource_range(range(image.aspect))];
            renderer.device.cmd_pipeline_barrier(command,vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::COMPUTE_SHADER,vk::DependencyFlags::empty(),&[],&[],&restore);
        }
        let host=[vk::MemoryBarrier::default().src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::HOST_READ)];
        renderer.device.cmd_pipeline_barrier(command,vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::HOST,vk::DependencyFlags::empty(),&host,&[],&[]);
        renderer.device.end_command_buffer(command).map_err(VulkanError::api("end temporal GPU capture"))?;
    }
    if let Err(error)=completion.submit(renderer.queue,command,None) {
        std::mem::forget((owners,staging,pool,completion));
        return Err(VulkanError::api("submit temporal GPU capture")(error));
    }
    if let Err(error)=completion.wait() {
        std::mem::forget((owners,staging,pool,completion));
        return Err(VulkanError::api("wait temporal GPU capture")(error));
    }
    let mut data=vec![0;staging.size as usize];
    // SAFETY: Dedicated diagnostic fence completed its transfer-to-host barrier.
    unsafe { staging.memory.as_ref().unwrap().access(staging.size,|mapped| {
        std::ptr::copy_nonoverlapping(mapped,data.as_mut_ptr(),data.len());
    })?; }
    let mut inventory=regions.iter().map(|(name,_,_,size)|serde_json::json!({"resource":name,"bytes":size})).collect::<Vec<_>>();
    if history.is_some() { inventory.push(serde_json::json!({"resource":"history-current","bytes":history_bytes})); }
    eprintln!("ME_TEMPORAL_INVENTORY {}",serde_json::json!({"serial":flight.serial,"domain":"gpu","resources":inventory}));
    let mut offset=0;
    let dump=std::env::var("ME_TEMPORAL_DUMP_SERIAL").ok().and_then(|s|s.parse::<u64>().ok())==Some(flight.serial);
    let output=std::path::PathBuf::from(output);
    let emit=|name:&str,bytes:&[u8]| {
        eprintln!("ME_TEMPORAL_IMAGE {}",serde_json::json!({"serial":flight.serial,"resource":name,
            "kind":"direct_gpu","bytes":bytes.len(),"sha256":format!("{:x}",Sha256::digest(bytes))}));
        if dump { std::fs::write(output.join(format!("serial-{:03}-{name}.bin",flight.serial)),bytes)
            .expect("write direct GPU diagnostic"); }
    };
    for (name,_,_,size) in regions {
        emit(&name,&data[offset..offset+size as usize]);offset+=size as usize;
    }
    if history.is_some() { emit("history-current",&data[history_offset as usize..]); }
    Ok(())
}
