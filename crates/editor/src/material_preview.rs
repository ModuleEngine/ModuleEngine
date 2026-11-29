use eframe::egui;
use module_engine_content::ContentLibrary;
use module_engine_core::{
    Camera, EnvironmentSource, Frame, HdrPanorama, MaterialAsset, Mesh, RenderEnvironment,
    RenderItem, RenderOverrides, SceneSnapshot, identity_matrix,
};
use module_engine_vulkan::{RenderPath, VulkanRenderer, default_graph};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    f32::consts::{PI, TAU},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

const EDGE: usize = 192;

pub(crate) struct MaterialPreview {
    backend: PathBuf,
    worker: Option<Worker>,
    attempted: Option<PreviewInput>,
    pending: bool,
    texture: Option<egui::TextureHandle>,
    error: Option<String>,
}

impl MaterialPreview {
    #[cfg(feature = "verification")]
    pub(crate) fn has_current_texture(&self) -> bool {
        self.texture.is_some() && !self.pending && self.error.is_none()
    }

    #[cfg(feature = "verification")]
    pub(crate) fn capture_status(&self) -> Result<bool, &str> {
        match self.error.as_deref() {
            Some(error) => Err(error),
            None => Ok(self.has_current_texture()),
        }
    }

    pub(crate) fn new(backend: PathBuf) -> Self {
        Self {
            backend,
            worker: None,
            attempted: None,
            pending: false,
            texture: None,
            error: None,
        }
    }

    pub(crate) fn update(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        value: &Value,
        manifest: &Value,
    ) {
        let input = match PreviewInput::new(value, manifest) {
            Ok(input) => input,
            Err(error) => {
                self.attempted = None;
                self.error = Some(error);
                return;
            }
        };
        let worker = self.worker.get_or_insert_with(|| {
            Worker::start(ctx.clone(), root.to_owned(), self.backend.clone())
        });
        if self.pending {
            match worker.results.try_recv() {
                Ok(result) => {
                    self.pending = false;
                    if self.attempted.as_ref() == Some(&input) {
                        match result {
                            Ok(frame) => {
                                let image = egui::ColorImage::from_rgba_unmultiplied(
                                    [frame.width, frame.height],
                                    &frame.rgba,
                                );
                                if let Some(texture) = &mut self.texture {
                                    texture.set(image, egui::TextureOptions::LINEAR);
                                } else {
                                    self.texture = Some(ctx.load_texture(
                                        "material-sphere",
                                        image,
                                        egui::TextureOptions::LINEAR,
                                    ));
                                }
                                self.error = None;
                            }
                            Err(error) => self.error = Some(error),
                        }
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = false;
                    self.error = Some("Material preview stopped".into());
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => return,
            }
        }
        if self.attempted.as_ref() != Some(&input) {
            self.attempted = Some(input.clone());
            self.pending = worker.jobs.send(input).is_ok();
            self.error = (!self.pending).then(|| "Material preview stopped".into());
            ctx.request_repaint();
        }
    }

    pub(crate) fn show(&self, ui: &mut egui::Ui, edge: f32) -> egui::Rect {
        let size = egui::Vec2::splat(edge);
        if let Some(texture) = &self.texture {
            ui.image((texture.id(), size))
                .on_hover_text("Material sphere under studio lighting")
                .rect
        } else {
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, 4., ui.visuals().extreme_bg_color);
            rect
        }
    }

    pub(crate) fn show_status(&self, ui: &mut egui::Ui) {
        if self.pending {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Updating preview…");
            });
        } else if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, "Preview unavailable")
                .on_hover_text(error);
        } else {
            ui.weak("Studio lighting");
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct PreviewInput {
    bytes: Vec<u8>,
    aliases: BTreeMap<String, String>,
    texture_revisions: BTreeMap<String, String>,
}

impl PreviewInput {
    fn new(value: &Value, manifest: &Value) -> Result<Self, String> {
        let bytes = serde_json::to_vec(value).map_err(|error| error.to_string())?;
        let material = MaterialAsset::parse(&bytes)?;
        let assets = manifest["assets"].as_object();
        let mut aliases = BTreeMap::new();
        let mut texture_revisions = BTreeMap::new();
        for (_, reference) in material.textures() {
            let asset = if let Some(id) = reference.strip_prefix("asset://") {
                let entry = assets.and_then(|assets| assets.get(id));
                if let Some(path) = entry.and_then(|asset| asset["path"].as_str()) {
                    aliases.insert(id.to_owned(), path.to_owned());
                }
                entry
            } else {
                assets.and_then(|assets| assets.values().find(|asset| asset["path"] == reference))
            };
            if let Some(hash) = asset.and_then(|asset| asset["sha256"].as_str()) {
                texture_revisions.insert(reference.to_owned(), hash.to_owned());
            }
        }
        Ok(Self {
            bytes,
            aliases,
            texture_revisions,
        })
    }
}

struct Worker {
    jobs: mpsc::SyncSender<PreviewInput>,
    results: mpsc::Receiver<Result<Frame, String>>,
}

impl Worker {
    fn start(ctx: egui::Context, root: PathBuf, backend: PathBuf) -> Self {
        let (jobs, incoming) = mpsc::sync_channel::<PreviewInput>(1);
        let (outgoing, results) = mpsc::channel();
        std::thread::spawn(move || {
            let mut studio = None;
            while let Ok(input) = incoming.recv() {
                let result = (|| {
                    if studio.is_none() {
                        studio = Some(Studio::new(&root, &backend)?);
                    }
                    studio.as_mut().unwrap().render(input)
                })();
                if outgoing.send(result).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Self { jobs, results }
    }
}

struct Studio {
    content: ContentLibrary,
    renderer: VulkanRenderer,
    scene: SceneSnapshot,
    texture_revisions: BTreeMap<String, String>,
}

#[cfg(feature = "verification")]
pub(crate) fn capture_draft(
    root: &Path,
    backend: &Path,
    draft: &Value,
    manifest: &Value,
) -> Result<(String, Frame), String> {
    let mut studio = Studio::new(root, backend)?;
    let frame = studio.render(PreviewInput::new(draft, manifest)?)?;
    Ok((studio.renderer.device_name().to_owned(), frame))
}

impl Studio {
    fn new(root: &Path, backend: &Path) -> Result<Self, String> {
        if crate::host::registry_at(backend)?
            .descriptor("gpu.forward")
            .is_none()
        {
            return Err("The selected Engine has no Vulkan Forward renderer".into());
        }
        Ok(Self {
            content: ContentLibrary::new(root)?,
            renderer: VulkanRenderer::new_at(backend.to_owned())
                .map_err(|error| error.to_string())?,
            scene: SceneSnapshot {
                items: vec![RenderItem {
                    id: 1,
                    mesh: sphere(),
                    model: identity_matrix(),
                    color: [255; 4],
                    material: Default::default(),
                }],
                environment: Some(studio_environment()),
                ..Default::default()
            },
            texture_revisions: BTreeMap::new(),
        })
    }

    fn render(&mut self, input: PreviewInput) -> Result<Frame, String> {
        self.content.set_asset_paths(input.aliases);
        if self.texture_revisions != input.texture_revisions {
            self.content.invalidate();
            self.texture_revisions = input.texture_revisions;
        }
        self.scene.items[0].material = self.content.preview_material(&input.bytes)?;
        self.renderer
            .render(
                &self.scene,
                Camera {
                    yaw: 0.45,
                    pitch: 0.2,
                    distance: 3.,
                    target: [0.; 3],
                },
                EDGE,
                EDGE,
                &default_graph(RenderPath::Forward),
                &BTreeMap::new(),
                &RenderOverrides {
                    enabled: BTreeMap::from([("ao".into(), false)]),
                    ..Default::default()
                },
            )
            .map_err(|error| error.to_string())
    }
}

fn sphere() -> Mesh {
    const LATITUDE: usize = 32;
    const LONGITUDE: usize = 48;
    let mut mesh = Mesh::default();
    for row in 0..=LATITUDE {
        let v = row as f32 / LATITUDE as f32;
        let (radius, height) = (v * PI).sin_cos();
        for column in 0..=LONGITUDE {
            let u = column as f32 / LONGITUDE as f32;
            let (z, x) = (u * TAU).sin_cos();
            let normal = [radius * x, height, radius * z];
            mesh.vertices.push(normal);
            mesh.normals.push(normal);
            mesh.texcoords.push([u, v]);
            mesh.tangents.push([-z, 0., x, 1.]);
        }
    }
    let stride = LONGITUDE + 1;
    for row in 0..LATITUDE {
        for column in 0..LONGITUDE {
            let a = row * stride + column;
            if row > 0 {
                mesh.triangles.push([a, a + 1, a + stride]);
            }
            if row + 1 < LATITUDE {
                mesh.triangles.push([a + 1, a + stride + 1, a + stride]);
            }
        }
    }
    mesh
}

fn studio_environment() -> RenderEnvironment {
    const WIDTH: u32 = 128;
    const HEIGHT: u32 = 64;
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT) as usize);
    for row in 0..HEIGHT {
        let (radius, y) = ((row as f32 + 0.5) * PI / HEIGHT as f32).sin_cos();
        for column in 0..WIDTH {
            let (z, x) = (((column as f32 + 0.5) / WIDTH as f32 - 0.5) * TAU).sin_cos();
            let [x, z] = [radius * x, radius * z];
            let key = (28. * (-0.48 * x + 0.64 * y + 0.60 * z - 1.)).exp() * 8.;
            let fill = (10. * (0.80 * x + 0.32 * y + 0.51 * z - 1.)).exp() * 1.8;
            pixels.push([
                0.035 + key + fill,
                0.035 + 0.97 * key + fill,
                0.035 + 0.90 * key + 1.12 * fill,
            ]);
        }
    }
    RenderEnvironment {
        source: EnvironmentSource::Panorama(Arc::new(HdrPanorama {
            width: WIDTH,
            height: HEIGHT,
            pixels,
        })),
        intensity: 1.,
        rotation_degrees: 0.,
    }
}
