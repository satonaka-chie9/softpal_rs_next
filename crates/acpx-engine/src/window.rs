//! Window host: a winit event loop that presents the CPU-composed frame.
//!
//! The engine composes the ADV view with `raster` (the same code the headless
//! `--headless-menu-png` dumps use) and this host copies the RGBA surface into
//! a `softbuffer` window. Input events go through `InputManager`, so keyboard,
//! mouse and touch reach the script VM through the same path a headless run
//! drives directly.
//!
//! The event loop must own the main thread (winit requires it on every
//! platform), so `main` dispatches here instead of entering Tokio. The host
//! keeps its own single-threaded runtime for the async engine calls, which is
//! safe because the outer runtime is not entered at that point.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

use crate::config::EngineConfig;
use crate::script::WaitState;
use crate::Engine;

/// Owns the window, the renderer and the engine for one run.
pub struct WindowHost {
    runtime: tokio::runtime::Runtime,
    config: Option<EngineConfig>,
    engine: Option<Engine>,
    window: Option<Arc<Window>>,
    /// Press the decide key every frame (diagnostic playback).
    auto_advance: bool,
    /// Minimum time between frames (`target_fps`).
    frame_budget: Duration,
    last_frame: Instant,
    menu_seen: bool,
    frames: u64,
}

impl WindowHost {
    pub fn new(config: EngineConfig, auto_advance: bool) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("building the window runtime")?;
        let frame_budget = Duration::from_secs_f32(1.0 / config.target_fps.max(1) as f32);
        Ok(Self {
            runtime,
            config: Some(config),
            engine: None,
            window: None,
            auto_advance,
            frame_budget,
            last_frame: Instant::now(),
            menu_seen: false,
            frames: 0,
        })
    }

    /// Create the window and start the entry script.
    fn start(&mut self, events: &ActiveEventLoop) -> Result<()> {
        let config = self
            .config
            .take()
            .context("the window host was started twice")?;
        let attributes = Window::default_attributes()
            .with_title(config.title.clone())
            .with_inner_size(winit::dpi::LogicalSize::new(config.width, config.height))
            .with_resizable(true);
        let window = Arc::new(events.create_window(attributes)?);

        let mut engine = self.runtime.block_on(Engine::new(config))?;
        engine.attach_window(window.clone())?;
        self.runtime.block_on(engine.start())?;

        let size = window.inner_size();
        log::info!("window: opened at {}x{}", size.width, size.height);
        self.window = Some(window);
        self.engine = Some(engine);
        self.last_frame = Instant::now();
        Ok(())
    }

    /// Advance the engine by one frame and present it.
    fn frame(&mut self) -> Result<()> {
        log::trace!("window: frame start {}", self.frames);
        let Some(mut engine) = self.engine.take() else {
            return Ok(());
        };
        let auto_advance = self.auto_advance;
        let started = Instant::now();
        let mut update_took = Duration::ZERO;
        let mut render_took = Duration::ZERO;
        let outcome = self.runtime.block_on(async {
            let update_started = Instant::now();
            engine.update().await?;
            // The wheel is consumed once per frame, like the native `gms.z`
            // pump (one notch = one step, X11 reports a notch twice).
            engine.handle_wheel().await?;
            update_took = update_started.elapsed();
            if auto_advance
                && engine.vm_state().wait_state() != WaitState::Choice
                && !engine.popup().is_open()
            {
                // A reader keeps pressing the decide key; at a choice menu or
                // while the right-click menu is open the playback stops so the
                // menu stays on screen.
                engine.handle_key_down(crate::input::KeyCode::from(
                    winit::keyboard::KeyCode::Enter,
                ));
            }
            // A window with no movie player treats a requested movie as
            // watched, the same way the headless driver does.
            engine.finish_movie_mode();
            let render_started = Instant::now();
            engine.render_frame_once().await?;
            render_took = render_started.elapsed();
            Ok::<(), anyhow::Error>(())
        });
        log::trace!(
            "window: step took {:?} (update {:?}, render {:?})",
            started.elapsed(),
            update_took,
            render_took
        );
        let exited = engine.game_state.should_exit();
        let menu_open = engine.menu().open;
        let menu_entries = engine.menu().items.len();
        let diagnostic = {
            let state = engine.vm_state().state();
            format!(
                "frame {} script={} pc={} wait={:?}",
                self.frames + 1,
                state.script_id,
                state.pc,
                engine.vm_state().wait_state()
            )
        };
        self.engine = Some(engine);
        outcome?;

        self.frames += 1;
        if menu_open && !self.menu_seen {
            println!("Menu opened in window ({menu_entries} entries)");
        }
        self.menu_seen = menu_open;
        if self.frames % 300 == 0 {
            log::info!("window: {diagnostic}");
        }

        if exited {
            log::info!("window: exit requested");
        }

        self.last_frame = Instant::now();
        Ok(())
    }

    fn forward_event(&mut self, event: &WindowEvent) -> Result<()> {
        let Some(mut engine) = self.engine.take() else {
            return Ok(());
        };
        let result = self.runtime.block_on(engine.handle_window_event(event));
        self.engine = Some(engine);
        result
    }
}

impl ApplicationHandler for WindowHost {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.engine.is_some() {
            return;
        }
        if let Err(err) = self.start(event_loop) {
            eprintln!("failed to open the window: {err:#}");
            event_loop.exit();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => {
                if let Err(err) = self.frame() {
                    eprintln!("window frame failed: {err:#}");
                    event_loop.exit();
                }
                if self.engine.as_ref().is_some_and(|engine| engine.should_exit()) {
                    event_loop.exit();
                }
            }
            other => {
                if let Err(err) = self.forward_event(&other) {
                    eprintln!("window input failed: {err:#}");
                    event_loop.exit();
                }
                if self.engine.as_ref().is_some_and(|engine| engine.should_exit()) {
                    event_loop.exit();
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        log::trace!("window: about_to_wait frames={}", self.frames);
        if self.engine.is_none() {
            // Engine not started yet; just wait for the resumed event.
            return;
        }
        let next = self.last_frame + self.frame_budget;
        let now = Instant::now();
        if now >= next {
            // Frame budget already elapsed: request a redraw immediately.
            if let Some(window) = &self.window {
                window.request_redraw();
            }
            event_loop.set_control_flow(ControlFlow::Poll);
        } else {
            // Sleep until the next frame is due, letting the OS handle other work.
            // This prevents the busy-spin that ControlFlow::Wait + request_redraw
            // caused while still delivering frames at target_fps.
            event_loop.set_control_flow(ControlFlow::WaitUntil(next));
        }
    }
}

/// Run the game in a window until it is closed.
///
/// Must be called on the main thread: this creates the winit event loop and
/// blocks on it.
pub fn run(config: EngineConfig, auto_advance: bool) -> Result<()> {
    let event_loop = EventLoop::new().context("creating the winit event loop")?;
    // Use Poll as the initial mode so the event loop does not sleep before the
    // first window is created. Frame throttling is handled in about_to_wait via
    // ControlFlow::WaitUntil once the engine is running.
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut host = WindowHost::new(config, auto_advance)?;
    event_loop
        .run_app(&mut host)
        .context("running the window event loop")?;
    Ok(())
}

/// Run the game on Android using an `AndroidApp` provided by the runtime.
///
/// Only available on `target_os = "android"`. The `EventLoopBuilder` is used
/// here to inject the Android app handle before the event loop starts.
#[cfg(target_os = "android")]
pub fn run_with_android(
    config: EngineConfig,
    auto_advance: bool,
    app: winit::platform::android::activity::AndroidApp,
) -> Result<()> {
    use winit::event_loop::EventLoopBuilder;
    use winit::platform::android::EventLoopBuilderExtAndroid;

    let event_loop = EventLoopBuilder::new()
        .with_android_app(app)
        .build()
        .context("creating the winit event loop for Android")?;
    // Use Poll as the initial mode so the event loop does not sleep before the
    // first window is created. Frame throttling is handled in about_to_wait via
    // ControlFlow::WaitUntil once the engine is running.
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut host = WindowHost::new(config, auto_advance)?;
    event_loop
        .run_app(&mut host)
        .context("running the Android window event loop")?;
    Ok(())
}
