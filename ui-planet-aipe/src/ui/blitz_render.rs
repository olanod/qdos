//! HTML/CSS rendering via Blitz engine.
//!
//! Architecture:
//! - Background thread: HTML parse → Stylo CSS → Taffy layout → paint into vello::Scene
//! - GPU render: vello::Renderer::render_to_texture
//! - The vello::Scene crosses threads as a plain command buffer (Send+Sync).

use anyrender_vello::VelloScenePainter;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use blitz_dom::DocumentConfig;
use blitz_html::HtmlDocument;
use blitz_traits::shell::{ColorScheme, Viewport};
use parley::FontContext;
use std::sync::{Mutex, mpsc};
use vello::peniko::color::AlphaColor;
use vello::{AaConfig, RenderParams, Renderer, RendererOptions, Scene};

/// Plugin that manages the async Blitz render pipeline with GPU rasterization.
pub struct BlitzPlugin;

impl Plugin for BlitzPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(BlitzAsync::new());
    }

    fn finish(&self, app: &mut App) {
        let render_device = app.world().resource::<RenderDevice>();
        let device = render_device.wgpu_device();
        let vello_renderer = Renderer::new(device, RendererOptions {
                num_init_threads: std::num::NonZeroUsize::new(1),
                ..Default::default()
            })
            .expect("failed to create Vello GPU renderer");
        app.insert_non_send_resource(GpuRenderer {
            vello: vello_renderer,
            render_tex: None,
            staging_buf: None,
            pixels: Vec::new(),
        });

        app.add_systems(Update, apply_blitz_results);
    }
}

// ── Background thread types ────────────────────────────────────────────────

struct RenderRequest {
    id: RenderId,
    html: String,
    width: u32,
    height: u32,
    scale: f32,
    /// Logical channel — drain keeps the latest request per channel.
    channel: u8,
}

struct SceneResult {
    id: RenderId,
    scene: Scene,
    width: u32,
    height: u32,
}

struct PendingRender {
    id: RenderId,
    handle: Handle<Image>,
}

/// Identifies a pending render request.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct RenderId(u64);

// ── BlitzAsync resource ────────────────────────────────────────────────────

/// Async Blitz renderer — background thread builds Scenes, GPU renders them.
#[derive(Resource)]
pub struct BlitzAsync {
    tx: mpsc::Sender<RenderRequest>,
    rx: Mutex<mpsc::Receiver<SceneResult>>,
    next_id: u64,
    pending: Vec<PendingRender>,
}

impl BlitzAsync {
    fn new() -> Self {
        let (req_tx, req_rx) = mpsc::channel::<RenderRequest>();
        let (res_tx, res_rx) = mpsc::channel::<SceneResult>();

        std::thread::Builder::new()
            .name("blitz-layout".into())
            .spawn(move || Self::layout_thread(req_rx, res_tx))
            .expect("failed to spawn blitz layout thread");

        Self {
            tx: req_tx,
            rx: Mutex::new(res_rx),
            next_id: 0,
            pending: Vec::new(),
        }
    }

    fn layout_thread(req_rx: mpsc::Receiver<RenderRequest>, res_tx: mpsc::Sender<SceneResult>) {
        let mut font_ctx = FontContext::default();
        // Register custom fonts so Blitz/Parley can resolve them by family name.
        for path in [
            "assets/fonts/jetbrains_mono.ttf",
            "assets/fonts/phosphor.ttf",
        ] {
            if let Ok(data) = std::fs::read(path) {
                font_ctx
                    .collection
                    .register_fonts(parley::fontique::Blob::new(std::sync::Arc::new(data)), None);
            }
        }
        let mut scene = Scene::new();

        for req in req_rx.iter() {
            // Drain queued requests — keep latest per channel.
            let mut by_channel = std::collections::BTreeMap::<u8, RenderRequest>::new();
            by_channel.insert(req.channel, req);
            while let Ok(newer) = req_rx.try_recv() {
                by_channel.insert(newer.channel, newer);
            }

            for (_ch, req) in by_channel {
                let pw = (req.width as f32 * req.scale) as u32;
                let ph = (req.height as f32 * req.scale) as u32;

                let viewport = Viewport::new(pw, ph, req.scale, ColorScheme::Light);
                let config = DocumentConfig {
                    viewport: Some(viewport),
                    font_ctx: Some(font_ctx.clone()),
                    ..Default::default()
                };

                let mut doc = HtmlDocument::from_html(&req.html, config);
                doc.resolve(0.0);

                scene.reset();
                {
                    let mut painter = VelloScenePainter::new(&mut scene);
                    blitz_paint::paint_scene(&mut painter, &doc, req.scale as f64, pw, ph);
                }

                let _ = res_tx.send(SceneResult {
                    id: req.id,
                    scene: scene.clone(),
                    width: pw,
                    height: ph,
                });
            }
        }
    }

    /// Submit an HTML render request. Returns a handle to the image that will be
    /// populated when GPU rendering completes.
    pub fn request_render(
        &mut self,
        html: String,
        width: u32,
        height: u32,
        scale: f32,
        images: &mut Assets<Image>,
        existing_handle: Option<&Handle<Image>>,
    ) -> Handle<Image> {
        self.request_render_ch(html, width, height, scale, images, existing_handle, 0)
    }

    /// Like `request_render` but on a specific channel.
    /// The layout thread keeps the latest request per channel when draining.
    pub fn request_render_ch(
        &mut self,
        html: String,
        width: u32,
        height: u32,
        scale: f32,
        images: &mut Assets<Image>,
        existing_handle: Option<&Handle<Image>>,
        channel: u8,
    ) -> Handle<Image> {
        let id = RenderId(self.next_id);
        self.next_id += 1;

        let _ = self.tx.send(RenderRequest {
            id,
            html,
            width,
            height,
            scale,
            channel,
        });

        let handle = existing_handle.cloned().unwrap_or_else(|| {
            let mut placeholder = Image::new(
                Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                vec![0, 0, 0, 0],
                TextureFormat::Rgba8Unorm,
                default(),
            );
            placeholder.texture_descriptor.usage =
                TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
            images.add(placeholder)
        });

        self.pending.retain(|p| p.handle != handle);
        self.pending.push(PendingRender {
            id,
            handle: handle.clone(),
        });

        handle
    }
}

// ── GPU renderer ───────────────────────────────────────────────────────────

/// NonSend resource: Vello GPU renderer + cached GPU resources for readback.
struct GpuRenderer {
    vello: Renderer,
    /// Cached render target (texture, view, width, height). Reused when dims match.
    render_tex: Option<(wgpu::Texture, wgpu::TextureView, u32, u32)>,
    /// Cached staging buffer (buffer, capacity). Reused when large enough.
    staging_buf: Option<(wgpu::Buffer, u64)>,
    /// Reusable pixel buffer to avoid per-frame heap allocation.
    pixels: Vec<u8>,
}

/// GPU-render a Vello scene and produce a Bevy Image.
///
/// Takes individual fields of GpuRenderer to satisfy the borrow checker —
/// we need `&mut vello` for rendering and `&mut pixels` for readback simultaneously,
/// which isn't possible through `&mut self` methods.
fn gpu_render(
    GpuRenderer {
        vello,
        render_tex,
        staging_buf,
        pixels,
    }: &mut GpuRenderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    result: &SceneResult,
) -> Option<Image> {
    let w = result.width;
    let h = result.height;

    // Ensure render texture exists with correct dimensions.
    if render_tex.as_ref().is_none_or(|c| c.2 != w || c.3 != h) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("blitz_render"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        *render_tex = Some((texture, view, w, h));
    }
    let (tex, view, _, _) = render_tex.as_ref().unwrap();

    // GPU render the Vello scene.
    let params = RenderParams {
        base_color: AlphaColor::TRANSPARENT,
        width: w,
        height: h,
        antialiasing_method: AaConfig::Area,
    };
    if let Err(e) = vello.render_to_texture(device, queue, &result.scene, view, &params) {
        warn!("Vello GPU render failed: {e}");
        return None;
    }

    // Readback: copy GPU texture → staging buffer → CPU pixels.
    let bytes_per_row = w * 4;
    let padded_bytes_per_row = (bytes_per_row + 255) & !255;
    let buf_size = (padded_bytes_per_row * h) as u64;

    // Ensure staging buffer is large enough.
    if staging_buf.as_ref().is_none_or(|c| c.1 < buf_size) {
        *staging_buf = Some((
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("blitz_readback"),
                size: buf_size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            buf_size,
        ));
    }
    let staging = &staging_buf.as_ref().unwrap().0;

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("blitz_copy"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bytes_per_row),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(encoder.finish()));

    // Map synchronously — fast for small UI textures.
    let slice = staging.slice(..buf_size);
    let (tx, rx) = mpsc::sync_channel(1);
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::Wait);

    rx.recv().ok().and_then(|r| r.ok())?;

    let data = slice.get_mapped_range();
    let pixel_count = (w * h * 4) as usize;
    pixels.clear();
    pixels.reserve(pixel_count);
    if padded_bytes_per_row == bytes_per_row {
        pixels.extend_from_slice(&data[..pixel_count]);
    } else {
        for row in 0..h {
            let start = (row * padded_bytes_per_row) as usize;
            let end = start + bytes_per_row as usize;
            pixels.extend_from_slice(&data[start..end]);
        }
    }
    drop(data);
    staging.unmap();

    let mut img = Image::new(
        Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        std::mem::take(pixels),
        TextureFormat::Rgba8Unorm,
        default(),
    );
    img.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
    Some(img)
}

// ── System ─────────────────────────────────────────────────────────────────

/// Receives Scenes from the background thread and GPU-renders them to textures.
fn apply_blitz_results(
    mut blitz: ResMut<BlitzAsync>,
    mut images: ResMut<Assets<Image>>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    mut gpu: NonSendMut<GpuRenderer>,
) {
    let rx = blitz.rx.lock().unwrap();
    let results: Vec<_> = rx.try_iter().collect();
    drop(rx);

    if results.is_empty() {
        return;
    }

    let device = render_device.wgpu_device();
    let queue: &wgpu::Queue = &render_queue.0;

    for result in &results {
        let Some(pos) = blitz.pending.iter().position(|p| p.id == result.id) else {
            continue;
        };
        let pending = blitz.pending.remove(pos);

        if let Some(img) = gpu_render(&mut gpu, device, queue, result)
            && let Some(dest) = images.get_mut(&pending.handle)
        {
            *dest = img;
        }
    }
}
