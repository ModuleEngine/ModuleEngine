//! Compare deterministic offscreen history sequences across renderer revisions.
use module_engine_core::{
    Camera, Graph, ObjectsWorld, RenderOverrides, SceneSnapshot, SceneUpdate, WorldProvider,
    make_edge, make_node,
};
use module_engine_vulkan::{
    RenderPath, ResidentScene, SceneInput, VulkanRenderer, default_graph, precompile_graph_at,
    shader_performance, temporal_graph,
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const SIZE: [usize; 2] = [112, 84];

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, mode] = args.as_slice() else {
        return Err("Expected resource root, new output directory and author or sealed".into());
    };
    let root = PathBuf::from(root);
    let output = PathBuf::from(output);
    let sealed = match mode.to_str() {
        Some("author") => false,
        Some("sealed") => true,
        _ => return Err("Expected author or sealed".into()),
    };
    fs::create_dir(&output)?;
    let before = shader_performance().dxc_invocations;
    let mut report = BTreeMap::new();
    for kind in ["taa", "exposure"] {
        let taa = kind == "taa";
        let path = output.join(kind);
        fs::create_dir(&path)?;
        let (graph, resource_root) = if sealed {
            let package = root.join(kind);
            let graph = serde_json::from_slice(&fs::read(package.join("graph.json"))?)?;
            (graph, package)
        } else {
            let graph = if taa {
                temporal_graph(RenderPath::Forward)
            } else {
                exposure_graph()
            };
            let package = output.join("packages").join(kind);
            precompile_graph_at(&graph, &BTreeMap::new(), &root, &package)?;
            fs::write(
                package.join("graph.json"),
                serde_json::to_vec_pretty(&graph)?,
            )?;
            (graph, root.clone())
        };
        let fixture = Fixture {
            root: &resource_root,
            out: &path,
            taa,
            graph,
        };
        report.insert(kind, fixture.run()?);
    }
    let dxc = shader_performance().dxc_invocations - before;
    if sealed {
        assert_eq!(dxc, 0, "sealed history graphs must not compile HLSL");
    }
    fs::write(
        output.join("report.json"),
        serde_json::to_vec_pretty(&json!({
            "cases": report, "dxc_invocations": dxc
        }))?,
    )?;
    Ok(())
}

struct Fixture<'a> {
    root: &'a Path,
    out: &'a Path,
    taa: bool,
    graph: Graph,
}

impl Fixture<'_> {
    fn run(&self) -> Result<serde_json::Value> {
        let mut renderer = self.renderer()?;
        let mut control = self.renderer()?;
        let mut frame = Frame::new(self.graph.clone());
        let initial = frame.render(&mut renderer)?;
        assert!(initial == frame.render(&mut control)?);
        self.record("initial", &initial)?;

        frame.advance(self.taa);
        let accumulated = frame.render(&mut renderer)?;
        assert!(accumulated == frame.render(&mut control)?);
        let cold = frame.render(&mut self.renderer()?)?;
        assert!(
            accumulated != cold,
            "fixture must distinguish warm and cold history"
        );
        self.record("accumulated", &accumulated)?;
        self.record("accumulated-cold-control", &cold)?;

        let pass = if self.taa { "taa" } else { "meter" };
        let mut invalid = frame.graph.clone();
        invalid
            .edges
            .retain(|edge| edge.to_node != pass || edge.to_port != "color");
        let error = renderer
            .prepare(&invalid, &BTreeMap::new())
            .expect_err("missing color must be refused");
        assert!(
            error
                .to_string()
                .contains(&format!("GPU pass {pass} missing input color"))
        );
        frame.advance(self.taa);
        let after = frame.render(&mut renderer)?;
        let uninterrupted = frame.render(&mut control)?;
        assert!(after == uninterrupted, "rejection changed accepted history");
        assert!(
            after != frame.render(&mut self.renderer()?)?,
            "rejection test needs a visible history contribution"
        );
        self.record("after-refusal", &after)?;

        for reset in ["disable", "resize", "rewind", "input", "owner"] {
            let mut renderer = self.renderer()?;
            let mut frame = Frame::new(self.graph.clone());
            frame.render(&mut renderer)?;
            frame.advance(self.taa);
            match reset {
                "disable" => {
                    frame.overrides.enabled.insert(pass.into(), false);
                    let disabled = frame.render(&mut renderer)?;
                    assert!(disabled == frame.render(&mut self.renderer()?)?);
                    self.record("disabled", &disabled)?;
                    frame.overrides.enabled.clear();
                    frame.advance(self.taa);
                }
                "resize" => frame.size = [128, 92],
                "rewind" => frame.scene.time = 0.25,
                "input" => rename(&mut frame.graph, if self.taa { "tonemap" } else { "ao" }),
                "owner" => {
                    rename(&mut frame.graph, pass);
                    if let Some(params) = frame.overrides.parameters.remove(pass) {
                        frame.overrides.parameters.insert("renamed".into(), params);
                    }
                }
                _ => unreachable!(),
            }
            self.check_reset(reset, &frame, &mut renderer)?;
        }
        if self.taa {
            let mut renderer = self.renderer()?;
            let mut frame = Frame::new(self.graph.clone());
            frame.render(&mut renderer)?;
            frame.advance(true);
            frame.camera.yaw += 1.2;
            self.check_reset("camera-cut", &frame, &mut renderer)?;

            let mut renderer = self.renderer()?;
            let mut current = ResidentScene::default();
            current.apply(SceneUpdate::Reset {
                revision: 1,
                snapshot: frame.scene.clone(),
            })?;
            frame.render_resident(&mut renderer, &mut current)?;
            let mut replacement = ResidentScene::default();
            replacement.apply(SceneUpdate::Reset {
                revision: 1,
                snapshot: frame.scene.clone(),
            })?;
            let reset = frame.render_resident(&mut renderer, &mut replacement)?;
            let cold = frame.render_resident(&mut self.renderer()?, &mut replacement)?;
            assert!(
                reset == cold,
                "new retained scene must start without history"
            );
            self.record("scene-generation", &reset)?;

            frame.graph = default_graph(RenderPath::Forward);
            let stateless = frame.render(&mut renderer)?;
            assert!(stateless == frame.render(&mut renderer)?);
            assert!(stateless == frame.render(&mut self.renderer()?)?);
            self.record("stateless", &stateless)?;
        }
        Ok(json!({"adapter": renderer.device_name(), "rejection": error.to_string()}))
    }

    fn renderer(&self) -> Result<VulkanRenderer> {
        Ok(VulkanRenderer::new_at(self.root.to_owned())?)
    }

    fn check_reset(&self, name: &str, frame: &Frame, renderer: &mut VulkanRenderer) -> Result<()> {
        let reset = frame.render(renderer)?;
        let cold = frame.render(&mut self.renderer()?)?;
        assert!(reset == cold, "{name} must match a fresh history");
        self.record(name, &reset)
    }

    fn record(&self, name: &str, frame: &[u8]) -> Result<()> {
        Ok(fs::write(self.out.join(format!("{name}.rgba")), frame)?)
    }
}

struct Frame {
    graph: Graph,
    scene: SceneSnapshot,
    camera: Camera,
    size: [usize; 2],
    overrides: RenderOverrides,
}

impl Frame {
    fn new(graph: Graph) -> Self {
        let mut scene = ObjectsWorld::demo().snapshot();
        scene.time = 1.;
        Self {
            graph,
            scene,
            camera: Camera::default(),
            size: SIZE,
            overrides: RenderOverrides::default(),
        }
    }

    fn advance(&mut self, taa: bool) {
        self.scene.time += 1. / 60.;
        self.camera.yaw += 0.018;
        if !taa {
            self.overrides.parameters.insert(
                "meter".into(),
                BTreeMap::from([("target_luminance".into(), json!(4.0))]),
            );
        }
    }

    fn render_resident(
        &self,
        renderer: &mut VulkanRenderer,
        scene: &mut ResidentScene,
    ) -> Result<Vec<u8>> {
        self.render_input(renderer, SceneInput::Retained(scene))
    }

    fn render(&self, renderer: &mut VulkanRenderer) -> Result<Vec<u8>> {
        self.render_input(renderer, SceneInput::Snapshot(&self.scene))
    }

    fn render_input(
        &self,
        renderer: &mut VulkanRenderer,
        scene: SceneInput<'_>,
    ) -> Result<Vec<u8>> {
        let frame = renderer.render_scene(
            scene,
            self.camera,
            self.size[0],
            self.size[1],
            &self.graph,
            &BTreeMap::new(),
            &self.overrides,
        )?;
        assert!(frame.is_valid() && frame.stats.shaded_pixels > 100);
        Ok(frame.rgba)
    }
}

fn exposure_graph() -> Graph {
    let mut graph = default_graph(RenderPath::Forward);
    graph.nodes.push(make_node(
        "meter",
        "gpu.auto_exposure",
        "Exposure",
        [0.; 2],
        json!({"target_luminance": 0.1}),
    ));
    graph
        .edges
        .retain(|edge| edge.from_node != "ao" || edge.to_node != "tonemap");
    graph.edges.extend([
        make_edge("ao", "color", "meter", "color"),
        make_edge("meter", "color", "tonemap", "color"),
    ]);
    graph
}

fn rename(graph: &mut Graph, id: &str) {
    graph
        .nodes
        .iter_mut()
        .find(|node| node.id == id)
        .unwrap()
        .id = "renamed".into();
    for edge in &mut graph.edges {
        if edge.from_node == id {
            edge.from_node = "renamed".into();
        }
        if edge.to_node == id {
            edge.to_node = "renamed".into();
        }
    }
}
