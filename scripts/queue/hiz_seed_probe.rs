// The queue prepends the unchanged visibility_probe.rs fixture helpers.
// On the untouched product these diagnostic-only methods are no-ops. In the
// instrumented archive inherent methods take precedence over this trait.
trait ProbeControl {
    fn set_hiz_probe_flags(&mut self, _flags: u32) {}
    fn hiz_probe_visibility(&self) -> Vec<u32> {
        Vec::new()
    }
}
impl ProbeControl for VulkanRenderer {}
fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().collect();
    let out = std::path::PathBuf::from(args.get(1).ok_or("output required")?);
    if out.exists() {
        return Err("output must be a new directory".into());
    }
    let fox_path = Path::new(args.get(2).ok_or("Fox required")?);
    let archive = Path::new(args.get(3).ok_or("archive required")?);
    let pilot = std::env::var_os("MODULE_ENGINE_HIZ_COST_PILOT").is_some();
    let instrumented = args.get(4).map(String::as_str) != Some("product");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(archive).map_err(|e| e.to_string())?;
    let mut library =
        module_engine_content::ContentLibrary::new(fox_path.parent().ok_or("Fox parent")?)?;
    let fox = fox_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Fox name")?;
    let root = std::path::PathBuf::from(
        std::env::var_os("MODULE_ENGINE_RESOURCE_ROOT").ok_or("root required")?,
    );
    let mut renderer = VulkanRenderer::new_at(root).map_err(|e| e.to_string())?;
    if !renderer.capabilities().hiz_occlusion_culling {
        return Err("native Hi-Z capability required".into());
    }
    renderer.set_culling_stats(true);
    renderer.set_frame_profiling(true);
    let size = [1920, 1080];
    let mut results = Vec::new();
    let mut pixels_equal = true;
    let mut refs = std::fs::File::create(out.join("records.jsonl")).map_err(|e| e.to_string())?;
    for (variant, index) in [
        ("mixed", 0),
        ("mixed", 3),
        ("mixed", 6),
        ("mixed", 9),
        ("opaque", 3),
        ("zero", 0),
        ("complex", 3),
        ("thin", 3),
        ("edge", 3),
        ("crowded256", 3),
        ("crowded257", 3),
    ] {
        let sample = &route()[index];
        let mut snapshot = scene(
            sample.tick,
            if matches!(
                variant,
                "complex" | "thin" | "edge" | "crowded256" | "crowded257"
            ) {
                "opaque"
            } else {
                variant
            },
            &mut library,
            fox,
        )?;
        if variant.starts_with("crowded") {
            let count = if variant == "crowded256" { 256 } else { 257 };
            let originals = snapshot.items.clone();
            let extra = count - originals.len();
            snapshot.items.extend(
                originals
                    .iter()
                    .cycle()
                    .take(extra)
                    .cloned()
                    .enumerate()
                    .map(|(i, mut item)| {
                        item.id = 10000 + i as u64;
                        item
                    }),
            );
        }
        if variant == "complex" {
            for id in [82, 83] {
                let old = snapshot.items.iter_mut().find(|x| x.id == id).unwrap();
                let mut detailed = box_item(
                    id,
                    [old.model[0][3], old.model[1][3], old.model[2][3]],
                    [old.model[0][0], old.model[1][1], old.model[2][2]],
                    old.color,
                    16,
                );
                std::mem::swap(old, &mut detailed);
            }
        }
        if variant == "thin" {
            for x in snapshot
                .items
                .iter_mut()
                .filter(|x| [82, 83].contains(&x.id))
            {
                x.model[2][2] = 0.00001;
            }
        }
        if variant == "edge" {
            for x in snapshot
                .items
                .iter_mut()
                .filter(|x| [82, 83].contains(&x.id))
            {
                x.model[0][3] *= 2.;
            }
        }
        let camera = if variant == "zero" {
            Camera {
                yaw: 0.,
                pitch: 0.,
                distance: 25.,
                target: [0.; 3],
            }
        } else {
            sample.camera
        };
        let input_sha = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).map_err(|e| e.to_string())?)
        );
        let object_map: Vec<_> = snapshot
            .items
            .iter()
            .map(|x| serde_json::json!({"id":x.id,"indices":x.mesh.triangles.len()*3}))
            .collect();
        for ao in [false, true] {
            let mut graph = default_graph(RenderPath::Forward);
            if !ao {
                if module_engine_vulkan::remove_pass_with_bypass(&mut graph, "ao").is_none() {
                    return Err("AO bypass absent".into());
                }
            }
            let mut resident = ResidentScene::default();
            resident.apply(SceneUpdate::Reset {
                revision: 0,
                snapshot: snapshot.clone(),
            })?;
            let mut reference: Option<Vec<u8>> = None;
            // Six balanced rounds, 8 warmups and 64 uninterrupted timed frames.
            // Correctness-only edge cases use one round, 3 warmups and 1 frame.
            let timing = !matches!(
                variant,
                "complex" | "thin" | "edge" | "crowded256" | "crowded257"
            ) && ao;
            for round in 0..if timing { if pilot { 3 } else { 6 } } else { 1 } {
                let mut modes = vec![
                    ("off", SceneCulling::Off, 0),
                    ("frustum", SceneCulling::Frustum, 0),
                    ("legacy_hiz", SceneCulling::HiZ, 2),
                    ("prior_hiz", SceneCulling::HiZ, 8),
                    ("hi_z", SceneCulling::HiZ, 0),
                ];
                if round % 2 == 1 {
                    modes.reverse();
                }
                for (name, mode, legacy) in modes {
                    if legacy != 0 && !instrumented {
                        continue;
                    }
                    renderer.set_hiz_probe_flags(legacy);
                    renderer.set_scene_culling(mode);
                    for _ in 0..if timing && !pilot { 8 } else { 3 } {
                        renderer
                            .render_scene(
                                SceneInput::Retained(&mut resident),
                                camera,
                                size[0],
                                size[1],
                                &graph,
                                &BTreeMap::new(),
                                &RenderOverrides::default(),
                            )
                            .map_err(|e| e.to_string())?;
                    }
                    let mut rows = Vec::new();
                    let mut last = None;
                    for _ in 0..if timing {
                        if pilot { 8 } else { 64 }
                    } else {
                        1
                    } {
                        let start = Instant::now();
                        let frame = renderer
                            .render_scene(
                                SceneInput::Retained(&mut resident),
                                camera,
                                size[0],
                                size[1],
                                &graph,
                                &BTreeMap::new(),
                                &RenderOverrides::default(),
                            )
                            .map_err(|e| e.to_string())?;
                        rows.push(serde_json::json!({"synchronous_ms":start.elapsed().as_secs_f64()*1000.,"work":renderer.last_frame_work(),"timings":frame.timings}));
                        last = Some(frame.rgba);
                    }
                    let rgba = last.unwrap();
                    if reference.is_none() {
                        reference = Some(rgba.clone());
                    }
                    let different = reference
                        .as_ref()
                        .unwrap()
                        .chunks_exact(4)
                        .zip(rgba.chunks_exact(4))
                        .filter(|(a, b)| a != b)
                        .count();
                    pixels_equal &= different == 0;
                    let png = capture(archive, &rgba, size)?;
                    let trace =
                        out.join(format!("trace-{variant}-{index}-{ao}-{round}-{name}.json"));
                    renderer.set_hiz_probe_flags(legacy | 4);
                    let traced = renderer
                        .render_scene(
                            SceneInput::Retained(&mut resident),
                            camera,
                            size[0],
                            size[1],
                            &graph,
                            &BTreeMap::new(),
                            &RenderOverrides::default(),
                        )
                        .map_err(|e| e.to_string())?;
                    renderer.set_hiz_probe_flags(legacy);
                    if instrumented && mode != SceneCulling::Off {
                        std::fs::write(
                            &trace,
                            serde_json::to_vec(&renderer.hiz_probe_visibility()).unwrap(),
                        )
                        .map_err(|e| e.to_string())?;
                    }
                    let trace_equal = traced.rgba == rgba;
                    pixels_equal &= trace_equal;
                    let record = serde_json::json!({"variant":variant,"sample":sample,"ao":ao,"round":round,"requested":name,"input_sha256":input_sha,"objects":object_map,"image":png,"different_pixels_from_first_off":different,"trace_image_equal":trace_equal,"trace":if !instrumented || mode==SceneCulling::Off {None}else{Some(trace)},"samples":rows});
                    serde_json::to_writer(&mut refs, &record).map_err(|e| e.to_string())?;
                    writeln!(&mut refs).map_err(|e| e.to_string())?;
                    refs.flush().map_err(|e| e.to_string())?;
                    results.push(record);
                }
            }
        }
    }
    // One continuously updated ResidentScene, forward/reverse camera route,
    // live Fox poses and a moving occluder. No recreation between positions.
    let mut resident = ResidentScene::default();
    let mut revision = 0;
    let mut transitions = Vec::new();
    for index in (0..13).chain((0..12).rev()) {
        let tick = 240 + revision * 10;
        let mut snapshot = scene(tick, "mixed", &mut library, fox)?;
        snapshot
            .items
            .iter_mut()
            .find(|x| x.id == 82)
            .unwrap()
            .model[0][3] += ((revision as f32) * 0.3).sin() * 2.;
        if revision == 0 {
            resident.apply(SceneUpdate::Reset {
                revision,
                snapshot: snapshot.clone(),
            })?;
        } else {
            let changes: Vec<_> = snapshot
                .items
                .iter()
                .map(|x| module_engine_core::SceneChange {
                    id: x.id,
                    kind: module_engine_core::SceneChangeKind::Edited {
                        moved: true,
                        mesh_changed: true,
                        material_changed: false,
                    },
                    items: std::slice::from_ref(x),
                })
                .collect();
            resident.apply(SceneUpdate::Delta {
                base: revision - 1,
                revision,
                time: snapshot.time,
                lights: &snapshot.lights,
                environment: None,
                changes: &changes,
            })?;
        }
        let camera = route()[index].camera;
        let mut reference = None;
        for (name, mode) in [
            ("off", SceneCulling::Off),
            ("frustum", SceneCulling::Frustum),
            ("hi_z", SceneCulling::HiZ),
        ] {
            renderer.set_hiz_probe_flags(0);
            renderer.set_scene_culling(mode);
            let mut graph = default_graph(RenderPath::Forward);
            // AO-free exact control isolates visibility from the independently
            // reproduced stochastic numerical variation of original SSAO.
            if module_engine_vulkan::remove_pass_with_bypass(&mut graph, "ao").is_none() {
                return Err("AO bypass absent".into());
            }
            let frame = renderer
                .render_scene(
                    SceneInput::Retained(&mut resident),
                    camera,
                    size[0],
                    size[1],
                    &graph,
                    &BTreeMap::new(),
                    &RenderOverrides::default(),
                )
                .map_err(|e| e.to_string())?;
            if reference.is_none() {
                reference = Some(frame.rgba.clone());
            }
            let equal = reference.as_ref().unwrap() == &frame.rgba;
            pixels_equal &= equal;
            transitions.push(serde_json::json!({"revision":revision,"tick":tick,"camera":camera,"requested":name,"equal_off":equal,"image":capture(archive,&frame.rgba,size)?,"work":renderer.last_frame_work()}));
        }
        revision += 1;
    }
    std::fs::write(
        out.join("transitions.json"),
        serde_json::to_vec_pretty(&transitions).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(out.join("result.json"),serde_json::to_vec(&serde_json::json!({"schema":"hiz-seed-selection-v1","adapter":renderer.device_name(),"capabilities":renderer.capabilities(),"instrumented":instrumented,"scope":"renderer-only synchronous, no Player/presentation/FPS acceptance; no hashing/disk between measured frames; trace outside timings","size":size,"pixels_equal":pixels_equal,"records":results})).unwrap()).map_err(|e|e.to_string())?;
    Ok(())
}
