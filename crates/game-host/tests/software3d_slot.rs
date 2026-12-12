//! Exercises the stock Software3D slot without installing a Vulkan provider.
use module_engine_core::{
    AuthoredObject, Camera, CompositionContext, Frame, GameProject, GraphDocument, ModuleRegistry,
    RenderCommand, RenderOverrides, RendererDelivery, RendererError, SceneSync, SceneUpdate,
    SdkIdentity, SystemRegistry, Transform, WorldKind, WorldObject, demo_document, render_scene,
};
use module_engine_host::{GameHost, HostOptions, RenderMode};
use serde_json::json;

const SIZE: (usize, usize) = (96, 64);
const RENDERER: &str = "render.software3d";

fn fixture() -> (GraphDocument, CompositionContext) {
    let composition =
        CompositionContext::new(ModuleRegistry::builtin(), SystemRegistry::builtin()).unwrap();
    let mut document = demo_document(WorldKind::Ecs);
    document.custom_sources.clear();
    document.root.nodes.retain(|node| {
        matches!(
            node.id.as_str(),
            "world" | "extract" | "renderer" | "viewport"
        )
    });
    document
        .root
        .edges
        .retain(|edge| matches!(edge.from_node.as_str(), "world" | "extract" | "renderer"));
    let mut game = GameProject::empty();
    game.scenes
        .get_mut("empty")
        .unwrap()
        .objects
        .push(AuthoredObject::new(WorldObject {
            id: 41,
            parent: None,
            transform: Transform::default(),
            color: [200, 120, 50, 255],
        }));
    document.game = Some(game);
    let profile = document.engine_lock.as_ref().unwrap().profile.clone();
    composition
        .capture_lock(&document, profile, Some(SdkIdentity::current()))
        .unwrap()
        .apply_to(&mut document);
    (document, composition)
}

fn build(document: GraphDocument, composition: CompositionContext) -> GameHost {
    GameHost::build(
        document,
        composition,
        HostOptions {
            asset_root: env!("CARGO_MANIFEST_DIR").into(),
            backend_root: None,
            compile_root: None,
            render: RenderMode::Graph,
            services: Default::default(),
            script_runtimes: Default::default(),
            services_enabled: false,
        },
        None,
    )
    .unwrap()
}

fn assert_cpu_frame(frame: &Frame, reference: &Frame) {
    assert!(frame.is_valid());
    assert_eq!((frame.width, frame.height), SIZE);
    assert!(frame.gpu.is_none());
    assert_eq!(frame.stats.objects, 1);
    assert!(frame.stats.shaded_pixels > 0);
    assert_eq!(frame.rgba, reference.rgba);
}

#[test]
fn software3d_slot_publishes_visible_cpu_frames_through_host() {
    let (document, composition) = fixture();
    let route = composition.modules.render_route(&document).unwrap();
    assert_eq!(route.renderer.module, RENDERER);
    assert_eq!(route.world.module, "world.ecs");

    let mut host = build(document, composition);
    assert_eq!(host.device, "CPU / Software3D");
    let (width, height) = SIZE;
    let snapshot = host.author_snapshot().unwrap();
    assert_eq!(
        snapshot
            .items
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        [41]
    );
    // Isolate the slot and scene routing from the rasterizer: compare with
    // direct rasterization of the same authored scene and verify visible coverage.
    let reference = render_scene(&snapshot, width, height, host.camera);
    assert_cpu_frame(&host.render(width, height).unwrap(), &reference);
    let scene = host.render_presented(width, height).unwrap().unwrap();
    assert_cpu_frame(&scene, &reference);
    assert_eq!(host.last_presented_camera(), Some(host.camera));
    assert!(!host.has_pending_presentation());

    let game = host
        .try_render_interpolated(width, height, 1.)
        .unwrap()
        .unwrap();
    assert_cpu_frame(&game.frame, &reference);
    assert_eq!(game.provenance.current_tick, host.session.state().tick);
    assert!(!host.has_pending_presentation());
}

#[test]
fn software3d_slot_reports_its_optional_capabilities() {
    let (document, composition) = fixture();
    let modules = &composition.modules;
    let node = modules.render_route(&document).unwrap().renderer;
    let adapter = modules.renderer_adapter(RENDERER).unwrap();
    assert!(adapter.graph_presets().is_empty());
    assert!(!adapter.prepares_in_background());
    assert!(adapter.create_material_preview().unwrap().is_none());
    assert_eq!(adapter.delivery(), RendererDelivery::default());
    assert!(adapter.control_targets(node, &document).unwrap().is_none());

    let mut renderer = modules.create_renderer(node, &document).unwrap();
    let camera = Camera::default();
    let (width, height) = SIZE;
    let empty = RenderOverrides::default();
    renderer.validate_overrides(&empty).unwrap();
    assert_eq!(renderer.scene_sync(), SceneSync::SnapshotOnly);
    assert!(matches!(
        renderer.update_scene(SceneUpdate::Reset {
            revision: 1,
            snapshot: Default::default()
        }),
        Err(RendererError::Unsupported(_))
    ));
    assert!(matches!(
        renderer.render_retained_presented(camera, width, height, &empty),
        Err(RendererError::Unsupported(_))
    ));
    assert!(matches!(
        renderer.poll_presented(1),
        Err(RendererError::Unsupported(_))
    ));

    for command in [
        RenderCommand::SetParameter {
            pass: "rasterizer".into(),
            name: "gain".into(),
            value: json!(1),
        },
        RenderCommand::SetEnabled {
            pass: "rasterizer".into(),
            enabled: false,
        },
        RenderCommand::ClearResource {
            name: "frame".into(),
            value: [0.; 4],
        },
    ] {
        let mut controls = RenderOverrides::default();
        controls.apply_commands(&[command]).unwrap();
        assert!(matches!(
            renderer.validate_overrides(&controls),
            Err(RendererError::Unsupported(_))
        ));
        assert!(matches!(
            modules.validate_renderer_controls(node, &document, &controls),
            Err(RendererError::Unsupported(_))
        ));
    }
}

#[test]
fn software3d_slot_rejects_edited_pass_and_preserves_the_accepted_frame() {
    let (document, composition) = fixture();
    let mut candidate = document.clone();
    let graph = candidate
        .root
        .nodes
        .iter_mut()
        .find(|node| node.module == RENDERER)
        .unwrap()
        .subgraph
        .as_mut()
        .unwrap();
    graph
        .nodes
        .iter_mut()
        .find(|node| node.id == "rasterizer")
        .unwrap()
        .params = json!({"unsupported": true});

    let mut host = build(document.clone(), composition);
    let (width, height) = SIZE;
    let accepted = host.render_presented(width, height).unwrap().unwrap();
    let revision = host.last_presented_revision().unwrap();
    let before = host.session.state().world.objects_snapshot();
    let error = host.sync_document(&candidate).unwrap_err();

    assert!(
        error.contains("render.rasterize") && error.contains("unsupported"),
        "{error}"
    );
    assert_eq!(host.accepted_document(), &document);
    assert_eq!(host.session.state().world.objects_snapshot(), before);
    assert_eq!(host.last_presented_revision(), Some(revision));
    assert_eq!(host.device, "CPU / Software3D");
    let next = host.render_presented(width, height).unwrap().unwrap();
    assert_cpu_frame(&next, &accepted);
}
