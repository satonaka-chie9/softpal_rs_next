//! Render engine for ACPX engine

use anyhow::Result;
use crate::config::EngineConfig;
use serde::{Deserialize, Serialize};

/// Render command types
#[derive(Debug, Clone)]
pub enum RenderCommand {
    Clear { color: [f32; 4] },
    DrawSprite {
        texture_id: u32,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        rotation: f32,
        scale_x: f32,
        scale_y: f32,
        alpha: f32,
        color: [f32; 4],
        src_rect: Option<[f32; 4]>, // u, v, w, h in texture coordinates (0-1)
    },
    DrawText {
        text: String,
        x: f32,
        y: f32,
        font_size: f32,
        color: [f32; 4],
        font_id: Option<u32>,
        alignment: TextAlignment,
    },
    DrawRect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: [f32; 4],
    },
    SetScissor {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
    ClearScissor,
    PushTransform,
    PopTransform,
    Translate { x: f32, y: f32 },
    Scale { x: f32, y: f32 },
    Rotate { angle: f32 },
}

/// Text alignment
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlignment {
    Left,
    Center,
    Right,
}

/// Texture handle
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TextureId(pub u32);

/// Font handle
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FontId(pub u32);

/// Render engine trait for different backends
///
/// Not `Send`/`Sync`: the window backend owns window-thread-only state
/// (`softbuffer::Surface` is neither), and the engine keeps the renderer on the
/// thread that created the window.
pub trait RenderBackend {
    fn initialize(&mut self, config: &EngineConfig) -> Result<()>;
    fn begin_frame(&mut self) -> Result<()>;
    fn end_frame(&mut self) -> Result<()>;
    fn execute_command(&mut self, command: &RenderCommand) -> Result<()>;
    fn load_texture(&mut self, data: &[u8], width: u32, height: u32) -> Result<TextureId>;
    fn load_texture_from_file(&mut self, path: &std::path::Path) -> Result<TextureId>;
    fn unload_texture(&mut self, id: TextureId) -> Result<()>;
    fn load_font(&mut self, data: &[u8]) -> Result<FontId>;
    fn load_font_from_file(&mut self, path: &std::path::Path, size: f32) -> Result<FontId>;
    fn unload_font(&mut self, id: FontId) -> Result<()>;
    fn get_texture_size(&self, id: TextureId) -> Option<(u32, u32)>;
    fn resize(&mut self, width: u32, height: u32) -> Result<()>;

    /// Present a fully composed RGBA frame (the `raster` compositor output).
    ///
    /// Backends without a window (headless) leave the default no-op.
    fn present_rgba(&mut self, width: u32, height: u32, pixels: &[u8]) -> Result<()> {
        let _ = (width, height, pixels);
        Ok(())
    }

    /// Present `canvas`, skipping the copy while the composed scene is
    /// unchanged and the window kept its size.
    ///
    /// A parked ADV view redraws the identical picture many frames in a row;
    /// re-copying it into the window surface only burns battery. Backends that
    /// cannot skip keep the plain behaviour.
    fn present_frame(&mut self, canvas: &crate::raster::Canvas, changed: bool) -> Result<()> {
        if changed {
            return self.present_rgba(canvas.width, canvas.height, &canvas.pixels);
        }
        Ok(())
    }
}

/// Software renderer that presents composed RGBA frames to a real window.
///
/// The engine composes the ADV view on the CPU (`raster.rs`), so the window
/// path only has to copy the frame into a `softbuffer` surface. Sizes are
/// scaled with nearest sampling when the window differs from the logical
/// 1280x720 surface.
#[cfg(feature = "renderer-software")]
pub mod software {
    use super::*;
    use std::num::NonZeroU32;
    use std::sync::Arc;
    use winit::window::Window;

    pub struct SoftwareRenderer {
        window: Arc<Window>,
        surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
        /// Size passed to `Surface::resize`; `(0, 0)` until the first present.
        allocated: (u32, u32),
        width: u32,
        height: u32,
        presented: u64,
    }

    impl SoftwareRenderer {
        pub fn new(window: Arc<Window>) -> Result<Self> {
            let context = softbuffer::Context::new(window.clone())
                .map_err(|err| anyhow::anyhow!("softbuffer context: {err}"))?;
            let surface = softbuffer::Surface::new(&context, window.clone())
                .map_err(|err| anyhow::anyhow!("softbuffer surface: {err}"))?;
            let size = window.inner_size();
            Ok(Self {
                window,
                surface,
                allocated: (0, 0),
                width: size.width.max(1),
                height: size.height.max(1),
                presented: 0,
            })
        }

        /// Size the surface wants, taken from the window each frame so a
        /// resize needs no extra bookkeeping.
        fn surface_size(&self) -> (u32, u32) {
            let size = self.window.inner_size();
            (size.width.max(1), size.height.max(1))
        }

        /// Read the window contents back and save them as a PNG. Returns
        /// `false` when the display server does not support a readback.
        fn dump_window(&mut self, path: &str) -> bool {
            let (width, height) = self.allocated;
            let Ok(fetched) = self.surface.fetch() else {
                log::debug!("window: fetch is not supported here");
                return false;
            };
            let expected = (width * height) as usize;
            if fetched.len() < expected {
                return false;
            }
            let mut rgba = vec![0u8; expected * 4];
            for (index, pixel) in fetched.iter().take(expected).enumerate() {
                rgba[index * 4] = ((pixel >> 16) & 0xff) as u8;
                rgba[index * 4 + 1] = ((pixel >> 8) & 0xff) as u8;
                rgba[index * 4 + 2] = (pixel & 0xff) as u8;
                rgba[index * 4 + 3] = 255;
            }
            let Some(buffer) = image::RgbaImage::from_raw(width, height, rgba) else {
                return false;
            };
            match image::DynamicImage::ImageRgba8(buffer).save(path) {
                Ok(()) => {
                    log::info!("window: frame {} saved to {path}", self.presented);
                    true
                }
                Err(err) => {
                    log::warn!("window: cannot write {path}: {err}");
                    true
                }
            }
        }

        /// Save the composed surface as a PNG (fallback for compositors
        /// without a window readback). Returns `false` when the buffer does
        /// not match its extent.
        fn dump_canvas(&self, path: &str, canvas: &crate::raster::Canvas) -> bool {
            let Some(buffer) =
                image::RgbaImage::from_raw(canvas.width, canvas.height, canvas.pixels.clone())
            else {
                return false;
            };
            match image::DynamicImage::ImageRgba8(buffer).save(path) {
                Ok(()) => {
                    log::info!("window: frame {} surface saved to {path}", self.presented);
                    true
                }
                Err(err) => {
                    log::warn!("window: cannot write {path}: {err}");
                    false
                }
            }
        }
    }

    impl RenderBackend for SoftwareRenderer {
        fn present_frame(&mut self, canvas: &crate::raster::Canvas, changed: bool) -> Result<()> {
            // An unchanged scene at an unchanged window size is already on
            // screen; a resize (or the first frame) must re-present the cached
            // surface so the new window contents show the current scene.
            if !changed && self.presented > 0 && self.allocated == self.surface_size() {
                return Ok(());
            }
            self.present_rgba(canvas.width, canvas.height, &canvas.pixels)?;
            // `ACPX_WINDOW_DUMP` reads the window contents back from the
            // display server when supported and writes them as a PNG;
            // compositor without a fetch path (Wayland) falls back to the
            // composed surface, which is what the window was given.
            if self.presented % 60 == 0 {
                if let Ok(path) = std::env::var("ACPX_WINDOW_DUMP") {
                    if !self.dump_window(&path) {
                        self.dump_canvas(&path, canvas);
                    }
                }
            }
            Ok(())
        }

        fn initialize(&mut self, config: &EngineConfig) -> Result<()> {
            self.width = config.width.max(1);
            self.height = config.height.max(1);
            Ok(())
        }

        fn begin_frame(&mut self) -> Result<()> {
            Ok(())
        }

        fn end_frame(&mut self) -> Result<()> {
            Ok(())
        }

        fn execute_command(&mut self, _command: &RenderCommand) -> Result<()> {
            // Scene layers are composed by `Engine::compose_frame`, which hands
            // the finished RGBA surface to `present_rgba`.
            Ok(())
        }

        fn load_texture(&mut self, _data: &[u8], _width: u32, _height: u32) -> Result<TextureId> {
            Ok(TextureId(0))
        }

        fn load_texture_from_file(&mut self, _path: &std::path::Path) -> Result<TextureId> {
            Ok(TextureId(0))
        }

        fn unload_texture(&mut self, _id: TextureId) -> Result<()> {
            Ok(())
        }

        fn load_font(&mut self, _data: &[u8]) -> Result<FontId> {
            Ok(FontId(0))
        }

        fn load_font_from_file(
            &mut self,
            _path: &std::path::Path,
            _size: f32,
        ) -> Result<FontId> {
            Ok(FontId(0))
        }

        fn unload_font(&mut self, _id: FontId) -> Result<()> {
            Ok(())
        }

        fn get_texture_size(&self, _id: TextureId) -> Option<(u32, u32)> {
            None
        }

        fn resize(&mut self, width: u32, height: u32) -> Result<()> {
            self.width = width.max(1);
            self.height = height.max(1);
            Ok(())
        }

        fn present_rgba(&mut self, width: u32, height: u32, pixels: &[u8]) -> Result<()> {
            if width == 0 || height == 0 || pixels.len() < (width * height * 4) as usize {
                return Ok(());
            }
            let (surface_width, surface_height) = self.surface_size();
            // `Surface::resize` reallocates the shared buffer, so it only runs
            // when the window actually changed size. The surface starts at
            // zero, which `buffer_mut` rejects.
            if self.allocated != (surface_width, surface_height) {
                let (Some(width), Some(height)) =
                    (NonZeroU32::new(surface_width), NonZeroU32::new(surface_height))
                else {
                    return Ok(());
                };
                self.surface
                    .resize(width, height)
                    .map_err(|err| anyhow::anyhow!("softbuffer resize: {err}"))?;
                self.allocated = (surface_width, surface_height);
                self.width = surface_width;
                self.height = surface_height;
            }
            let (surface_width, surface_height) = self.allocated;
            let buffer_started = std::time::Instant::now();
            let mut buffer = self
                .surface
                .buffer_mut()
                .map_err(|err| anyhow::anyhow!("softbuffer buffer: {err}"))?;
            let buffer_ms = buffer_started.elapsed();
            let columns = buffer.width().get() as usize;
            let rows = buffer.height().get() as usize;
            // Take the slice once: indexing through `Buffer`'s `DerefMut` per
            // pixel re-enters the backend accessor each time.
            let target: &mut [u32] = &mut buffer;
            let mut columns_of_source = vec![0usize; columns];
            for (x, source_x) in columns_of_source.iter_mut().enumerate() {
                *source_x = (x * width as usize / columns).min(width as usize - 1);
            }
            for y in 0..rows {
                let source_y = (y * height as usize / rows).min(height as usize - 1);
                let source_row = source_y * width as usize;
                let target_row = y * columns;
                for x in 0..columns {
                    let index = (source_row + columns_of_source[x]) * 4;
                    let r = pixels[index] as u32;
                    let g = pixels[index + 1] as u32;
                    let b = pixels[index + 2] as u32;
                    target[target_row + x] = (r << 16) | (g << 8) | b;
                }
            }
            let copy_done = std::time::Instant::now();
            buffer
                .present()
                .map_err(|err| anyhow::anyhow!("softbuffer present: {err}"))?;
            log::trace!(
                "window: buffer_mut {:?}, copy {:?}, present {:?}",
                buffer_ms,
                copy_done - buffer_started,
                copy_done.elapsed()
            );
            self.presented += 1;
            if self.presented == 1 {
                log::info!(
                    "window: first frame presented ({surface_width}x{surface_height})"
                );
            }
            Ok(())
        }
    }
}

/// wgpu renderer
#[cfg(feature = "renderer-wgpu")]
pub mod wgpu_renderer {
    use super::*;
    use wgpu::*;
    use winit::window::Window;
    use std::sync::Arc;

    pub struct WgpuRenderer {
        device: Device,
        queue: Queue,
        surface: Surface<'static>,
        surface_config: SurfaceConfiguration,
        width: u32,
        height: u32,
        render_pipeline: RenderPipeline,
        textures: HashMap<TextureId, Texture>,
        next_texture_id: u32,
    }

    impl WgpuRenderer {
        pub async fn new(window: Arc<Window>) -> Result<Self> {
            let instance = Instance::new(InstanceDescriptor {
                backends: Backends::all(),
                flags: InstanceFlags::empty(),
                backend_options: Default::default(),
                display: Default::default(),
                memory_budget_thresholds: Default::default(),
            });
            let surface = instance.create_surface(window.clone())?;
            let adapter: Option<Adapter> = instance.request_adapter(&RequestAdapterOptions {
                power_preference: PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            }).await;
            let adapter = adapter.ok_or(anyhow::anyhow!("No suitable adapter found"))?;

            let (device, queue) = adapter.request_device(&DeviceDescriptor {
                label: Some("ACPX Engine Device"),
                required_features: Features::empty(),
                required_limits: Limits::default(),
                memory_hints: MemoryHints::default(),
                trace: Trace::Off,
                experimental_features: Default::default(),
            }).await?;

            let surface_caps = surface.get_capabilities(&adapter);
            let surface_format = surface_caps.formats.iter()
                .find(|f| f.is_srgb())
                .copied()
                .unwrap_or(surface_caps.formats[0]);

            let size = window.inner_size();
            let surface_config = SurfaceConfiguration {
                usage: TextureUsages::RENDER_ATTACHMENT,
                format: surface_format,
                width: size.width,
                height: size.height,
                present_mode: PresentMode::Fifo,
                alpha_mode: surface_caps.alpha_modes[0],
                view_formats: vec![],
                desired_maximum_frame_latency: 2,
                color_space: wgpu::wgpu_types::ColorSpace::Srgb,
            };
            surface.configure(&device, &surface_config);

            // Create simple render pipeline
            let shader = device.create_shader_module(ShaderModuleDescriptor {
                label: Some("ACPX Shader"),
                source: ShaderSource::Wgsl(include_str!("shaders/simple.wgsl").into()),
            });

            let render_pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("ACPX Pipeline Layout"),
                bind_group_layouts: &[],
                immediate_size: 0,
            });

            let render_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("ACPX Render Pipeline"),
                layout: Some(&render_pipeline_layout),
                vertex: VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(ColorTargetState {
                        format: surface_format,
                        blend: Some(BlendState::ALPHA_BLENDING),
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    topology: PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: FrontFace::Ccw,
                    cull_mode: Some(Face::Back),
                    unclipped_depth: false,
                    polygon_mode: PolygonMode::Fill,
                    conservative: false,
                },
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: 0,
                cache: None,
            });

            Ok(Self {
                device,
                queue,
                surface,
                surface_config,
                width: size.width,
                height: size.height,
                render_pipeline,
                textures: HashMap::new(),
                next_texture_id: 1,
            })
        }
    }

    impl RenderBackend for WgpuRenderer {
        fn initialize(&mut self, config: &EngineConfig) -> Result<()> {
            self.resize(config.width, config.height)?;
            Ok(())
        }

        fn begin_frame(&mut self) -> Result<()> {
            Ok(())
        }

        fn end_frame(&mut self) -> Result<()> {
            let output = self.surface.get_current_texture()?;
            let view = output.texture.create_view(&TextureViewDescriptor::default());
            let mut encoder = self.device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("Frame Encoder"),
            });

            {
                let mut render_pass = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("Main Render Pass"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::BLACK),
                            store: StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: 0,
                });
                render_pass.set_pipeline(&self.render_pipeline);
                // TODO: Draw commands
            }

            self.queue.submit(std::iter::once(encoder.finish()));
            output.present();
            Ok(())
        }

        fn execute_command(&mut self, _command: &RenderCommand) -> Result<()> {
            // TODO: Implement command execution
            Ok(())
        }

        fn load_texture(&mut self, data: &[u8], width: u32, height: u32) -> Result<TextureId> {
            let texture = self.device.create_texture(&TextureDescriptor {
                label: Some("ACPX Texture"),
                size: Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8UnormSrgb,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            });

            self.queue.write_texture(
                TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: TextureAspect::All,
                },
                data,
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * width),
                    rows_per_image: Some(height),
                },
                Extent3d { width, height, depth_or_array_layers: 1 },
            );

            let id = TextureId(self.next_texture_id);
            self.next_texture_id += 1;
            self.textures.insert(id, texture);
            Ok(id)
        }

        fn load_texture_from_file(&mut self, path: &std::path::Path) -> Result<TextureId> {
            let img = image::open(path)?.to_rgba8();
            let (width, height) = img.dimensions();
            self.load_texture(&img, width, height)
        }

        fn unload_texture(&mut self, id: TextureId) -> Result<()> {
            self.textures.remove(&id);
            Ok(())
        }

        fn load_font(&mut self, _data: &[u8]) -> Result<FontId> {
            Ok(FontId(0))
        }

        fn load_font_from_file(&mut self, _path: &std::path::Path, _size: f32) -> Result<FontId> {
            Ok(FontId(0))
        }

        fn unload_font(&mut self, _id: FontId) -> Result<()> {
            Ok(())
        }

        fn get_texture_size(&self, id: TextureId) -> Option<(u32, u32)> {
            self.textures.get(&id).map(|t| (t.width(), t.height()))
        }

        fn resize(&mut self, width: u32, height: u32) -> Result<()> {
            self.width = width;
            self.height = height;
            self.surface_config.width = width;
            self.surface_config.height = height;
            self.surface.configure(&self.device, &self.surface_config);
            Ok(())
        }
    }

    use std::collections::HashMap;
}

/// Main render engine that manages the backend
pub struct RenderEngine {
    backend: Box<dyn RenderBackend>,
}

impl RenderEngine {
    /// Create a new render engine
    pub async fn new(config: &EngineConfig) -> Result<Self> {
        #[cfg(feature = "renderer-wgpu")]
        let backend = {
            // Window will be created by the platform layer
            // For now, create a dummy backend
            Box::new(DummyBackend::new()) as Box<dyn RenderBackend>
        };

        #[cfg(feature = "renderer-software")]
        let backend = {
            Box::new(DummyBackend::new()) as Box<dyn RenderBackend>
        };

        #[cfg(not(any(feature = "renderer-wgpu", feature = "renderer-software")))]
        let backend = Box::new(DummyBackend::new()) as Box<dyn RenderBackend>;

        let mut engine = Self { backend };
        engine.backend.initialize(config)?;
        Ok(engine)
    }

    /// Replace the backend with one that presents to `window`.
    ///
    /// The window host calls this once the event loop created the window; the
    /// headless driver keeps the dummy backend.
    pub fn attach_software(
        &mut self,
        config: &EngineConfig,
        window: std::sync::Arc<winit::window::Window>,
    ) -> Result<()> {
        #[cfg(feature = "renderer-software")]
        {
            let mut backend = software::SoftwareRenderer::new(window)?;
            backend.initialize(config)?;
            self.backend = Box::new(backend);
            Ok(())
        }
        #[cfg(not(feature = "renderer-software"))]
        {
            let _ = (config, window);
            anyhow::bail!("window presentation needs the renderer-software feature")
        }
    }

    /// Present a composed RGBA surface.
    pub fn present(&mut self, canvas: &crate::raster::Canvas) -> Result<()> {
        self.backend
            .present_rgba(canvas.width, canvas.height, &canvas.pixels)
    }

    /// Present a composed surface, skipping the copy while the scene is
    /// unchanged (see [`RenderBackend::present_frame`]).
    pub fn present_frame(&mut self, canvas: &crate::raster::Canvas, changed: bool) -> Result<()> {
        self.backend.present_frame(canvas, changed)
    }

    /// Render a frame with the given commands
    pub async fn render_frame(&mut self, commands: &[RenderCommand]) -> Result<()> {
        self.backend.begin_frame()?;
        for command in commands {
            self.backend.execute_command(command)?;
        }
        self.backend.end_frame()?;
        Ok(())
    }

    /// Load a texture
    pub fn load_texture(&mut self, data: &[u8], width: u32, height: u32) -> Result<TextureId> {
        self.backend.load_texture(data, width, height)
    }

    /// Load a texture from file
    pub fn load_texture_from_file(&mut self, path: &std::path::Path) -> Result<TextureId> {
        self.backend.load_texture_from_file(path)
    }

    /// Resize the render target
    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        self.backend.resize(width, height)
    }
}

/// Dummy backend for when no renderer feature is enabled
struct DummyBackend;

impl DummyBackend {
    fn new() -> Self {
        Self
    }
}

impl RenderBackend for DummyBackend {
    fn initialize(&mut self, _config: &EngineConfig) -> Result<()> {
        log::warn!("Using dummy render backend - no renderer feature enabled");
        Ok(())
    }

    fn begin_frame(&mut self) -> Result<()> { Ok(()) }
    fn end_frame(&mut self) -> Result<()> { Ok(()) }
    fn execute_command(&mut self, _command: &RenderCommand) -> Result<()> { Ok(()) }
    fn load_texture(&mut self, _data: &[u8], _width: u32, _height: u32) -> Result<TextureId> { Ok(TextureId(0)) }
    fn load_texture_from_file(&mut self, _path: &std::path::Path) -> Result<TextureId> { Ok(TextureId(0)) }
    fn unload_texture(&mut self, _id: TextureId) -> Result<()> { Ok(()) }
    fn load_font(&mut self, _data: &[u8]) -> Result<FontId> { Ok(FontId(0)) }
    fn load_font_from_file(&mut self, _path: &std::path::Path, _size: f32) -> Result<FontId> { Ok(FontId(0)) }
    fn unload_font(&mut self, _id: FontId) -> Result<()> { Ok(()) }
    fn get_texture_size(&self, _id: TextureId) -> Option<(u32, u32)> { None }
    fn resize(&mut self, _width: u32, _height: u32) -> Result<()> { Ok(()) }
}