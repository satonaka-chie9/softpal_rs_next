//! Window-input path check for the backlog screen.
//!
//! Drives `Engine::handle_window_event` with the synthetic winit events a
//! real window delivers (pointer motion, wheel notches, button presses), so
//! the same `InputManager` -> `handle_input` route a desktop run uses is
//! exercised end to end. Requires a game root (read-only).
//!
//! ```text
//! cargo run -p acpx-engine --example backlog_window_check -- /path/to/game
//! ```

use acpx_engine::{config::EngineConfig, script::WaitState, Engine};
use winit::dpi::PhysicalPosition;
use winit::event::{
    DeviceId, ElementState, MouseButton as WinitMouseButton, MouseScrollDelta, TouchPhase,
    WindowEvent,
};

fn config(root: &str) -> EngineConfig {
    EngineConfig {
        game_root: std::path::PathBuf::from(root),
        user_root: Some(std::env::temp_dir().join("acpx_backlog_check_user")),
        width: 1280,
        height: 720,
        title: "backlog check".into(),
        audio_enabled: false,
        debug: false,
        language: "jp".into(),
        font_file: None,
        fullscreen: false,
        vsync: false,
        target_fps: 60,
        renderer: acpx_engine::config::RendererBackend::Auto,
        audio: acpx_engine::config::AudioBackend::Auto,
    }
}

fn move_to(x: f32, y: f32) -> WindowEvent {
    WindowEvent::CursorMoved {
        device_id: DeviceId::dummy(),
        position: PhysicalPosition::new(x as f64, y as f64),
    }
}

fn button(state: ElementState, button: WinitMouseButton) -> WindowEvent {
    WindowEvent::MouseInput {
        device_id: DeviceId::dummy(),
        state,
        button,
    }
}

fn wheel(y: f32) -> WindowEvent {
    WindowEvent::MouseWheel {
        device_id: DeviceId::dummy(),
        delta: MouseScrollDelta::LineDelta(0.0, y),
        phase: TouchPhase::Moved,
    }
}

/// Tick the engine at ~60 fps for `ms` of wall-clock time, the way
/// `WindowHost::frame` does (update, wheel, render). Composing is expensive,
/// so only every eighth tick renders the picture.
async fn run_for(engine: &mut Engine, ms: u64) -> anyhow::Result<()> {
    let mut slept = 0u64;
    let mut tick = 0u32;
    while slept < ms {
        engine.update().await?;
        engine.handle_wheel().await?;
        if tick % 8 == 0 {
            engine.compose_frame()?;
        }
        tick += 1;
        std::thread::sleep(std::time::Duration::from_millis(16));
        slept += 16;
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let root = std::env::args().nth(1).expect("game root required");
    let mut engine = Engine::new(config(&root)).await?;
    // `start` opens the title; the intro unfolds on the wall clock (~2.5 s),
    // then a click on the NEW GAME row starts the story like a player would.
    engine.start().await?;
    run_for(&mut engine, 2800).await?;
    engine.handle_window_event(&move_to(1150.0, 300.0)).await?;
    engine.handle_window_event(&button(ElementState::Pressed, WinitMouseButton::Left)).await?;
    engine
        .handle_window_event(&button(ElementState::Released, WinitMouseButton::Left))
        .await?;
    run_for(&mut engine, 1600).await?;
    println!("title active after NEW GAME: {}", engine.is_title_active());

    // Wait until a text window is parked on a click wait, then advance a few
    // lines like a reader, so the backlog has several records to scroll. Page
    // waits release on a click as well (`wait_task` resumes on the decide key).
    let mut parked = 0u32;
    for iteration in 0..3000u32 {
        engine.update().await?;
        engine.handle_wheel().await?;
        let wait = engine.vm_state().wait_state();
        let on_text = matches!(wait, WaitState::Click | WaitState::Page)
            && engine.vm_state().state().scene.text.visible;
        if on_text {
            parked += 1;
            if parked > 24 {
                break;
            }
            // Click to advance (press + release on the text window).
            engine.handle_window_event(&button(ElementState::Pressed, WinitMouseButton::Left)).await?;
            engine
                .handle_window_event(&button(ElementState::Released, WinitMouseButton::Left))
                .await?;
        }
        if iteration % 500 == 0 {
            println!("... iteration {iteration} wait={wait:?} records={}", engine.vm_state().state().scene.log.len());
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    let records = engine.vm_state().state().scene.log.len();
    println!("parked on text with {records} backlog records");
    let visible = engine.vm_state().state().scene.text.visible;
    println!(
        "parked on text: wait={:?} visible={visible}",
        engine.vm_state().wait_state()
    );

    // 1) Wheel up in the ADV scene must open the backlog.
    engine.handle_window_event(&move_to(640.0, 360.0)).await?;
    engine.handle_window_event(&wheel(1.0)).await?;
    run_for(&mut engine, 500).await?;
    println!("after wheel up: backlog open = {}", engine.backlog().is_open());
    if engine.backlog().is_open() {
        std::fs::write(
            "/tmp/opencode/backlog_check_wheel.png",
            engine.compose_frame()?.to_png()?,
        )?;
        let before = engine.backlog().scroll_y();
        // One more notch scrolls the open screen.
        engine.handle_window_event(&wheel(1.0)).await?;
        engine.update().await?;
        engine.handle_wheel().await?;
        println!(
            "backlog scroll y after one notch: {} -> {}",
            before,
            engine.backlog().scroll_y()
        );
        // Close with a click on BACK (rect 1158..1260, 664..712).
        engine.handle_window_event(&move_to(1209.0, 688.0)).await?;
        engine.handle_window_event(&button(ElementState::Pressed, WinitMouseButton::Left)).await?;
        engine
            .handle_window_event(&button(ElementState::Released, WinitMouseButton::Left))
            .await?;
        run_for(&mut engine, 500).await?;
        println!("after BACK click: backlog open = {}", engine.backlog().is_open());
    }

    // 2) Quick menu: reveal the bar with the pointer, click the BACKLOG
    // button (x 1020..1060, y 687..719).
    engine.handle_window_event(&move_to(1040.0, 700.0)).await?;
    run_for(&mut engine, 400).await?;
    println!("quick menu visible: {}", engine.quick_menu().is_visible());
    engine.handle_window_event(&button(ElementState::Pressed, WinitMouseButton::Left)).await?;
    engine
        .handle_window_event(&button(ElementState::Released, WinitMouseButton::Left))
        .await?;
    run_for(&mut engine, 500).await?;
    println!("after BACKLOG click: backlog open = {}", engine.backlog().is_open());
    if engine.backlog().is_open() {
        std::fs::write(
            "/tmp/opencode/backlog_check_button.png",
            engine.compose_frame()?.to_png()?,
        )?;
        // Close with a right click (`push_key & KEY_RCLICK`).
        engine
            .handle_window_event(&button(ElementState::Pressed, WinitMouseButton::Right))
            .await?;
        engine
            .handle_window_event(&button(ElementState::Released, WinitMouseButton::Right))
            .await?;
        run_for(&mut engine, 500).await?;
        println!("after right click: backlog open = {}", engine.backlog().is_open());
    }

    // The engine must still be parked on the same ADV line.
    println!(
        "final: wait={:?} backlog={}",
        engine.vm_state().wait_state(),
        engine.backlog().is_open()
    );
    Ok(())
}
