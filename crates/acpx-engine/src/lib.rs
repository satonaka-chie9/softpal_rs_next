//! ACPX Engine (ESCUDE) port in Rust
//!
//! This crate implements the ACPX visual novel engine used by ESCUDE games
//! such as "廃村少女 ～妖し惑ひの籠の郷～".

pub mod archive;
pub mod cg;
pub mod database;
pub mod lsf;
pub mod lzw;
pub mod menu;
pub mod names;
pub mod raster;
pub mod native_procs;
pub mod scene;
pub mod script;
pub mod sounds;
pub mod vars;
pub mod script_pool;
pub mod vm;
pub mod render;
pub mod window;
pub mod audio;
pub mod input;
pub mod save;
pub mod config;
pub mod game;

#[cfg(all(target_os = "android", feature = "android"))]
pub mod android;

use anyhow::Result;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use crate::cg::{CgInfo, CG_BG, CG_EFX, CG_EV, CG_ST};
use crate::config::EngineConfig;

/// Decoded scene textures, kept across frames.
///
/// Decoding a 1344x784 PNG or reading an archive member every frame would
/// dominate the frame time, so sprites and text-frame textures are cached by
/// image id.
#[derive(Default)]
struct SceneAssets {
    sprites: HashMap<i32, Option<Arc<raster::Sprite>>>,
    frames: [Option<Arc<raster::Image>>; 2],
    /// Layer ids of the last logged scene, so the debug log prints each change
    /// once instead of once per frame.
    last_ids: Vec<i32>,
}

/// Main engine entry point
pub struct Engine {
    config: EngineConfig,
    script_vm: vm::VM,
    render_engine: render::RenderEngine,
    audio_engine: audio::AudioEngine,
    input_manager: input::InputManager,
    save_manager: save::SaveManager,
    scene_assets: SceneAssets,
    pub game_state: game::GameState,
}

impl Engine {
    /// Create a new engine instance
    pub async fn new(config: EngineConfig) -> Result<Self> {
        // Initialize logging. The CLI may already have installed a logger;
        // failing to install a second one is harmless.
        let default_level = if config.debug { "debug" } else { "info" };
        let _ = env_logger::Builder::from_env(
            env_logger::Env::default().default_filter_or(default_level),
        )
        .try_init();

        log::info!("Initializing ACPX Engine...");
        log::info!("Game root: {:?}", config.game_root);

        // Initialize archive manager
        let archive_manager = archive::ArchiveManager::new(&config.game_root).await?;

        // Initialize script VM with archive manager
        let script_vm = vm::VM::new(archive_manager).await?;

        // Initialize render engine
        let render_engine = render::RenderEngine::new(&config).await?;
        
        // Initialize audio engine
        let audio_engine = audio::AudioEngine::new(&config).await?;

        // Initialize input manager
        let input_manager = input::InputManager::new();

        // Initialize save manager
        let save_manager = save::SaveManager::new(&config).await?;

        // Initialize game state
        let game_state = game::GameState::new();

        Ok(Self {
            config,
            script_vm,
            render_engine,
            audio_engine,
            input_manager,
            save_manager,
            scene_assets: SceneAssets::default(),
            game_state,
        })
    }

    /// Start the entry script without entering the windowed main loop, so
    /// headless diagnostics execute the same scenario the window would.
    pub async fn start(&mut self) -> Result<()> {
        self.script_vm.load_entry_script().await
    }

    /// Run the engine main loop
    pub async fn run(&mut self) -> Result<()> {
        log::info!("Starting engine main loop...");

        // Load initial script
        self.script_vm.load_entry_script().await?;

        // Main loop
        loop {
            // Process input
            self.input_manager.poll_events();
            self.handle_input().await?;

            // Update game state
            self.update().await?;

            // Render frame
            self.render().await?;

            // Check exit condition
            if self.should_exit() {
                break;
            }
        }

        log::info!("Engine shutting down...");
        Ok(())
    }

    async fn handle_input(&mut self) -> Result<()> {
        // Handle input events
        while let Some(event) = self.input_manager.next_event() {
            match event {
                input::InputEvent::KeyDown(key) => {
                    self.script_vm.handle_key_down(key);
                    if key.is_escape() {
                        self.request_exit();
                    }
                }
                input::InputEvent::KeyUp(key) => {
                    self.script_vm.handle_key_up(key);
                }
                input::InputEvent::MouseMove(x, y) => {
                    self.script_vm.handle_mouse_move(x, y);
                }
                input::InputEvent::MouseDown(button, x, y) => {
                    self.script_vm.handle_mouse_down(button, x, y);
                }
                input::InputEvent::MouseUp(button, x, y) => {
                    self.script_vm.handle_mouse_up(button, x, y);
                }
                input::InputEvent::TouchStart(id, x, y) => {
                    self.script_vm.handle_touch_start(id, x, y);
                }
                input::InputEvent::TouchMove(id, x, y) => {
                    self.script_vm.handle_touch_move(id, x, y);
                }
                input::InputEvent::TouchEnd(id, x, y) => {
                    self.script_vm.handle_touch_end(id, x, y);
                }
                input::InputEvent::Quit => {
                    self.request_exit();
                }
                input::InputEvent::MouseScroll(_, _) => {
                    // Handle mouse scroll
                }
                input::InputEvent::Resize(width, height) => {
                    self.render_engine.resize(width, height)?;
                }
                input::InputEvent::FocusGained => {
                    // Handle focus gained
                }
                input::InputEvent::FocusLost => {
                    // Handle focus lost
                }
            }
        }
        Ok(())
    }

    /// Forward a key press to the script VM (used by the headless driver to
    /// advance messages like a player would).
    /// Finish a requested movie mode (headless hosts have no player).
    pub fn finish_movie_mode(&mut self) -> bool {
        self.script_vm.finish_movie_mode()
    }

    /// Pause/diagnostic view of the script VM state.
    pub fn vm_state(&self) -> &vm::VM {
        &self.script_vm
    }

    pub fn handle_key_down(&mut self, key: input::KeyCode) {
        self.script_vm.handle_key_down(key);
    }

    /// Pick an entry of the awaiting choice menu (`0` is the top entry).
    /// Hosts use this for mouse/keyboard menus and headless route selection.
    pub fn select_option(&mut self, index: usize) -> bool {
        self.script_vm.select_option(index)
    }

    /// Menu the script is parked on, for hosts that draw the frames.
    pub fn menu(&self) -> &menu::MenuState {
        &self.script_vm.state().scene.menu
    }

    /// Move the menu cursor by `delta` rows, skipping disabled entries.
    pub fn menu_move(&mut self, delta: isize) -> Option<usize> {
        self.script_vm.menu_move(delta)
    }

    /// Activate the hovered or cursor entry of the open menu.
    pub fn menu_confirm(&mut self) -> bool {
        self.script_vm.menu_confirm()
    }

    /// Track the mouse over the open menu.
    pub fn menu_hover(&mut self, x: f32, y: f32) -> Option<usize> {
        self.script_vm.menu_hover(x, y)
    }

    /// Press and release the left button on the open menu.
    pub fn menu_click(&mut self, x: f32, y: f32) -> bool {
        self.script_vm.menu_click(x, y)
    }

    /// Compose the current frame: the ADV scene, its text window, and the
    /// choice menu when one is open.
    ///
    /// The window host presents this surface and the headless PNG dumps encode
    /// the same picture, so both paths show identical output.
    pub fn compose_frame(&mut self) -> Result<raster::Canvas> {
        let mut canvas = raster::Canvas::new(raster::SCREEN_WIDTH, raster::SCREEN_HEIGHT);
        canvas.clear([0, 0, 0, 255]);
        self.composite_scene(&mut canvas);
        self.composite_menu(&mut canvas);
        Ok(canvas)
    }

    /// Draw the ADV scene layers and the text window.
    ///
    /// Layers come from `save_temp->cg`: layer 0 holds the background, the
    /// other slots hold standing art and effects. Each layer is a layered
    /// `LSF` image (`bg.bin` / `ev.bin` / `st.bin` / `gfx.bin`), drawn with its
    /// base position, offset, zoom and alpha in `priority` order.
    fn composite_scene(&mut self, canvas: &mut raster::Canvas) {
        let (layers, positions, text) = {
            let scene = &self.script_vm.state().scene;
            (
                scene.cg.layers.clone(),
                scene.cg.position.clone(),
                scene.text.clone(),
            )
        };
        let ids: Vec<i32> = layers.iter().map(|layer| layer.id).collect();
        if ids != self.scene_assets.last_ids {
            self.scene_assets.last_ids = ids;
            for (index, layer) in layers.iter().enumerate() {
                if layer.id > 0 {
                    log::debug!(
                        "scene: layer {index} id={} priority={} position=({},{}) offset=({},{}) zoom={}x{} alpha={}",
                        layer.id,
                        layer.priority,
                        positions.get(index).copied().unwrap_or((0, 0)).0,
                        positions.get(index).copied().unwrap_or((0, 0)).1,
                        layer.x,
                        layer.y,
                        layer.zoom_x,
                        layer.zoom_y,
                        layer.alpha
                    );
                }
            }
        }
        let mut order: Vec<usize> = (0..layers.len()).collect();
        order.sort_by_key(|index| (layers[*index].priority, *index));
        for index in order {
            let layer = layers[index].resolved();
            let layer = &layer;
            if layer.id <= 0 || layer.alpha <= 0 || layer.zoom_x <= 0 || layer.zoom_y <= 0 {
                continue;
            }
            let Some(sprite) = self.sprite(layer.id) else {
                continue;
            };
            let mut states: [u8; scene::LSF_MAX] = self
                .script_vm
                .state()
                .scene
                .cg
                .lsf
                .get(layer.id as usize)
                .copied()
                .unwrap_or([0; scene::LSF_MAX]);
            if let Some(info) = self.script_vm.image_info(layer.id) {
                for (group, state) in lsf::parse_option(&info.option) {
                    if states[group as usize] == 0 {
                        states[group as usize] = state;
                    }
                }
            }
            // `proc_cg_pos` places the layer's hot spot on the screen; the
            // `CV_X` / `CV_Y` offsets (`proc_cg_set`, `proc_path`) drive the
            // slide animations this port has no clock for, so the settled base
            // position is what a still frame shows.
            let (base_x, base_y) = positions.get(index).copied().unwrap_or((0, 0));
            let placement = raster::SpritePlacement {
                x: base_x,
                y: base_y,
                zoom_x: layer.zoom_x,
                zoom_y: layer.zoom_y,
                alpha: layer.alpha,
            };
            sprite.draw(canvas, placement, &states);
        }

        if text.visible {
            let backdrop = self.text_frame(0);
            let panel = self.text_frame(1);
            raster::composite_text_frame(
                canvas,
                text.frame,
                backdrop.as_deref(),
                panel.as_deref(),
                255,
            );
        }
    }

    /// Cached sprite of an image id (`None` for images without an `LSF`
    /// table, such as the `mot` animations).
    fn sprite(&mut self, id: i32) -> Option<Arc<raster::Sprite>> {
        if let Some(cached) = self.scene_assets.sprites.get(&id) {
            return cached.clone();
        }
        let sprite = self.load_sprite(id).map(Arc::new);
        self.scene_assets.sprites.insert(id, sprite.clone());
        sprite
    }

    fn load_sprite(&mut self, id: i32) -> Option<raster::Sprite> {
        let info = self.script_vm.image_info(id)?;
        let archive = match info.kind {
            CG_BG => "bg.bin",
            CG_EV => "ev.bin",
            CG_ST => "st.bin",
            CG_EFX => "gfx.bin",
            _ => return None,
        };
        if info.file.is_empty() {
            return None;
        }
        let lsf_member = self
            .script_vm
            .resolve_member(archive, &format!("{}.lsf", info.file))?;
        let dir = lsf_member
            .rsplit_once('\\')
            .map(|(dir, _)| dir.to_string())
            .unwrap_or_default();
        let bytes = self.script_vm.read_archive_member(archive, &lsf_member)?;
        let table = lsf::parse(&bytes)?;
        let mut parts = Vec::with_capacity(table.parts.len());
        for part in &table.parts {
            let member = if dir.is_empty() {
                format!("{}.png", part.name)
            } else {
                format!("{dir}\\{}.png", part.name)
            };
            let Some(png) = self.script_vm.read_archive_member(archive, &member) else {
                log::debug!("scene: {member} missing from {archive}");
                continue;
            };
            let Ok(image) = raster::Image::from_png(&png) else {
                log::debug!("scene: {member} is not a decodable PNG");
                continue;
            };
            parts.push(raster::SpritePart {
                image,
                x: part.x,
                y: part.y,
                group: part.group,
                state: part.state,
                alpha: part.alpha,
            });
        }
        if parts.is_empty() {
            log::debug!(
                "scene: image {id} ({:?}) has no drawable parts (option {:?})",
                info.name,
                info.option
            );
            return None;
        }
        Some(raster::Sprite {
            width: table.width,
            height: table.height,
            anchor_x: table.anchor_x,
            anchor_y: table.anchor_y,
            parts,
        })
    }

    /// Cached text-window texture (`0` shading, `1` panel).
    fn text_frame(&mut self, index: usize) -> Option<Arc<raster::Image>> {
        if let Some(cached) = &self.scene_assets.frames[index] {
            return Some(cached.clone());
        }
        let member = match index {
            0 => raster::TEXT_FRAME_BACKDROP_ASSET,
            1 => raster::TEXT_FRAME_PANEL_ASSET,
            _ => return None,
        };
        let image = self
            .script_vm
            .read_archive_member("gfx.bin", member)
            .and_then(|data| raster::Image::from_png(&data).ok())
            .map(Arc::new);
        self.scene_assets.frames[index] = image.clone();
        image
    }

    /// Draw the open menu over `canvas` with the `raster` compositor.
    fn composite_menu(&mut self, canvas: &mut raster::Canvas) {
        if !self.script_vm.state().scene.menu.open {
            return;
        }
        let draw = self.script_vm.state().scene.menu.draw();
        let script_vm = self.script_vm.script_vm_mut();
        let shadow = script_vm
            .read_archive_member("gfx.bin", raster::SHADOW_ASSET)
            .and_then(|data| raster::Image::from_png(&data).ok());
        let frame = script_vm
            .read_archive_member("gfx.bin", raster::FRAME_ASSET)
            .and_then(|data| raster::Image::from_png(&data).ok());
        let assets = raster::MenuAssets { shadow, frame };
        let mut glyphs = raster::GlyphLibrary::new();
        let mut load = |face: u8, row: u8| {
            let name = format!("font\\{face:02}\\{row:02}.png");
            script_vm.read_archive_member("gfx.bin", &name)
        };
        raster::composite_menu(canvas, &draw, &assets, &mut glyphs, &mut load);
    }

    /// Compose the open choice menu into a PNG.
    ///
    /// Returns `None` when no menu is on screen. The frames, backdrop and
    /// bitmap-font glyphs come from `gfx.bin`, so this is the same picture the
    /// native menu task would build.
    pub fn menu_png(&mut self) -> Result<Option<Vec<u8>>> {
        if !self.script_vm.state().scene.menu.open {
            return Ok(None);
        }
        Ok(Some(self.compose_frame()?.to_png()?))
    }

    /// Switch the renderer to a backend that presents to `window`.
    pub fn attach_window(
        &mut self,
        window: std::sync::Arc<winit::window::Window>,
    ) -> Result<()> {
        self.render_engine.attach_software(&self.config, window)
    }

    /// Feed a window event through the same input path the headless driver
    /// uses (keyboard, mouse, touch, resize).
    pub async fn handle_window_event(
        &mut self,
        event: &winit::event::WindowEvent,
    ) -> Result<()> {
        log::debug!("window event: {event:?}");
        self.input_manager.process_event(event);
        self.handle_input().await
    }

    pub async fn update(&mut self) -> Result<()> {
        // Update script VM
        self.script_vm.update().await?;

        // Update game state
        self.game_state.update(&mut self.script_vm);

        // Update audio
        self.audio_engine.update(&self.game_state);

        Ok(())
    }

    /// Compose one frame with the CPU compositor and present it.
    pub async fn render_frame_once(&mut self) -> Result<()> {
        let compose_started = std::time::Instant::now();
        let canvas = self.compose_frame()?;
        let compose_took = compose_started.elapsed();
        let present_started = std::time::Instant::now();
        self.render_engine.present(&canvas)?;
        log::trace!(
            "frame: compose {:?}, present {:?}",
            compose_took,
            present_started.elapsed()
        );
        Ok(())
    }

    async fn render(&mut self) -> Result<()> {
        self.render_frame_once().await
    }

    pub fn should_exit(&self) -> bool {
        self.game_state.should_exit()
    }

    fn request_exit(&mut self) {
        self.game_state.request_exit();
    }
}

/// Open the game window and run it (see [`window`]).
///
/// `auto_advance` presses the decide key every frame like a reader, and parks
/// at choice menus so they stay visible.
///
/// Must be called on the main thread: the winit event loop owns it.
pub fn run_window(config: EngineConfig, auto_advance: bool) -> Result<()> {
    window::run(config, auto_advance)
}