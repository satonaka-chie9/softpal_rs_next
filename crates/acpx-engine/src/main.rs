//! ACPX Engine main entry point

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use acpx_engine::{config::EngineConfig, run_window, archive::ArchiveManager, script::ScriptVM};

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the engine
    Run {
        /// Game root directory (containing .bin archives)
        #[arg(value_name = "GAME_ROOT")]
        game_root: Option<PathBuf>,

        /// User data directory
        #[arg(long)]
        user_root: Option<PathBuf>,

        /// Window width
        #[arg(long, default_value_t = 1280)]
        width: u32,

        /// Window height
        #[arg(long, default_value_t = 720)]
        height: u32,

        /// Window title
        #[arg(long, default_value = "ACPX Engine")]
        title: String,

        /// Enable audio
        #[arg(long, default_value_t = true)]
        audio: bool,

        /// Disable audio
        #[arg(long, default_value_t = false)]
        no_audio: bool,

        /// Enable debug logging
        #[arg(long, default_value_t = false)]
        debug: bool,

        /// Text language (jp, cn, tc)
        #[arg(long, default_value = "jp")]
        lang: String,

        /// Custom font file
        #[arg(long)]
        font_file: Option<PathBuf>,

        /// Fullscreen mode
        #[arg(long, default_value_t = false)]
        fullscreen: bool,

        /// VSync
        #[arg(long, default_value_t = true)]
        vsync: bool,

        /// Target FPS
        #[arg(long, default_value_t = 60)]
        fps: u32,

        /// Renderer backend (auto, wgpu, software)
        #[arg(long, default_value = "auto")]
        renderer: String,

        /// Audio backend (auto, kira, symphonia)
        #[arg(long, default_value = "auto")]
        audio_backend: String,

        /// Save slot to load on startup
        #[arg(long)]
        load_slot: Option<u32>,

        /// Headless story runs: write a save image to this normal slot the
        /// first time the script parks on a displayed message
        #[arg(long)]
        headless_save_slot: Option<u32>,

        /// Headless story runs: park count `--headless-save-slot` waits for
        /// before it writes (default: the first click wait)
        #[arg(long, default_value_t = 1)]
        headless_save_parks: u32,

        /// Comma-separated save/load-screen inputs for headless story runs,
        /// applied one per frame: `hover:XxY`, `press:XxY`, `release:XxY`,
        /// `click:XxY`, `escape`, `wait:N`, `page:N`
        #[arg(long)]
        file_steps: Option<String>,

        /// Open the save/load screen in this mode at the first park of a
        /// headless story run: `save`, `load` or `load-only`
        #[arg(long)]
        headless_file_screen: Option<String>,

        /// Run in headless mode (no window)
        #[arg(long, default_value_t = false)]
        headless: bool,

        /// Advance messages automatically in headless mode (no player)
        #[arg(long, default_value_t = false)]
        auto_advance: bool,

        /// Show the title screen in headless mode instead of loading the entry
        /// script, so frames are composed on the same timeline as the window
        #[arg(long, default_value_t = false)]
        headless_title: bool,

        /// Load one script file directly in headless mode (diagnostics), e.g.
        /// `a_prologue_05_10`, instead of walking the flow scripts to it
        #[arg(long)]
        headless_script: Option<String>,

        /// Open the CONFIG screen in headless mode, so its transitions and the
        /// resulting settings can be inspected without a window
        #[arg(long, default_value_t = false)]
        headless_config: bool,

        /// Comma-separated CONFIG inputs, applied one per frame after the
        /// 300 ms intro: `tab:N`, `hover:XxY`, `click:XxY`, `drag:XxY`,
        /// `release:XxY`, `wheel:N`, `default`, `exit:N`, `left`, `right`,
        /// `escape`, `wait:N`
        #[arg(long)]
        config_steps: Option<String>,

        /// Headless frame count
        #[arg(long, default_value_t = 1000)]
        headless_frames: u32,

        /// Comma-separated 1-based choice picks for headless runs, one per menu
        /// (default: the first entry of every menu)
        #[arg(long)]
        headless_choices: Option<String>,

        /// Comma-separated menu inputs for headless runs, applied one per frame
        /// before the route pick: `up`, `down`, `left`, `right`, `enter`,
        /// `hover:XxY`, `click:XxY`
        #[arg(long)]
        headless_menu_keys: Option<String>,

        /// Directory that receives a PNG of every menu state in headless runs
        /// (`menu_001.png`, `menu_002.png`, ...)
        #[arg(long)]
        headless_menu_png: Option<PathBuf>,

        /// Directory that receives the composed frame every 300 headless frames
        /// (`frame_0000.png`, `frame_0300.png`, ...), the same picture the
        /// window presents
        #[arg(long)]
        headless_frame_png: Option<PathBuf>,

        /// Print one line per active `proc_trans` layer per headless frame,
        /// showing the interpolated position, zoom, rotation and alpha
        #[arg(long, default_value_t = false)]
        headless_layer_trace: bool,

        /// Hold the pointer in the bottom strip of headless story runs, so the
        /// ADV quick menu bar appears in the frame dumps
        #[arg(long, default_value_t = false)]
        headless_quick: bool,

        /// Comma-separated popup-menu inputs for headless story runs, applied
        /// one per frame: `open:XxY`, `hover:XxY`, `press:XxY`,
        /// `release:XxY`, `click:XxY`, `escape`, `up`, `down`, `left`,
        /// `right`, `enter`, `wait:N`
        #[arg(long)]
        popup_steps: Option<String>,

        /// Directory that receives a PNG after every popup step
        /// (`popup_001.png`, ...)
        #[arg(long)]
        popup_png: Option<PathBuf>,

        /// Open the backlog screen at `--backlog-frame` of a headless story
        /// run, the way the wheel-up and the CB_LOG button do
        #[arg(long, default_value_t = false)]
        headless_backlog: bool,

        /// Frame a `--headless-backlog` run opens the backlog on
        #[arg(long, default_value_t = 60)]
        backlog_frame: u32,

        /// Directory that receives a PNG every 60 frames while the backlog is
        /// open (`backlog_0000.png`, ...)
        #[arg(long)]
        backlog_png: Option<PathBuf>,

        /// Headless story runs: replay this backlog record once the history
        /// holds it, the way the replay button and its YES answer do, and
        /// let the scene seek run
        #[arg(long)]
        headless_backlog_jump: Option<u32>,
    },
    
    /// Extract archive files
    Extract {
        /// Game root directory
        #[arg(value_name = "GAME_ROOT")]
        game_root: PathBuf,
        
        /// Archive name to extract (e.g., haison.bin)
        #[arg(value_name = "ARCHIVE")]
        archive: String,
        
        /// Output directory
        #[arg(value_name = "OUTPUT_DIR")]
        output_dir: PathBuf,
    },
    
    /// List archive contents
    List {
        /// Game root directory
        #[arg(value_name = "GAME_ROOT")]
        game_root: PathBuf,
        
        /// Archive name to list
        #[arg(value_name = "ARCHIVE")]
        archive: String,
    },
    
    /// Disassemble script(s)
    Disasm {
        /// Game root directory
        #[arg(value_name = "GAME_ROOT")]
        game_root: PathBuf,
        
        /// Specific script name (optional, disassembles all if omitted)
        #[arg(value_name = "SCRIPT")]
        script: Option<String>,
    },
}

#[derive(Debug, Parser)]
#[command(name = "acpx-engine")]
#[command(about = "ACPX Engine (ESCUDE) port in Rust")]
#[command(version)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

fn main() -> Result<()> {
    let args = Args::parse();

    // Diagnostic commands need the same logging the engine sets up in
    // `Engine::new`; otherwise load failures are silent.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    // The window path owns the main thread (winit requires the event loop
    // there), so only the non-window commands go through Tokio.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    match args.command {
        Command::Run { game_root, user_root, width, height, title, audio, no_audio, debug, lang, font_file, fullscreen, vsync, fps, renderer, audio_backend, load_slot, headless_save_slot, headless_save_parks, file_steps, headless_file_screen, headless, headless_frames, auto_advance, headless_title, headless_script, headless_config, config_steps, headless_choices, headless_menu_keys, headless_menu_png, headless_frame_png, headless_layer_trace, headless_quick, popup_steps, popup_png, headless_backlog, backlog_frame, backlog_png, headless_backlog_jump } => {
            run_command(&runtime, game_root, user_root, width, height, title, audio, no_audio, debug, lang, font_file, fullscreen, vsync, fps, renderer, audio_backend, load_slot, headless_save_slot, headless_save_parks, file_steps, headless_file_screen, headless, headless_frames, auto_advance, headless_title, headless_script.as_deref(), headless_config, config_steps.as_deref(), headless_choices.as_deref(), headless_menu_keys.as_deref(), headless_menu_png.as_deref(), headless_frame_png.as_deref(), headless_layer_trace, headless_quick, popup_steps.as_deref(), popup_png.as_deref(), headless_backlog, backlog_frame, backlog_png.as_deref(), headless_backlog_jump)
        }
        Command::Extract { game_root, archive, output_dir } => {
            runtime.block_on(extract_command(game_root, archive, output_dir))
        }
        Command::List { game_root, archive } => {
            runtime.block_on(list_command(game_root, archive))
        }
        Command::Disasm { game_root, script } => {
            runtime.block_on(disasm_command(game_root, script))
        }
    }
}

fn run_command(
    runtime: &tokio::runtime::Runtime,
    game_root: Option<PathBuf>,
    user_root: Option<PathBuf>,
    width: u32,
    height: u32,
    title: String,
    audio: bool,
    no_audio: bool,
    debug: bool,
    lang: String,
    font_file: Option<PathBuf>,
    fullscreen: bool,
    vsync: bool,
    fps: u32,
    renderer: String,
    audio_backend: String,
    load_slot: Option<u32>,
    headless_save_slot: Option<u32>,
    headless_save_parks: u32,
    file_steps: Option<String>,
    headless_file_screen: Option<String>,
    headless: bool,
    headless_frames: u32,
    auto_advance: bool,
    headless_title: bool,
    headless_script: Option<&str>,
    headless_config: bool,
    config_steps: Option<&str>,
    headless_choices: Option<&str>,
    headless_menu_keys: Option<&str>,
    headless_menu_png: Option<&Path>,
    headless_frame_png: Option<&Path>,
    headless_layer_trace: bool,
    headless_quick: bool,
    popup_step_list: Option<&str>,
    popup_png_dir: Option<&Path>,
    headless_backlog: bool,
    backlog_frame: u32,
    backlog_png_dir: Option<&Path>,
    headless_backlog_jump: Option<u32>,
) -> Result<()> {
    let game_root = game_root.unwrap_or_else(|| {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    });

    if !game_root.exists() {
        anyhow::bail!("Game root does not exist: {:?}", game_root);
    }

    println!("ACPX Engine starting...");
    println!("Game root: {:?}", game_root);

    let config = EngineConfig {
        game_root,
        user_root,
        width,
        height,
        title,
        audio_enabled: audio && !no_audio,
        debug,
        language: lang,
        font_file,
        fullscreen,
        vsync,
        target_fps: fps,
        renderer: match renderer.as_str() {
            "wgpu" => acpx_engine::config::RendererBackend::Wgpu,
            "software" => acpx_engine::config::RendererBackend::Software,
            _ => acpx_engine::config::RendererBackend::Auto,
        },
        audio: match audio_backend.as_str() {
            "kira" => acpx_engine::config::AudioBackend::Kira,
            "symphonia" => acpx_engine::config::AudioBackend::Symphonia,
            _ => acpx_engine::config::AudioBackend::Auto,
        },
    };

    if headless {
        runtime.block_on(run_headless(
            config,
            load_slot,
            headless_save_slot,
            headless_save_parks,
            file_steps.as_deref(),
            headless_file_screen.as_deref(),
            headless_frames,
            auto_advance,
            headless_title,
            headless_script,
            headless_config,
            config_steps,
            headless_choices,
            headless_menu_keys,
            headless_menu_png,
            headless_frame_png,
            headless_layer_trace,
            headless_quick,
            popup_step_list,
            popup_png_dir,
            headless_backlog,
            backlog_frame,
            backlog_png_dir,
            headless_backlog_jump,
        ))
    } else {
        run_window(config, auto_advance)
    }
}

async fn extract_command(game_root: PathBuf, archive: String, output_dir: PathBuf) -> Result<()> {
    println!("Loading archive: {}", archive);
    let mut manager = ArchiveManager::new(&game_root).await?;
    
    if let Some(arc) = manager.get_archive(&archive) {
        println!("Extracting {} entries to {:?}...", arc.entries().len(), output_dir);
        arc.extract_all(&output_dir)?;
        println!("Extraction complete!");
    } else {
        anyhow::bail!("Archive not found: {}", archive);
    }
    
    Ok(())
}

async fn list_command(game_root: PathBuf, archive: String) -> Result<()> {
    println!("Loading archive: {}", archive);
    let mut manager = ArchiveManager::new(&game_root).await?;
    
    if let Some(arc) = manager.get_archive(&archive) {
        let entries = arc.entries();
        println!("{} entries:", entries.len());
        for (i, entry) in entries.iter().enumerate() {
            if entry.is_compressed {
                println!(
                    "  [{}] {} ({} bytes stored, {} bytes unpacked)",
                    i, entry.name, entry.compressed_size, entry.uncompressed_size
                );
            } else {
                println!("  [{}] {} ({} bytes)", i, entry.name, entry.compressed_size);
            }
        }
    } else {
        anyhow::bail!("Archive not found: {}", archive);
    }
    
    Ok(())
}

/// Parse the `--headless-choices` list: 1-based picks ("2,1,3") become 0-based
/// menu indices; entries past the list select the first option.
fn parse_choices(list: Option<&str>) -> Vec<usize> {
    list.unwrap_or("")
        .split(',')
        .filter_map(|item| item.trim().parse::<usize>().ok())
        .map(|pick| pick.saturating_sub(1))
        .collect()
}

/// One scripted menu input of `--headless-menu-keys`.
#[derive(Debug, Clone, Copy)]
enum MenuKey {
    /// Arrow: `-1` previous entry, `1` next entry.
    Move(isize),
    /// Decide key on the hovered or cursor entry.
    Confirm,
    /// Mouse position in screen coordinates.
    Hover(f32, f32),
    /// Left click (press and release) at a screen position.
    Click(f32, f32),
}

/// Parse `(x,y)` written as `XxY` so the token list can stay comma separated.
fn parse_point(text: &str) -> Option<(f32, f32)> {
    let (x, y) = text.split_once('x')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

/// Parse the `--headless-menu-keys` list, one input per entry.
fn parse_menu_keys(list: Option<&str>) -> Vec<MenuKey> {
    let mut keys = Vec::new();
    for token in list.unwrap_or("").split(',').map(str::trim) {
        if token.is_empty() {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        match lower.as_str() {
            "up" | "left" => keys.push(MenuKey::Move(-1)),
            "down" | "right" => keys.push(MenuKey::Move(1)),
            "enter" | "confirm" => keys.push(MenuKey::Confirm),
            other => {
                if let Some(point) = other.strip_prefix("hover:").and_then(parse_point) {
                    keys.push(MenuKey::Hover(point.0, point.1));
                } else if let Some(point) = other.strip_prefix("click:").and_then(parse_point) {
                    keys.push(MenuKey::Click(point.0, point.1));
                } else {
                    eprintln!("Unknown --headless-menu-keys token: {token}");
                }
            }
        }
    }
    keys
}

/// One scripted CONFIG input of `--config-steps`.
#[derive(Debug, Clone, Copy)]
enum ConfigStep {
    /// Switch to a 1-based tab.
    Tab(usize),
    Hover(f32, f32),
    Press(f32, f32),
    Click(f32, f32),
    Drag(f32, f32),
    Release(f32, f32),
    Default,
    /// Press and release one of the three exit entries (1-based).
    Exit(usize),
    Key(i32),
    /// Mouse wheel in native `gms.z` units: a positive count increases the
    /// hovered slider by 5 per notch, a negative count decreases it.
    Wheel(i32),
    /// Spend a frame without input, so dumps can show a settled page.
    Wait,
}

/// Parse `--config-steps`.
fn parse_config_steps(list: Option<&str>) -> Vec<ConfigStep> {
    let mut steps = Vec::new();
    for token in list.unwrap_or("").split(',').map(str::trim) {
        if token.is_empty() {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if let Some(value) = lower.strip_prefix("tab:") {
            if let Ok(index) = value.trim().parse::<usize>() {
                steps.push(ConfigStep::Tab(index.saturating_sub(1)));
            }
        } else if let Some(point) = lower.strip_prefix("hover:").and_then(parse_point) {
            steps.push(ConfigStep::Hover(point.0, point.1));
        } else if let Some(point) = lower.strip_prefix("press:").and_then(parse_point) {
            steps.push(ConfigStep::Press(point.0, point.1));
        } else if let Some(point) = lower.strip_prefix("click:").and_then(parse_point) {
            steps.push(ConfigStep::Click(point.0, point.1));
        } else if let Some(point) = lower.strip_prefix("drag:").and_then(parse_point) {
            steps.push(ConfigStep::Drag(point.0, point.1));
        } else if let Some(point) = lower.strip_prefix("release:").and_then(parse_point) {
            steps.push(ConfigStep::Release(point.0, point.1));
        } else if lower == "wheel" {
            steps.push(ConfigStep::Wheel(1));
        } else if let Some(value) = lower.strip_prefix("wheel:") {
            // `wheel:up` / `wheel:down` for one notch, `wheel:3` / `wheel:-2`
            // for a counted scroll (each notch is the native 5 points).
            let notches = match value.trim() {
                "up" | "+" => Some(1),
                "down" | "-" => Some(-1),
                text => text.parse::<i32>().ok(),
            };
            match notches {
                Some(notches) => steps.push(ConfigStep::Wheel(notches)),
                None => eprintln!("Unknown --config-steps token: {token}"),
            }
        } else if let Some(value) = lower.strip_prefix("exit:") {
            if let Ok(index) = value.trim().parse::<usize>() {
                steps.push(ConfigStep::Exit(index.saturating_sub(1)));
            }
        } else if let Some(value) = lower.strip_prefix("wait:") {
            if let Ok(count) = value.trim().parse::<usize>() {
                steps.extend(std::iter::repeat(ConfigStep::Wait).take(count));
            }
        } else if lower == "wait" {
            steps.push(ConfigStep::Wait);
        } else {
            match lower.as_str() {
                "default" => steps.push(ConfigStep::Default),
                "left" => steps.push(ConfigStep::Key(-1)),
                "right" => steps.push(ConfigStep::Key(1)),
                "escape" => steps.push(ConfigStep::Key(0)),
                other => eprintln!("Unknown --config-steps token: {other}"),
            }
        }
    }
    steps
}

/// One scripted popup-menu input of `--popup-steps`.
#[derive(Debug, Clone, Copy)]
enum PopupStep {
    /// Open the menu the way `popup_menu()` does, at `(x, y)`.
    Open(f32, f32),
    Hover(f32, f32),
    Press(f32, f32),
    Release(f32, f32),
    Click(f32, f32),
    Escape,
    Up,
    Down,
    Left,
    Right,
    Enter,
    /// Spend frames without input, so the 300 ms fade settles first.
    Wait(u32),
}

/// Parse `--popup-steps`.
/// One scripted input of `--file-steps`, applied to the save/load screen.
#[derive(Debug, Clone, Copy)]
enum FileStep {
    Hover(f32, f32),
    Press(f32, f32),
    Release(f32, f32),
    Click(f32, f32),
    Escape,
    Wait(u32),
    Page(usize),
}

fn parse_file_steps(list: Option<&str>) -> Vec<FileStep> {
    let mut steps = Vec::new();
    for token in list.unwrap_or("").split(',').map(str::trim) {
        if token.is_empty() {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if let Some(point) = lower.strip_prefix("hover:").and_then(parse_point) {
            steps.push(FileStep::Hover(point.0, point.1));
        } else if let Some(point) = lower.strip_prefix("press:").and_then(parse_point) {
            steps.push(FileStep::Press(point.0, point.1));
        } else if let Some(point) = lower.strip_prefix("release:").and_then(parse_point) {
            steps.push(FileStep::Release(point.0, point.1));
        } else if let Some(point) = lower.strip_prefix("click:").and_then(parse_point) {
            steps.push(FileStep::Click(point.0, point.1));
        } else if let Some(value) = lower.strip_prefix("page:") {
            match value.trim().parse::<usize>() {
                Ok(page) => steps.push(FileStep::Page(page)),
                Err(_) => eprintln!("Unknown --file-steps token: {token}"),
            }
        } else if let Some(value) = lower.strip_prefix("wait:") {
            match value.trim().parse::<u32>() {
                Ok(count) => steps.push(FileStep::Wait(count.max(1))),
                Err(_) => eprintln!("Unknown --file-steps token: {token}"),
            }
        } else {
            match lower.as_str() {
                "wait" => steps.push(FileStep::Wait(1)),
                "escape" | "cancel" => steps.push(FileStep::Escape),
                other => eprintln!("Unknown --file-steps token: {other}"),
            }
        }
    }
    steps
}

fn apply_file_step(engine: &mut acpx_engine::Engine, step: FileStep) -> bool {
    match step {
        FileStep::Hover(x, y) => {
            if let Some(screen) = engine.file_screen_mut() {
                screen.hover(x, y);
            }
        }
        FileStep::Press(x, y) => {
            if let Some(screen) = engine.file_screen_mut() {
                screen.press(x, y);
            }
        }
        FileStep::Release(x, y) => {
            if let Some(screen) = engine.file_screen_mut() {
                screen.release(x, y);
            }
        }
        FileStep::Click(x, y) => {
            if let Some(screen) = engine.file_screen_mut() {
                screen.press(x, y);
                screen.release(x, y);
            }
        }
        FileStep::Escape => {
            if let Some(screen) = engine.file_screen_mut() {
                screen.key(acpx_engine::input::KeyCode::from(
                    winit::keyboard::KeyCode::Escape,
                ));
            }
        }
        FileStep::Wait(_) => {}
        FileStep::Page(page) => {
            if let Some(screen) = engine.file_screen_mut() {
                screen.debug_set_page(page);
            }
        }
    }
    // Report whether the screen closed, so the driver can stop.
    !engine.is_file_screen_open()
}

fn parse_popup_steps(list: Option<&str>) -> Vec<PopupStep> {
    let mut steps = Vec::new();
    for token in list.unwrap_or("").split(',').map(str::trim) {
        if token.is_empty() {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if let Some(point) = lower.strip_prefix("open:").and_then(parse_point) {
            steps.push(PopupStep::Open(point.0, point.1));
        } else if let Some(point) = lower.strip_prefix("hover:").and_then(parse_point) {
            steps.push(PopupStep::Hover(point.0, point.1));
        } else if let Some(point) = lower.strip_prefix("press:").and_then(parse_point) {
            steps.push(PopupStep::Press(point.0, point.1));
        } else if let Some(point) = lower.strip_prefix("release:").and_then(parse_point) {
            steps.push(PopupStep::Release(point.0, point.1));
        } else if let Some(point) = lower.strip_prefix("click:").and_then(parse_point) {
            steps.push(PopupStep::Click(point.0, point.1));
        } else if let Some(value) = lower.strip_prefix("wait:") {
            match value.trim().parse::<u32>() {
                Ok(count) => steps.push(PopupStep::Wait(count.max(1))),
                Err(_) => eprintln!("Unknown --popup-steps token: {token}"),
            }
        } else {
            match lower.as_str() {
                "wait" => steps.push(PopupStep::Wait(1)),
                "escape" | "cancel" => steps.push(PopupStep::Escape),
                "up" => steps.push(PopupStep::Up),
                "down" => steps.push(PopupStep::Down),
                "left" => steps.push(PopupStep::Left),
                "right" => steps.push(PopupStep::Right),
                "enter" | "confirm" => steps.push(PopupStep::Enter),
                other => eprintln!("Unknown --popup-steps token: {other}"),
            }
        }
    }
    steps
}

/// Feed one scripted input to the popup menu.
fn apply_popup_step(engine: &mut acpx_engine::Engine, step: PopupStep) {
    use winit::keyboard::KeyCode as WinitKeyCode;
    match step {
        PopupStep::Open(x, y) => {
            engine.open_popup_at(x);
            engine.popup_hover(x, y);
        }
        PopupStep::Hover(x, y) => engine.popup_hover(x, y),
        PopupStep::Press(x, y) => engine.popup_press(x, y),
        PopupStep::Release(x, y) => engine.popup_release(x, y),
        PopupStep::Click(x, y) => {
            engine.popup_press(x, y);
            engine.popup_release(x, y);
        }
        PopupStep::Escape => engine.popup_key(acpx_engine::input::KeyCode::from(WinitKeyCode::Escape)),
        PopupStep::Up => engine.popup_key(acpx_engine::input::KeyCode::from(WinitKeyCode::ArrowUp)),
        PopupStep::Down => engine.popup_key(acpx_engine::input::KeyCode::from(WinitKeyCode::ArrowDown)),
        PopupStep::Left => engine.popup_key(acpx_engine::input::KeyCode::from(WinitKeyCode::ArrowLeft)),
        PopupStep::Right => engine.popup_key(acpx_engine::input::KeyCode::from(WinitKeyCode::ArrowRight)),
        PopupStep::Enter => engine.popup_key(acpx_engine::input::KeyCode::from(WinitKeyCode::Enter)),
        PopupStep::Wait(_) => {}
    }
}

/// Write the composed picture after a popup step.
fn dump_popup(
    engine: &mut acpx_engine::Engine,
    dir: Option<&Path>,
    counter: &mut usize,
) -> Result<()> {
    let Some(dir) = dir else {
        return Ok(());
    };
    std::fs::create_dir_all(dir)?;
    *counter += 1;
    let path = dir.join(format!("popup_{:03}.png", *counter));
    std::fs::write(&path, engine.compose_frame()?.to_png()?)?;
    println!("Popup image: {}", path.display());
    Ok(())
}

/// Feed one scripted input to the CONFIG screen.
fn apply_config_step(engine: &mut acpx_engine::Engine, step: ConfigStep) {
    let Some(screen) = engine.config_mut() else {
        return;
    };
    match step {
        ConfigStep::Tab(index) => screen.set_page(acpx_engine::config_screen::Page::from_index(index)),
        ConfigStep::Hover(x, y) => {
            screen.hover(x, y);
        }
        ConfigStep::Press(x, y) => screen.press(x, y),
        ConfigStep::Click(x, y) => {
            screen.press(x, y);
            screen.release(x, y);
        }
        ConfigStep::Drag(x, y) => screen.drag(x, y),
        ConfigStep::Release(x, y) => screen.release(x, y),
        ConfigStep::Default => {
            // Centre of `sp_index_default`.
            screen.press(1200.0, 30.0);
            screen.release(1200.0, 30.0);
        }
        ConfigStep::Exit(index) => {
            let x = [971.0, 1091.0, 1209.0][index.min(2)];
            screen.press(x, 689.0);
            screen.release(x, 689.0);
        }
        ConfigStep::Wait => {}
        ConfigStep::Wheel(notches) => screen.wheel(notches),
        ConfigStep::Key(delta) => {
            use winit::keyboard::KeyCode as WinitKeyCode;
            let key = match delta {
                -1 => WinitKeyCode::ArrowLeft,
                1 => WinitKeyCode::ArrowRight,
                _ => WinitKeyCode::Escape,
            };
            screen.key(acpx_engine::input::KeyCode::from(key));
        }
    }
}

async fn run_headless(
    config: acpx_engine::config::EngineConfig,
    load_slot: Option<u32>,
    headless_save_slot: Option<u32>,
    headless_save_parks: u32,
    file_step_list: Option<&str>,
    file_screen_mode: Option<&str>,
    frames: u32,
    auto_advance: bool,
    headless_title: bool,
    headless_script: Option<&str>,
    headless_config: bool,
    config_step_list: Option<&str>,
    choice_list: Option<&str>,
    menu_key_list: Option<&str>,
    menu_png_dir: Option<&Path>,
    frame_png_dir: Option<&Path>,
    headless_layer_trace: bool,
    headless_quick: bool,
    popup_step_list: Option<&str>,
    popup_png_dir: Option<&Path>,
    headless_backlog: bool,
    backlog_frame: u32,
    backlog_png_dir: Option<&Path>,
    headless_backlog_jump: Option<u32>,
) -> Result<()> {
    println!("Running in headless mode for {} frames...", frames);

    let choices = parse_choices(choice_list);
    let mut choice_cursor = 0usize;
    let config_steps = parse_config_steps(config_step_list);
    let mut config_step_cursor = 0usize;
    let mut config_last = String::new();
    let menu_keys = parse_menu_keys(menu_key_list);
    let mut menu_key_cursor = 0usize;
    let mut menu_was_open = false;
    let mut menu_dumped = false;
    let mut menu_dumps = 0usize;
    let popup_steps = parse_popup_steps(popup_step_list);
    let mut popup_step_cursor = 0usize;
    let mut popup_wait = 0u32;
    let mut popup_dumps = 0usize;
    let mut backlog_last = String::new();
    let mut backlog_dumps = 0usize;

    let mut engine = acpx_engine::Engine::new(config).await?;
    if let Some(slot) = load_slot {
        // `--load-slot N`: restore a save image instead of a fresh story.
        engine.start_story().await?;
        let loaded = engine.load_game_from(slot as usize).await?;
        if loaded {
            println!("Load: slot {} restored, story re-enters at the saved line", slot);
        } else {
            println!("Load: slot {} has no readable save", slot);
        }
    } else if let Some(name) = headless_script {
        engine.start_named_script(name).await?;
    } else if headless_config {
        engine.open_config().await?;
    } else if headless_title {
        engine.start_title().await?;
    } else {
        engine.start_story().await?;
    }
    let mut save_slot_done = headless_save_slot.is_none();
    let mut save_parks_seen = 0u32;
    let mut jump_parks_seen = 0u32;
    let mut jump_done = headless_backlog_jump.is_none();
    let file_steps = parse_file_steps(file_step_list);
    let mut file_step_cursor = 0usize;
    let mut file_wait = 0u32;
    let mut file_dumps = 0usize;
    let mut file_opened = file_screen_mode.is_none();
    let file_screen_open_mode = match file_screen_mode {
        Some("save") => Some(acpx_engine::file_screen::OpenMode::Save),
        Some("load") => Some(acpx_engine::file_screen::OpenMode::Load),
        Some("load-only") => Some(acpx_engine::file_screen::OpenMode::LoadOnly),
        _ => None,
    };

    for frame in 0..frames {
        // The quick menu reveals on a pointer in the bottom strip; keeping the
        // pointer there lets a headless frame dump show the bar.
        if headless_quick {
            engine.quick_menu_hover(640.0, 700.0);
        }
        // The title animates and scene sounds fade on wall-clock time, so a
        // headless run paces its frames like the window does instead of
        // spinning through the intro or a `volume_fade`. The backlog screen
        // fades on the same clock.
        if engine.is_title_active()
            || engine.is_config_active()
            || engine.is_file_screen_open()
            || engine.popup().is_open()
            || engine.backlog().is_open()
            || engine.audio_fading()
        {
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        engine.update().await?;

        // `--headless-layer-trace`: one line per active `proc_trans` layer,
        // sampled from the same interpolated state the renderer draws.
        if headless_layer_trace {
            let scene = &engine.vm_state().state().scene;
            let active: Vec<(usize, u32, u32)> = scene
                .cg
                .trans
                .iter()
                .enumerate()
                .filter_map(|(layer, slot)| {
                    slot.as_ref()
                        .map(|track| (layer, track.elapsed_ms, track.total_ms))
                })
                .collect();
            for (layer, elapsed, total) in active {
                let shown = scene.cg.resolved_layer(layer);
                println!(
                    "Layer trace frame {frame}: layer {layer} id={} {elapsed}/{total} ms x={} y={} zx={} zy={} rot={} alpha={}",
                    shown.id,
                    shown.x,
                    shown.y,
                    shown.zoom_x,
                    shown.zoom_y,
                    shown.rotation,
                    shown.alpha
                );
            }
        }

        // Backlog diagnostics: open the screen the way the wheel-up and the
        // CB_LOG button do, then film it while it is on display.
        if headless_backlog && frame >= backlog_frame && !engine.backlog().is_open() {
            if engine.can_open_backlog() {
                engine.open_backlog();
            }
        }
        // `--headless-file-screen`: open the save/load screen the way the
        // popup entry does, at the first message park.
        if !file_opened
            && engine.vm_state().state().wait_state == acpx_engine::script::WaitState::Click
        {
            if let Some(mode) = file_screen_open_mode {
                engine.open_file_screen(mode).await?;
                println!("File screen: opened in {mode:?} mode");
            }
            file_opened = true;
        }

        // `--file-steps`: one scripted input per frame once the 600 ms intro
        // has settled, then the state after every change.
        if engine.is_file_screen_open() {
            if file_wait > 0 {
                file_wait -= 1;
                if file_wait == 0 && file_step_cursor > 0 {
                    println!(
                        "File step {}/{}: {:?} settled",
                        file_step_cursor,
                        file_steps.len(),
                        file_steps[file_step_cursor - 1]
                    );
                }
            } else if file_step_cursor < file_steps.len() {
                let step = file_steps[file_step_cursor];
                file_step_cursor += 1;
                if let FileStep::Wait(count) = step {
                    file_wait = count.saturating_sub(1);
                } else {
                    let closed = apply_file_step(&mut engine, step);
                    if closed {
                        println!("File screen: closed");
                    }
                }
                println!(
                    "File step {}/{}: {:?} -> page={} mode={:?}",
                    file_step_cursor,
                    file_steps.len(),
                    step,
                    engine
                        .file_screen()
                        .map(|screen| screen.page)
                        .unwrap_or(usize::MAX),
                    engine
                        .file_screen()
                        .map(|screen| screen.mode)
                        .unwrap_or(acpx_engine::file_screen::ScreenMode::Load)
                );
            }
        }

        // `--headless-save-slot`: write the native save image the Nth time
        // the script parks on a displayed message, like a save point.
        if !save_slot_done
            && engine.vm_state().state().wait_state == acpx_engine::script::WaitState::Click
        {
            save_parks_seen += 1;
            if save_parks_seen >= headless_save_parks {
                let slot = headless_save_slot.unwrap() as usize;
                engine.save_game_to(slot).await?;
                println!("Save: wrote save/save_{:03}.dat", slot + 1);
                save_slot_done = true;
            }
        }

        // `--headless-backlog-jump`: replay the record once the story parked
        // enough times (the record index is relative to the newest 256
        // history entries, so a late arm reaches past earlier menus), then
        // let the scene seek run to its message.
        if engine.vm_state().state().wait_state == acpx_engine::script::WaitState::Click {
            jump_parks_seen += 1;
        }
        if let Some(record) = headless_backlog_jump {
            if !jump_done
                && jump_parks_seen >= headless_save_parks.max(1)
                && engine.vm_state().state().wait_state == acpx_engine::script::WaitState::Click
                && (engine.vm_state().state().scene.log.len() > record as usize)
            {
                engine.backlog_jump(record as usize);
                jump_done = true;
                println!("Backlog: replay of record {record} armed");
            }
        }

        if engine.backlog().is_open() {
            let line = engine.backlog().describe();
            if line != backlog_last {
                println!("Backlog: {line}");
                backlog_last = line;
            }
            if let Some(dir) = backlog_png_dir {
                if frame % 60 == 0 {
                    std::fs::create_dir_all(dir)?;
                    let path = dir.join(format!("backlog_{:04}.png", frame));
                    std::fs::write(&path, engine.compose_frame()?.to_png()?)?;
                    backlog_dumps += 1;
                    println!("Backlog image: {}", path.display());
                }
            }
        }

        // Popup diagnostics: the menu fades in over 300 ms on wall-clock time,
        // so `wait:N` steps spend frames before the next input.
        if popup_step_cursor < popup_steps.len() {
            if popup_wait > 0 {
                // `wait:N` spends N frames before the next input; the dump
                // that follows shows the frame the wait settled on.
                let step = popup_steps[popup_step_cursor - 1];
                popup_wait -= 1;
                if popup_wait == 0 {
                    println!(
                        "Popup step {}/{}: {:?} settled -> {}",
                        popup_step_cursor,
                        popup_steps.len(),
                        step,
                        engine.popup().describe()
                    );
                    dump_popup(&mut engine, popup_png_dir, &mut popup_dumps)?;
                }
            } else {
                let step = popup_steps[popup_step_cursor];
                popup_step_cursor += 1;
                if let PopupStep::Wait(count) = step {
                    popup_wait = count.saturating_sub(1);
                } else {
                    apply_popup_step(&mut engine, step);
                }
                println!(
                    "Popup step {}/{}: {:?} -> {}",
                    popup_step_cursor,
                    popup_steps.len(),
                    step,
                    engine.popup().describe()
                );
                dump_popup(&mut engine, popup_png_dir, &mut popup_dumps)?;
            }
        }

        // CONFIG diagnostics: one scripted input per frame once the 300 ms
        // intro has settled, then the state after every change.
        let config_settled = engine
            .config()
            .map(|screen| screen.elapsed_ms() >= acpx_engine::config_screen::TRANSITION_MS)
            .unwrap_or(false);
        if config_settled && config_step_cursor < config_steps.len() {
            let step = config_steps[config_step_cursor];
            config_step_cursor += 1;
            apply_config_step(&mut engine, step);
            println!(
                "Config step {}/{}: {:?} -> {}",
                config_step_cursor,
                config_steps.len(),
                step,
                engine.config().map(|screen| screen.describe()).unwrap_or_default()
            );
        }
        if let Some(screen) = engine.config() {
            let line = screen.describe();
            if line != config_last {
                println!("Config: {line}");
                config_last = line;
            }
        }

        if let Some(title) = engine.title() {
            if frame % 60 == 0 {
                println!("Title: {}", title.describe());
            }
        }

        // Print the geometry the host would draw (frames, cursor, fade) once
        // per menu so a headless run shows the menu state transitions.
        let menu_open = engine.menu().open;
        if !menu_open {
            menu_dumped = false;
        }
        if menu_open && !menu_was_open {
            println!("Menu opened: {}", acpx_engine::menu::describe(&engine.menu().draw()));
        }
        // A player can only act once the frames have faded in, so the first
        // input and the diagnostic image wait for the animation to settle.
        let menu_settled = menu_open && engine.menu().elapsed_ms >= engine.menu().settle_ms();
        if menu_settled && !menu_dumped {
            println!("Menu settled: {}", acpx_engine::menu::describe(&engine.menu().draw()));
            dump_menu(&mut engine, menu_png_dir, &mut menu_dumps)?;
            menu_dumped = true;
        }
        menu_was_open = menu_open;

        // Headless runs have no player: pressing the decide key every frame
        // walks through the messages the way a reader would. Menus take the
        // scripted keys first, then the configured route.
        if auto_advance {
            if engine.vm_state().wait_state() == acpx_engine::script::WaitState::Choice {
                if !menu_settled {
                    // Still fading in: nothing can be picked yet.
                } else if menu_key_cursor < menu_keys.len() {
                    let key = menu_keys[menu_key_cursor];
                    menu_key_cursor += 1;
                    match key {
                        MenuKey::Move(delta) => {
                            engine.menu_move(delta);
                        }
                        MenuKey::Confirm => {
                            engine.menu_confirm();
                        }
                        MenuKey::Hover(x, y) => {
                            engine.menu_hover(x, y);
                        }
                        MenuKey::Click(x, y) => {
                            engine.menu_click(x, y);
                        }
                    }
                    println!(
                        "Menu input {}/{}: {:?} -> {}",
                        menu_key_cursor,
                        menu_keys.len(),
                        key,
                        acpx_engine::menu::describe(&engine.menu().draw())
                    );
                    dump_menu(&mut engine, menu_png_dir, &mut menu_dumps)?;
                } else {
                    let state = engine.vm_state().state();
                    let count = state.options.len();
                    let wanted = choices.get(choice_cursor).copied().unwrap_or(0);
                    let index = wanted.min(count.saturating_sub(1));
                    let label = state
                        .options
                        .get(index)
                        .map(|(_, text, _, _)| text.clone())
                        .unwrap_or_default();
                    println!(
                        "Menu {}: option {}/{} {:?}",
                        choice_cursor + 1,
                        index + 1,
                        count,
                        label
                    );
                    engine.select_option(index);
                    choice_cursor += 1;
                }
            } else if !engine.popup().is_open() && !engine.backlog().is_open() {
                // The popup menu and the backlog are modal: the auto reader
                // must not press its decide key into either.
                engine.handle_key_down(acpx_engine::input::KeyCode::from(
                    winit::keyboard::KeyCode::Enter,
                ));
            }
            // A headless run has no movie player, so a requested movie mode is
            // treated as watched instead of parking the script forever.
            engine.finish_movie_mode();
        }

        if frame % 60 == 0 {
            println!("Frame {}", frame);
        }
        if let Some(dir) = frame_png_dir {
            // Default dump cadence; `ACPX_FRAME_PNG_INTERVAL` narrows it when a
            // diagnostic needs a denser filmstrip.
            let interval: u32 = std::env::var("ACPX_FRAME_PNG_INTERVAL")
                .ok()
                .and_then(|value| value.parse().ok())
                .filter(|value| *value > 0)
                .unwrap_or(300);
            if frame % interval == 0 {
                std::fs::create_dir_all(dir)?;
                let path = dir.join(format!("frame_{:04}.png", frame));
                std::fs::write(&path, engine.compose_frame()?.to_png()?)?;
                let text = &engine.vm_state().state().scene.text;
                println!(
                    "Frame image: {} (text visible={} frame={} body={:?})",
                    path.display(),
                    text.visible,
                    text.frame,
                    text.body.chars().take(18).collect::<String>()
                );
            }
        }

        if engine.game_state.should_exit() {
            println!("Exit requested at frame {}", frame);
            break;
        }

        // `proc_end` and the endings (`proc_credit`) halt the interpreter;
        // there is nothing left to advance.
        if engine.vm_state().state().halted {
            println!("Script finished at frame {}", frame);
            break;
        }
    }

    if let Some(screen) = engine.config() {
        println!("Config final: {}", screen.describe());
    }
    let state = engine.vm_state().state();
    println!(
        "Headless run complete: wait={:?} pc={} script={} credit_bits={} bgm_unlocks={}",
        engine.vm_state().wait_state(),
        state.pc,
        state.script_id,
        state.open_credit,
        state.open_bgm.len()
    );
    Ok(())
}

/// Write the current menu picture when a dump directory was requested.
fn dump_menu(
    engine: &mut acpx_engine::Engine,
    dir: Option<&Path>,
    counter: &mut usize,
) -> Result<()> {
    let Some(dir) = dir else {
        return Ok(());
    };
    let Some(png) = engine.menu_png()? else {
        return Ok(());
    };
    std::fs::create_dir_all(dir)?;
    *counter += 1;
    let path = dir.join(format!("menu_{:03}.png", *counter));
    std::fs::write(&path, png)?;
    println!("Menu image: {}", path.display());
    Ok(())
}

async fn disasm_command(game_root: PathBuf, script: Option<String>) -> Result<()> {
    println!("Loading archives from: {:?}", game_root);
    let manager = ArchiveManager::new(&game_root).await?;

    // Get the script VM
    let script_vm = ScriptVM::new(manager).await?;
    
    if let Some(script_name) = script {
        println!("Disassembling script: {}", script_name);
        let output = script_vm.disassemble(&script_name)?;
        println!("{}", output);
    } else {
        println!("Disassembling all scripts...");
        let output = script_vm.disassemble_all()?;
        println!("{}", output);
    }
    
    Ok(())
}