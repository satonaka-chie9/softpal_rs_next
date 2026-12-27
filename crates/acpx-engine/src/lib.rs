//! ACPX Engine (ESCUDE) port in Rust
//!
//! This crate implements the ACPX visual novel engine used by ESCUDE games
//! such as "廃村少女 ～妖し惑ひの籠の郷～".

pub mod archive;
pub mod backlog;
pub mod cg;
pub mod database;
pub mod lsf;
pub mod lzw;
pub mod menu;
pub mod quick;
pub mod popup;
pub mod mot;
pub mod title;
pub mod localize;
pub mod config_screen;
pub mod names;
pub mod raster;
pub mod native_procs;
pub mod scene;
pub mod script;
pub mod sounds;
pub mod voices;
pub mod vars;
pub mod script_pool;
pub mod vm;
pub mod render;
pub mod window;
pub mod audio;
pub mod audio_scene;
pub mod input;
pub mod save;
pub mod savefile;
pub mod file_screen;
pub mod save_state;
pub mod config;
pub mod game;
pub mod system_data;

#[cfg(all(target_os = "android", feature = "android"))]
pub mod android;

use anyhow::Result;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use crate::cg::{CgInfo, CG_BG, CG_EFX, CG_EV, CG_ST};
use crate::config::EngineConfig;

/// Decode archive member bytes as PNGs, splitting the work across threads
/// when more than one image needs decoding.
///
/// `load_sprite` hands every part of a layered image to this in one go; the
/// `image` decoder is single-threaded per file, but the parts are independent,
/// so N threads decode a standing CG in about 1/N of the serial time.
fn decode_png_members(members: &[(String, Option<Vec<u8>>)]) -> Vec<Option<raster::Image>> {
    fn decode(member: &Option<Vec<u8>>) -> Option<raster::Image> {
        member
            .as_ref()
            .and_then(|data| raster::Image::from_png(data).ok())
    }
    let threads = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1);
    if members.len() < 2 || threads <= 1 {
        return members.iter().map(|(_, data)| decode(data)).collect();
    }
    let chunk_size = members.len().div_ceil(threads);
    std::thread::scope(|scope| {
        let handles: Vec<_> = members
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|(_, data)| decode(data))
                        .collect::<Vec<Option<raster::Image>>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap_or_default())
            .collect()
    })
}

/// First SE track the `MOT` frame sounds use. The script's `proc_se_play`
/// tracks sit below it (`savefile::SE_TRACKS`), like the native `SND_FRE`
/// block after the script SE tracks.
const FRAME_SE_BASE: usize = 20;
/// Text size `P_TEXT` draws with (`init_font(20, 0xffffffff, 0, 0)`).
const MOT_TEXT_SIZE: u32 = 20;

/// SE bank track of a `MOT` frame sound channel.
fn frame_sound_track(channel: i32) -> usize {
    let channel = usize::try_from(channel).unwrap_or(0) % mot::FRAME_SOUND_TRACKS;
    FRAME_SE_BASE + channel
}

/// Decoded scene textures, kept across frames.
///
/// Decoding a 1344x784 PNG or reading an archive member every frame would
/// dominate the frame time, so sprites and text-frame textures are cached by
/// image id.
#[derive(Default)]
struct SceneAssets {
    /// Decoded sprites keyed by image id and layer filter: a filtered layer
    /// is the same art with the native `filter_image` passes applied.
    sprites: HashMap<(i32, i32), Option<Arc<raster::Sprite>>>,
    /// Small scene sheets (place and notice banners), including cached misses.
    scene_images: HashMap<String, Option<Arc<raster::Image>>>,
    frames: [Option<Arc<raster::Image>>; 2],
    /// Layer ids of the last logged scene, so the debug log prints each change
    /// once instead of once per frame.
    last_ids: Vec<i32>,
    /// Bitmap-font sheets of `gfx.bin`, kept across frames so a message change
    /// does not re-read every glyph sheet.
    glyphs: raster::GlyphLibrary,
    /// Menu sprite sheets, loaded once per run (`None` failures included).
    menu_assets: Option<Arc<raster::MenuAssets>>,
    /// `sys\adv\text_ctrl.png`, the quick menu bar patterns.
    quick_sheet: Option<Arc<raster::Image>>,
    quick_sheet_loaded: bool,
    /// `sys\common\popup_menu.png`, the right-click menu sheet.
    popup_sheet: Option<Arc<raster::Image>>,
    popup_sheet_loaded: bool,
    /// `sys\common\notice_frame.png` and `sys\common\confirm_parts.png` for
    /// the popup's TITLE / QUIT dialogs.
    popup_confirm_frame: Option<Arc<raster::Image>>,
    popup_confirm_parts: Option<Arc<raster::Image>>,
    popup_confirm_loaded: bool,
    /// Sheets of the save/load screen (`sys\file.c`).
    file_assets: Option<file_screen::FileAssets>,
    file_assets_loaded: bool,
    /// Backlog sheets: `log_bg`, `log_line`, `log_parts`, `sys_back`.
    log_sheets: [Option<Arc<raster::Image>>; 4],
    log_sheets_loaded: bool,
    /// Localised help strings of the quick menu buttons.
    localize: Option<Arc<localize::Localize>>,
    localize_loaded: bool,
    /// Rendered message surface, cached per (frame, body, dx, dy): drawing a
    /// glyph costs up to nine mask passes, so a message is rasterized once.
    message: Option<((u32, String, i32, i32), Arc<raster::Image>)>,
    /// Running `MOT` animations of the scene layers (`anm_base[i]` of
    /// `adv/view.inc`), keyed by layer index.
    mots: HashMap<usize, SceneMot>,
    /// The ADV click-wait cursor while a line waits for a click
    /// (`click_cursor_on` / `click_cursor_off` of `text.inc`).
    click_cursor: Option<ClickCursor>,
    /// Hash of the render-relevant scene state of the last compose, used to
    /// skip recomposing and re-presenting a parked view.
    signature: Option<u64>,
    /// Last composed frame, re-presented while the scene is unchanged.
    last_frame: Option<raster::Canvas>,
}

/// One running `MOT` animation of a scene layer.
///
/// A CG whose `option` column is not a layered-parts selection is a `MOT`
/// animation (`sprintf(file, "%s.mot", ci.file)` of `set_adv_cg`), and the
/// native plays it on a sprite task anchored at the layer position. The port
/// keeps the player here so it can advance it once per frame and share its
/// sixteen registers with `proc_mot_set` / `proc_mot_get`.
struct SceneMot {
    /// Image id the animation was started for; a different id restarts it.
    id: i32,
    /// Layer filter the bitmaps were prepared with (`filter_anime`).
    filter: i32,
    player: mot::MotPlayer,
    /// Nested animations started by `P_LOAD_NEW` / `P_LOAD_CHILD` in this
    /// layer's priority, in start order.
    children: Vec<MotChild>,
}

/// One nested `MOT` animation loaded from another animation.
struct MotChild {
    player: mot::MotPlayer,
    /// Layer-local origin (parent sprite anchor plus the load coordinates).
    origin: (f32, f32),
}

/// The ADV click-wait cursor (`click_cursor_on` of `text.inc`).
///
/// The native starts the `MOT` animation `mot\adv_keywait.mot` on its own
/// sprite task at `(click_cursor_x, click_cursor_y)` while a line waits for a
/// click, and stops it (`click_cursor_off`) when the wait ends. The anchor is
/// the last glyph of the parked message, so the port keeps the player and the
/// anchor here.
struct ClickCursor {
    player: mot::MotPlayer,
    /// Screen anchor of the animation (`anime_play_id(prio, x, y, ...)`).
    x: f32,
    y: f32,
}

/// Menu sounds the title screen plays on top of its theme (`ev_menu` of
/// `title.c`). The theme itself is started when the title opens and stopped
/// with the channel when the story takes over.
struct TitleAudio {
    cursor: Option<audio::SoundId>,
    click: Option<audio::SoundId>,
    start: Option<audio::SoundId>,
}

/// `gettime(&st)` of `adv_script.inc`: the local wall clock, packed the way
/// the two slots read it — `year*10000 + month*100 + day` and
/// `hour*10000 + min*100 + sec`. A platform without a timezone database
/// falls back to UTC.
fn host_clock() -> (i32, i32) {
    fn parts(now: time::OffsetDateTime) -> (i32, i32) {
        let date = now.year() * 10_000 + u8::from(now.month()) as i32 * 100 + now.day() as i32;
        let time = now.hour() as i32 * 10_000 + now.minute() as i32 * 100 + now.second() as i32;
        (date, time)
    }
    let utc = time::OffsetDateTime::now_utc();
    match time::UtcOffset::current_local_offset() {
        Ok(offset) => match utc.checked_to_offset(offset) {
            Some(local) => parts(local),
            None => parts(utc),
        },
        Err(_) => parts(utc),
    }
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
    /// Title screen while it is on display; `None` once the story runs.
    title: Option<title::TitleScreen>,
    /// Configuration screen while it is on display.
    config_screen: Option<config_screen::ConfigScreen>,
    /// Persisted settings the configuration screen edits.
    config_settings: config_screen::ConfigSettings,
    /// Where those settings are stored.
    config_path: PathBuf,
    /// Native `save/game_data.sys` (`SYSTEMDATA`) path and image.
    system_path: PathBuf,
    system_data: system_data::SystemData,
    /// Last persisted system state, so unchanged frames do not rewrite the file.
    system_signature: u64,
    /// Title music and the menu sounds it triggers.
    title_audio: Option<TitleAudio>,
    /// Adapter that keeps the scene's sound channels audible.
    scene_audio: audio_scene::SceneAudio,
    /// ADV quick menu bar shown by hovering the bottom of the screen.
    quick_menu: quick::QuickMenu,
    /// Right-click popup menu (`sys/popup.inc`).
    popup: popup::Popup,
    /// Backlog screen (`adv/backlog.inc`), opened by the wheel or `CB_LOG`.
    backlog: backlog::Backlog,
    /// Save/load screen (`sys\file.c`).
    file_screen: Option<crate::file_screen::FileScreen>,
    /// Story play time in milliseconds (`getcount(10)` of `save_game_data`).
    play_ms: u64,
    /// Page the file tab cache was built from.
    file_page_cache: Option<usize>,
    /// The game screen captured when an overlay opened (`BACKSCREEN`), which
    /// save previews crop from.
    captured_scene: Option<raster::Canvas>,
    /// Time of the last frame, for the title animation clock.
    title_clock: Option<std::time::Instant>,
    /// Window extent in physical pixels, used to map pointers onto the
    /// logical 1280x720 surface the compositor draws.
    window_size: (u32, u32),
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
        let mut script_vm = vm::VM::new(archive_manager).await?;

        // Initialize render engine
        let render_engine = render::RenderEngine::new(&config).await?;
        
        // Initialize audio engine
        let audio_engine = audio::AudioEngine::new(&config).await?;

        // Initialize input manager
        let input_manager = input::InputManager::new();

        // Initialize save manager: the native engine keeps every slot in
        // `<save_path>\save\`, the port in `<user_root>/save\`.
        let save_user_root = config
            .user_root
            .clone()
            .unwrap_or_else(|| dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")));
        let save_manager = save::SaveManager::new(&save_user_root);

        // Initialize game state
        let game_state = game::GameState::new();

        let window_size = (config.width.max(1), config.height.max(1));
        let config_path = config
            .user_root
            .clone()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("config")
            .join("acpx-config.toml");
        let system_path = save_user_root
            .join("save")
            .join(system_data::SYSTEM_FILE);
        let toml_exists = config_path.exists();
        let mut config_settings = config_screen::ConfigSettings::load(&config_path);
        // `main.c`: `sysfile("save/game_data.sys", &system, sizeof(SYSTEMDATA))`
        // and reset to `init_system_data()` when the version does not match.
        let mut system_data = system_data::SystemData::load(&system_path)
            .unwrap_or_else(system_data::SystemData::new_native);
        if !toml_exists {
            config_settings = system_data.config_settings();
        }
        system_data.apply_boot();
        system_data.apply_state(script_vm.state_mut());
        let system_signature = system_data::state_signature(script_vm.state(), &config_settings);
        let mut quick_menu = quick::QuickMenu::default();
        quick_menu.set_volume(config_settings.master_volume);
        let mut engine = Self {
            config,
            script_vm,
            render_engine,
            audio_engine,
            input_manager,
            save_manager,
            scene_assets: SceneAssets::default(),
            title: None,
            config_screen: None,
            config_settings,
            config_path,
            system_path,
            system_data,
            system_signature,
            title_audio: None,
            scene_audio: audio_scene::SceneAudio::default(),
            quick_menu,
            popup: popup::Popup::default(),
            backlog: backlog::Backlog::default(),
            file_screen: None,
            play_ms: 0,
            file_page_cache: None,
            captured_scene: None,
            title_clock: Some(std::time::Instant::now()),
            window_size,
            game_state,
        };
        // Apply the persisted CONFIG volumes at boot, so the tracks start at
        // the group gains the native engine restores from `system.dat`.
        engine.apply_config_audio();
        // `gettime()` of `adv_script.inc`: the local wall clock the
        // `GVAR_PC_DATE` / `GVAR_PC_TIME` slots read.
        engine.script_vm.set_host_clock(Box::new(host_clock));
        Ok(engine)
    }

    /// Start the engine the way the native executable does: show the title.
    pub async fn start(&mut self) -> Result<()> {
        self.start_title().await
    }

    /// Show the title screen. Falls back to the entry script when the title
    /// artwork is unavailable, so a diagnostic run still reaches the story.
    pub async fn start_title(&mut self) -> Result<()> {
        self.config_screen = None;
        let has_save = self.save_manager.any_exists();
        match title::TitleAssets::load(&mut self.script_vm) {
            Ok(assets) => {
                log::info!("title: ready (save present: {has_save})");
                let cleared = self.script_vm.state().game_clear != 0;
                self.title = Some(title::TitleScreen::new(assets, has_save, cleared));
                self.title_clock = Some(std::time::Instant::now());
                self.start_title_audio();
            }
            Err(err) => {
                log::warn!("title: artwork unavailable ({err:#}); loading the entry script");
                self.script_vm.load_entry_script().await?;
            }
        }
        Ok(())
    }

    /// Load one named script directly (headless diagnostics), bypassing the
    /// flow scripts that would open it.
    pub async fn start_named_script(&mut self, name: &str) -> Result<()> {
        self.config_screen = None;
        self.title = None;
        self.title_clock = None;
        self.stop_title_audio();
        self.script_vm.load_named_script(name)?;
        // The diagnostic scene still anchors the replay ring like a story.
        self.script_vm.init_scene_snapshots();
        Ok(())
    }

    /// Start the entry script directly, as the headless story diagnostics and
    /// the title's NEW GAME entry do.
    pub async fn start_story(&mut self) -> Result<()> {
        self.config_screen = None;
        self.title = None;
        let volume = self.quick_menu.volume;
        self.quick_menu = quick::QuickMenu::default();
        self.quick_menu.set_volume(volume);
        self.title_clock = None;
        self.stop_title_audio();
        self.script_vm.load_entry_script().await?;
        // `init_save_data` records scene snapshot 0, the anchor the replay
        // ring walks from.
        self.script_vm.init_scene_snapshots();
        Ok(())
    }

    /// `title_task` case 1: `play_bgm("sys_title", 1, 0, 0)`, plus the menu
    /// sounds `ev_menu` asks for. A build without the audio feature loads and
    /// plays through the silent backend, so this stays a no-op there.
    fn start_title_audio(&mut self) {
        let bgm = self.load_named_sound(sounds::SoundKind::Bgm, "sys_title");
        let volume = self
            .script_vm
            .sound_entry(sounds::SoundKind::Bgm, "sys_title")
            .map(|entry| entry.volume as f32 / 100.0)
            .unwrap_or(1.0);
        if let Some(id) = bgm {
            if let Err(err) = self.audio_engine.play(id, audio::AudioChannel::Bgm, volume) {
                log::warn!("audio: cannot play the title theme: {err:#}");
            } else {
                log::info!("title: playing sys_title at {:.0}%", volume * 100.0);
            }
        }
        let cursor = self.load_named_sound(sounds::SoundKind::Se, "tit_cursor");
        let click = self.load_named_sound(sounds::SoundKind::Se, "tit_click");
        let start = self.load_named_sound(sounds::SoundKind::Se, "tit_game_start");
        self.title_audio = Some(TitleAudio {
            cursor,
            click,
            start,
        });
    }

    /// Stop the title theme when the story takes over.
    fn stop_title_audio(&mut self) {
        if self.title_audio.take().is_some() {
            if let Err(err) = self.audio_engine.stop(audio::AudioChannel::Bgm) {
                log::warn!("audio: cannot stop the title theme: {err:#}");
            }
        }
    }

    /// Decode a sound the engine code names directly (`play_bgm("sys_title")`)
    /// instead of through a bytecode id.
    fn load_named_sound(&mut self, kind: sounds::SoundKind, name: &str) -> Option<audio::SoundId> {
        let entry = self.script_vm.sound_entry(kind, name)?;
        let file = format!("{}.ogg", entry.file);
        let member = self.script_vm.resolve_member("snd.bin", &file)?;
        let data = self.script_vm.read_archive_member("snd.bin", &member)?;
        let looped = matches!(kind, sounds::SoundKind::Bgm | sounds::SoundKind::Amb);
        match self.audio_engine.load_sound(&data, looped) {
            Ok(id) => Some(id),
            Err(err) => {
                log::warn!("audio: {name:?} ({file}) could not be decoded: {err:#}");
                None
            }
        }
    }

    fn play_title_sound(&mut self, sound: title::TitleSound) {
        let Some(audio) = &self.title_audio else {
            return;
        };
        let (id, name) = match sound {
            title::TitleSound::Cursor => (audio.cursor, "tit_cursor"),
            title::TitleSound::Click => (audio.click, "tit_click"),
            title::TitleSound::Start => (audio.start, "tit_game_start"),
        };
        let Some(id) = id else {
            return;
        };
        if let Err(err) = self.audio_engine.play(id, audio::AudioChannel::Se, 1.0) {
            log::warn!("audio: cannot play {name}: {err:#}");
        }
    }

    /// Whether a scene sound is still fading (headless diagnostics pace their
    /// frames while one is, so the fade runs on the wall clock the native
    /// millisecond task would see).
    pub fn audio_fading(&self) -> bool {
        self.scene_audio.fading()
    }

    /// Title screen, for hosts and diagnostics.
    pub fn title(&self) -> Option<&title::TitleScreen> {
        self.title.as_ref()
    }

    /// Whether the title screen is on display (the configuration screen is a
    /// separate mode painted over it).
    pub fn is_title_active(&self) -> bool {
        self.title.is_some() && self.config_screen.is_none()
    }

    /// Configuration screen, for hosts and diagnostics.
    pub fn config(&self) -> Option<&config_screen::ConfigScreen> {
        self.config_screen.as_ref()
    }

    /// Whether the configuration screen is on display.
    pub fn is_config_active(&self) -> bool {
        self.config_screen.is_some()
    }

    /// Mutable access to the configuration screen, for headless drivers.
    pub fn config_mut(&mut self) -> Option<&mut config_screen::ConfigScreen> {
        self.config_screen.as_mut()
    }

    /// Persisted settings, including the ones the screen has not written yet.
    /// Whether the save/load screen is on display.
    pub fn is_file_screen_open(&self) -> bool {
        self.file_screen.is_some()
    }

    /// The save/load screen, for the headless driver.
    pub fn file_screen(&self) -> Option<&file_screen::FileScreen> {
        self.file_screen.as_ref()
    }

    /// The save/load screen, for the headless driver.
    pub fn file_screen_mut(&mut self) -> Option<&mut file_screen::FileScreen> {
        self.file_screen.as_mut()
    }

    pub fn config_settings(&self) -> &config_screen::ConfigSettings {
        self.config_screen
            .as_ref()
            .map(|screen| screen.settings())
            .unwrap_or(&self.config_settings)
    }

    /// `config_task` case 0: load the art and open the screen over whatever is
    /// on display. The title (or the story) stays parked underneath, so the
    /// back entry returns to it.
    pub async fn open_config(&mut self) -> Result<()> {
        let localize = localize::Localize::load(&mut self.script_vm)?;
        let assets = config_screen::ConfigAssets::load(&mut self.script_vm, &localize);
        log::info!(
            "config: opened on {} (settings: {})",
            if self.title.is_some() { "title" } else { "story" },
            self.config_settings.summary()
        );
        self.config_screen = Some(config_screen::ConfigScreen::new(
            assets,
            localize,
            self.config_settings.clone(),
        ));
        self.apply_config_audio();
        Ok(())
    }

    /// Close the screen and persist what it changed.
    pub fn close_config(&mut self) {
        let Some(screen) = self.config_screen.take() else {
            return;
        };
        self.config_settings = screen.settings().clone();
        if let Err(err) = self.config_settings.save(&self.config_path) {
            log::warn!("config: cannot write {:?}: {err:#}", self.config_path);
        } else {
            log::info!("config: saved {:?}", self.config_path);
        }
        // `sys/config.c` ends with `write_system_data()`.
        self.sync_system_data();
    }

    /// Copy the live registries and config fields into `SYSTEMDATA` and write
    /// `save/game_data.sys` (`save_system_data()` of `global.c`).
    fn sync_system_data(&mut self) {
        self.system_data.apply_config(&self.config_settings);
        self.system_data.capture_state(self.script_vm.state());
        if let Err(err) = self.system_data.write(&self.system_path) {
            log::warn!(
                "system: cannot write {:?}: {err:#}",
                self.system_path
            );
        }
        self.system_signature =
            system_data::state_signature(self.script_vm.state(), &self.config_settings);
    }

    /// Persist `game_data.sys` when a clear flag, unlock or global variable
    /// changed since the last write.
    fn persist_system_if_changed(&mut self) {
        let signature =
            system_data::state_signature(self.script_vm.state(), &self.config_settings);
        if signature != self.system_signature {
            self.sync_system_data();
        }
    }

    /// Push the volume settings to the audio backend (`update_snd_master_fade`
    /// and `update_snd_sound_fade` call `snd_setvol` for the same groups).
    fn apply_config_audio(&mut self) {
        use audio::AudioChannel;
        let settings = self
            .config_screen
            .as_ref()
            .map(|screen| screen.settings().clone())
            .unwrap_or_else(|| self.config_settings.clone());
        // `aud_id[]`: 0 BGM, 1 BGV, 2 AMB, 3 HSE, 4 SE, 5 SYS, 6 VOC.
        let groups = [
            (0usize, AudioChannel::Bgm),
            (1, AudioChannel::Bgv),
            (2, AudioChannel::Ambient),
            (3, AudioChannel::Se),
            (4, AudioChannel::Se),
            (5, AudioChannel::System),
            (6, AudioChannel::Voice),
        ];
        for (group, channel) in groups {
            let gain = settings.group_gain(group);
            if let Err(err) = self.audio_engine.set_channel_volume(channel, gain) {
                log::warn!("config: cannot set {:?} volume: {err:#}", channel);
            }
        }
        // The per-character block (`system->snd_voice[group]`) scales voice and
        // backing-vocal tracks inside their group.
        let enabled = std::array::from_fn(|index| {
            settings.chara_mute.get(index).copied().unwrap_or(0) == 0
        });
        let gains = std::array::from_fn(|index| {
            settings.chara_volume.get(index).copied().unwrap_or(100).min(100) as f32 / 100.0
        });
        self.scene_audio.set_voice_mix(enabled, gains);
        log::info!(
            "config: master={} bgm={} se={} voice={} mute={}",
            settings.master_volume,
            settings.sound_volume[0],
            settings.sound_volume[4],
            settings.sound_volume[6],
            settings.master_mute
        );
    }

    /// Route the configuration screen's sound requests through the title SFX
    /// (`sys_cursor` / `sys_click`, the pair `SND_CURSOR` / `SND_CLICK` uses).
    fn play_config_sounds(&mut self, requests: Vec<config_screen::ConfigSound>) {
        for sound in requests {
            let name = match sound {
                config_screen::ConfigSound::Cursor => "sys_cursor",
                config_screen::ConfigSound::Click => "sys_click",
                // `SND_CANCEL` is `sys_no` (`sys/config.c`).
                config_screen::ConfigSound::Cancel => "sys_no",
                config_screen::ConfigSound::Sample(_) => "sys_click",
            };
            let id = self.load_named_sound(sounds::SoundKind::Se, name);
            let Some(id) = id else {
                continue;
            };
            if let Err(err) = self.audio_engine.play(id, audio::AudioChannel::Se, 1.0) {
                log::warn!("config: cannot play {name}: {err:#}");
            }
        }
    }

    /// Run the engine main loop
    pub async fn run(&mut self) -> Result<()> {
        log::info!("Starting engine main loop...");

        // Load initial script
        self.start_story().await?;

        // Main loop
        loop {
            // Process input
            self.input_manager.poll_events();
            self.handle_input().await?;
            self.handle_wheel().await?;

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
                    if let Some(screen) = &mut self.file_screen {
                        screen.key(key);
                    } else if self.popup.is_open() {
                        self.popup.key(key);
                    } else if self.backlog.is_open() {
                        // The backlog is modal: ESC / Enter / Backspace close
                        // it, the scroll keys move (`adv_log_task` case 2).
                        self.backlog.key(key);
                    } else if let Some(screen) = &mut self.config_screen {
                        screen.key(key);
                    } else if self.title.is_some() {
                        self.title_key_down(key);
                    } else if key.is_escape() {
                        // `mouse_assign_task`: KEY_CANCEL opens the popup menu
                        // in the ADV scene rather than quitting the game.
                        self.open_popup();
                    } else if key.0 == winit::keyboard::KeyCode::Backspace {
                        // `ctrl` task: `is_push(KEY_BACK)` selects `CB_LOG`.
                        self.open_backlog();
                    } else {
                        self.script_vm.handle_key_down(key);
                    }
                }
                input::InputEvent::KeyUp(key) => {
                    if self.backlog.is_open() {
                        self.backlog.key_up(key);
                    } else if self.title.is_none() && self.config_screen.is_none() {
                        self.script_vm.handle_key_up(key);
                    }
                }
                input::InputEvent::MouseMove(x, y) => {
                    let (lx, ly) = self.logical_point(x, y);
                    if let Some(screen) = &mut self.file_screen {
                        screen.hover(lx, ly);
                    } else if self.popup.is_open() {
                        self.popup.hover(lx, ly);
                    } else if self.backlog.is_open() {
                        self.backlog.hover(lx, ly);
                    } else if let Some(screen) = &mut self.config_screen {
                        screen.hover(lx, ly);
                    } else if self.title.is_some() {
                        let (x, y) = self.logical_point(x, y);
                        if let Some(title) = &mut self.title {
                            title.hover(x, y);
                        }
                    } else {
                        self.quick_menu.hover(lx, ly);
                        self.script_vm.handle_mouse_move(lx, ly);
                    }
                }
                input::InputEvent::MouseDown(button, x, y) => {
                    let (lx, ly) = self.logical_point(x, y);
                    if let Some(screen) = &mut self.file_screen {
                        if button == input::MouseButton::Left {
                            screen.press(lx, ly);
                        }
                    } else if self.popup.is_open() {
                        // The popup is modal: it owns every button while it is
                        // on screen, and a right click means BACK.
                        match button {
                            input::MouseButton::Left => self.popup.press(lx, ly),
                            input::MouseButton::Right => self.popup.close(),
                            _ => {}
                        }
                    } else if self.backlog.is_open() {
                        // `ev_log_back` closes on a right click
                        // (`push_key & KEY_RCLICK`).
                        match button {
                            input::MouseButton::Left => {
                                self.backlog.press(lx, ly);
                            }
                            input::MouseButton::Right => self.backlog.right_click(),
                            _ => {}
                        }
                    } else if let Some(screen) = &mut self.config_screen {
                        if button == input::MouseButton::Left {
                            screen.press(lx, ly);
                        }
                    } else if self.title.is_some() {
                        let (x, y) = self.logical_point(x, y);
                        if let Some(title) = &mut self.title {
                            if button == input::MouseButton::Left {
                                title.press(x, y);
                            }
                        }
                    } else if button == input::MouseButton::Right {
                        // `mouse_assign_task` with `sys_mouse_assign ==
                        // RMB_MENU` (the default) opens the popup menu.
                        self.open_popup();
                    } else if !(button == input::MouseButton::Left && self.quick_menu.press(lx, ly)) {
                        self.script_vm.handle_mouse_down(button, lx, ly);
                    }
                }
                input::InputEvent::MouseUp(button, x, y) => {
                    let (lx, ly) = self.logical_point(x, y);
                    if let Some(screen) = &mut self.file_screen {
                        if button == input::MouseButton::Left {
                            screen.release(lx, ly);
                        }
                    } else if self.popup.is_open() {
                        if button == input::MouseButton::Left {
                            self.popup.release(lx, ly);
                        }
                    } else if self.backlog.is_open() {
                        if button == input::MouseButton::Left {
                            self.backlog.release(lx, ly);
                        }
                    } else if let Some(screen) = &mut self.config_screen {
                        if button == input::MouseButton::Left {
                            screen.release(lx, ly);
                        }
                    } else if self.title.is_some() {
                        let (x, y) = self.logical_point(x, y);
                        if let Some(title) = &mut self.title {
                            if button == input::MouseButton::Left {
                                title.release(x, y);
                            }
                        }
                    } else if !(button == input::MouseButton::Left && self.quick_menu.release(lx, ly)) {
                        self.script_vm.handle_mouse_up(button, lx, ly);
                    }
                }
                input::InputEvent::TouchStart(_id, x, y) => {
                    let (lx, ly) = self.logical_point(x, y);
                    if let Some(screen) = &mut self.file_screen {
                        screen.press(lx, ly);
                    } else if self.popup.is_open() {
                        self.popup.press(lx, ly);
                    } else if self.backlog.is_open() {
                        // A touch on the record area pans the stack; the
                        // buttons and the scrollbar keep their press path.
                        self.backlog.touch_press(lx, ly);
                    } else if let Some(screen) = &mut self.config_screen {
                        screen.press(lx, ly);
                    } else if self.title.is_some() {
                        let (x, y) = self.logical_point(x, y);
                        if let Some(title) = &mut self.title {
                            title.press(x, y);
                        }
                    } else if !self.quick_menu.press(lx, ly) {
                        self.script_vm.handle_touch_start(_id, lx, ly);
                    }
                }
                input::InputEvent::TouchMove(_id, x, y) => {
                    let (lx, ly) = self.logical_point(x, y);
                    if let Some(screen) = &mut self.file_screen {
                        screen.hover(lx, ly);
                    } else if self.popup.is_open() {
                        self.popup.drag(lx, ly);
                    } else if self.backlog.is_open() {
                        self.backlog.touch_move(lx, ly);
                    } else if let Some(screen) = &mut self.config_screen {
                        screen.drag(lx, ly);
                    } else if self.title.is_some() {
                        let (x, y) = self.logical_point(x, y);
                        if let Some(title) = &mut self.title {
                            title.hover(x, y);
                        }
                    } else {
                        self.quick_menu.drag(lx, ly);
                        self.script_vm.handle_touch_move(_id, lx, ly);
                    }
                }
                input::InputEvent::TouchEnd(_id, x, y) => {
                    let (lx, ly) = self.logical_point(x, y);
                    if let Some(screen) = &mut self.file_screen {
                        screen.release(lx, ly);
                    } else if self.popup.is_open() {
                        self.popup.release(lx, ly);
                    } else if self.backlog.is_open() {
                        self.backlog.touch_release(lx, ly);
                    } else if let Some(screen) = &mut self.config_screen {
                        screen.release(lx, ly);
                    } else if self.title.is_some() {
                        let (x, y) = self.logical_point(x, y);
                        if let Some(title) = &mut self.title {
                            title.release(x, y);
                        }
                    } else if !self.quick_menu.release(lx, ly) {
                        self.script_vm.handle_touch_end(_id, lx, ly);
                    }
                }
                input::InputEvent::Quit => {
                    self.request_exit();
                }
                input::InputEvent::Resize(width, height) => {
                    self.window_size = (width.max(1), height.max(1));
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
        // The wheel is consumed once per frame by `handle_wheel`, which the
        // frame sources call after their update.
        Ok(())
    }

    /// Consume the mouse wheel accumulated since the last frame.
    ///
    /// The native input pump accumulates the wheel into `gms.z` and the tasks
    /// apply one step per frame while it is non-zero; winit's X11 backend
    /// reports one notch as a button press *and* a button release (both as
    /// `MouseWheel`), so a per-event consumption would double every notch.
    /// `gms.z > 0` is the wheel rolled away from the player, which winit
    /// reports as a positive y (`LineDelta`/`PixelDelta` both follow the
    /// "content moves down" convention).
    pub async fn handle_wheel(&mut self) -> Result<()> {
        let (_, scroll_y) = self.input_manager.take_scroll_delta();
        if scroll_y != 0.0 {
            if let Some(screen) = &mut self.config_screen {
                screen.wheel(if scroll_y > 0.0 { 1 } else { -1 });
            } else if self.backlog.is_open() {
                // `adv_log_task` case 2: one 48 px step per frame while
                // `gms.z` is non-zero, up = towards the older messages.
                self.backlog.wheel(if scroll_y > 0.0 { 1.0 } else { -1.0 });
            } else if scroll_y > 0.0 && self.can_open_backlog() {
                // `ctrl` task: `gms.z > 0` selects `CB_LOG` while the text
                // window is up.
                self.open_backlog();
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
        if self.popup.is_open() {
            self.popup.key(key);
        } else if self.backlog.is_open() {
            self.backlog.key(key);
        } else if let Some(screen) = &mut self.config_screen {
            screen.key(key);
        } else if self.title.is_some() {
            self.title_key_down(key);
        } else {
            self.script_vm.handle_key_down(key);
        }
    }

    /// Route a key press to the title screen. Any press skips the intro, which
    /// is what `is_push(KEY_DECIDE|KEY_CANCEL)` does in `title_view_task`.
    fn title_key_down(&mut self, key: input::KeyCode) {
        if let Some(title) = &mut self.title {
            title.skip_intro();
            title.key(key);
        }
    }

    /// Pointer position in logical 1280x720 coordinates, so a resized or
    /// HiDPI window still hits the same rows.
    fn logical_point(&self, x: f32, y: f32) -> (f32, f32) {
        let (width, height) = self.window_size;
        if width == 0 || height == 0 {
            return (x, y);
        }
        (
            x * raster::SCREEN_WIDTH as f32 / width as f32,
            y * raster::SCREEN_HEIGHT as f32 / height as f32,
        )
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
        self.composite_frame(&mut canvas);
        Ok(canvas)
    }

    /// Composite the title, or the scene and its menu, onto `canvas`.
    fn composite_frame(&mut self, canvas: &mut raster::Canvas) {
        if self.file_screen.is_some() {
            self.composite_file_screen(canvas);
            return;
        }
        if self.config_screen.is_some() {
            self.composite_config(canvas);
            return;
        }
        if let Some(title) = &self.title {
            title.draw(canvas);
            return;
        }
        if self.backlog.is_open() {
            // `init_backlog` captures the screen without the text window and
            // the control bar (`disp_flag &= 0xffff0000`), turns it into the
            // monotone blurred backdrop and covers the scene with it.
            if self.backlog.needs_backdrop() {
                let mut scratch = raster::Canvas::new(raster::SCREEN_WIDTH, raster::SCREEN_HEIGHT);
                self.composite_scene_layers(&mut scratch);
                let backdrop = backlog::process_backdrop(&scratch);
                self.backlog.set_backdrop(backdrop);
            }
            self.composite_backlog(canvas);
            return;
        }
        self.composite_scene(canvas);
        self.composite_quick_menu(canvas);
        self.composite_menu(canvas);
        // The popup task runs at sprite priority 21/22 over the ADV view and
        // above the control bar it is opened from.
        self.composite_popup(canvas);
    }

    /// Hash everything the compositor draws and report whether the picture
    /// changed since the previous call.
    ///
    /// A parked ADV view keeps its state for many frames; hashing the small
    /// scene state (~a few hundred bytes) lets the host skip the full CPU
    /// recompose and the window copy entirely for those frames.
    fn scene_changed(&mut self) -> bool {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        if let Some(screen) = &self.config_screen {
            screen.describe().hash(&mut hasher);
            screen.elapsed_ms().hash(&mut hasher);
        } else if let Some(title) = &self.title {
            title.hash_state(&mut hasher);
        } else {
            let scene = &self.script_vm.state().scene;
            let mut used_ids: Vec<i32> = Vec::new();
            for (index, layer) in scene.cg.layers.iter().enumerate() {
                // Sample the same live transition overlay the renderer uses;
                // otherwise the signature would stay unchanged throughout a
                // `proc_trans` and the first frame would be reused forever.
                let resolved = scene.cg.resolved_layer(index);
                resolved.id.hash(&mut hasher);
                resolved.variation.hash(&mut hasher);
                resolved.param.hash(&mut hasher);
                resolved.priority.hash(&mut hasher);
                resolved.x.hash(&mut hasher);
                resolved.y.hash(&mut hasher);
                resolved.zoom_x.hash(&mut hasher);
                resolved.zoom_y.hash(&mut hasher);
                resolved.rotation.hash(&mut hasher);
                resolved.alpha.hash(&mut hasher);
                resolved.filter.hash(&mut hasher);
                if layer.id > 0 && !used_ids.contains(&layer.id) {
                    used_ids.push(layer.id);
                }
            }
            // LSF part selections can change without touching the layer.
            for id in used_ids {
                if let Some(states) = scene.cg.lsf.get(id as usize) {
                    states.hash(&mut hasher);
                }
            }
            // A running `MOT` layer animates on its own clock, so its progress
            // keeps the frame changing.
            for (layer, animation) in &self.scene_assets.mots {
                layer.hash(&mut hasher);
                animation.id.hash(&mut hasher);
                animation.player.now().hash(&mut hasher);
                animation.player.live().hash(&mut hasher);
                for child in &animation.children {
                    child.origin.0.to_bits().hash(&mut hasher);
                    child.origin.1.to_bits().hash(&mut hasher);
                    child.player.now().hash(&mut hasher);
                    child.player.live().hash(&mut hasher);
                }
            }
            if let Some(flash) = &scene.cg.flash {
                flash.color.hash(&mut hasher);
                flash.visible().hash(&mut hasher);
            }
            if let Some(quake) = &scene.cg.quake {
                quake.offset_x.hash(&mut hasher);
                quake.offset_y.hash(&mut hasher);
                quake.flag.hash(&mut hasher);
            }
            scene.text.visible.hash(&mut hasher);
            scene.text.frame.hash(&mut hasher);
            scene.text.name.hash(&mut hasher);
            scene.text.body.hash(&mut hasher);
            scene.text.dx.hash(&mut hasher);
            scene.text.dy.hash(&mut hasher);
            if let Some(place) = &scene.place {
                place.id.hash(&mut hasher);
                place.elapsed_ms.hash(&mut hasher);
                place.x_at().to_bits().hash(&mut hasher);
                place.level_at().hash(&mut hasher);
            }
            if let Some(notice) = &scene.notice {
                notice.text.hash(&mut hasher);
                notice.elapsed_ms.hash(&mut hasher);
                notice.level_at().hash(&mut hasher);
                notice.zoom_at().to_bits().hash(&mut hasher);
            }
            // The bar slides and fades over 200 ms; hashing its clock keeps
            // that animation on screen and lets a settled frame be reused.
            self.quick_menu.level().hash(&mut hasher);
            self.quick_menu.offset_y().to_bits().hash(&mut hasher);
            self.quick_menu.hovered().hash(&mut hasher);
            self.quick_menu.pressed().hash(&mut hasher);
            self.quick_menu.pinned.hash(&mut hasher);
            self.quick_menu.volume.hash(&mut hasher);
            // The click cursor blinks on its own clock.
            match &self.scene_assets.click_cursor {
                Some(cursor) => {
                    cursor.player.now().hash(&mut hasher);
                    cursor.x.to_bits().hash(&mut hasher);
                    cursor.y.to_bits().hash(&mut hasher);
                }
                None => 0u8.hash(&mut hasher),
            }
            // The popup fades and tracks its own hover/press state.
            self.popup.hash_state(&mut hasher);
            // The file screen animates its own widgets while it is open.
            if let Some(screen) = &self.file_screen {
                screen.hash_state(&mut hasher);
            }
            // The backlog fades, scrolls and tracks its own hover/press state.
            self.backlog.hash_state(&mut hasher);
            scene.menu.open.hash(&mut hasher);
            if scene.menu.open {
                // The menu fades and slides for a while; hashing the drawn
                // frames keeps the animation on screen and skips once settled.
                let draw = scene.menu.draw();
                draw.shadow_alpha.hash(&mut hasher);
                for frame in &draw.frames {
                    (frame.rect.x.to_bits(), frame.rect.y.to_bits()).hash(&mut hasher);
                    frame.alpha.hash(&mut hasher);
                    frame.text_alpha.hash(&mut hasher);
                    frame.cursor.hash(&mut hasher);
                    frame.hovered.hash(&mut hasher);
                    frame.pressed.hash(&mut hasher);
                    frame.text.hash(&mut hasher);
                }
            }
        }
        let signature = hasher.finish();
        let changed = self.scene_assets.signature != Some(signature);
        self.scene_assets.signature = Some(signature);
        changed
    }

    /// Draw the ADV scene layers and the text window.
    ///
    /// Layers come from `save_temp->cg`: layer 0 holds the background, the
    /// other slots hold standing art and effects. Each layer is a layered
    /// `LSF` image (`bg.bin` / `ev.bin` / `st.bin` / `gfx.bin`), drawn with its
    /// base position, offset, zoom and alpha in `priority` order.
    fn composite_scene(&mut self, canvas: &mut raster::Canvas) {
        self.composite_scene_layers(canvas);
        self.composite_flash(canvas);
        self.composite_scene_text(canvas);
        if let Some(cursor) = &self.scene_assets.click_cursor {
            cursor
                .player
                .draw_into(canvas, (cursor.x, cursor.y), 1.0, 255);
        }
        self.composite_place_banner(canvas);
        self.composite_notice(canvas);
    }

    /// `adv_place_task`: the place-name banner slides in from the left edge
    /// below the top of the screen. The frame sheet
    /// (`sys\adv\place.png`) carries the id image at `(22, 8)`. The native
    /// sprite sits at `(x, 57)` and uses a 299x60 source rectangle.
    fn composite_place_banner(&mut self, canvas: &mut raster::Canvas) {
        let Some(banner) = self.script_vm.state().scene.place.clone() else {
            return;
        };
        let level = banner.level_at();
        if level == 0 {
            return;
        }
        let frame = self.load_scene_image("sys\\adv\\place.png");
        let Some(frame) = frame else {
            return;
        };
        let x = banner.x_at();
        canvas.draw_image_region(
            &frame,
            raster::Rect {
                x: 0.0,
                y: 0.0,
                width: 299.0,
                height: 60.0,
            },
            raster::Rect {
                x,
                y: 57.0,
                width: 299.0,
                height: 60.0,
            },
            level,
        );
        // `gcopy(BT_ADV_PLACE, 22, 8, BT_WORK, NULL)`: the id image over the
        // frame sheet.
        let name = format!("sys\\adv\\place{:02}.png", banner.id);
        if let Some(image) = self.load_scene_image(&name) {
            canvas.draw_image(
                &image,
                raster::Rect {
                    x: x + 22.0,
                    y: 57.0 + 8.0,
                    width: image.width as f32,
                    height: image.height as f32,
                },
                level,
            );
        }
    }

    /// `notice_task`: the dimmed screen, the zoomed frame sheet and the
    /// centred 24 px message. The information MOT icon is not drawn (the
    /// port's MOT player is only wired to the title).
    fn composite_notice(&mut self, canvas: &mut raster::Canvas) {
        let Some(notice) = self.script_vm.state().scene.notice.clone() else {
            return;
        };
        let level = notice.level_at();
        if level == 0 {
            return;
        }
        // `sp_notice_bg`: the screen dimmed by half.
        for y in 0..raster::SCREEN_HEIGHT {
            for x in 0..raster::SCREEN_WIDTH {
                canvas.blend(x as i64, y as i64, [0, 0, 0, 255], level / 2);
            }
        }
        let Some(frame) = self.load_scene_image("sys\\common\\notice_frame.png") else {
            return;
        };
        // `sp_chg_zoom(sp_notice_frame, x, y)` around the hot spot
        // `(640, 213)` at `(640, 214)`.
        let zoom = notice.zoom_at();
        let (w, h) = (
            frame.width as f32 * zoom,
            frame.height as f32 * zoom,
        );
        canvas.draw_image(
            &frame,
            raster::Rect {
                x: 640.0 - w / 2.0,
                y: 214.0 - (213.0 * zoom),
                width: w,
                height: h,
            },
            level,
        );
        // `sp_notice_text`: the 24 px white message with a black edge. Its
        // bitmap is centred on the frame anchor, including multi-line notices
        // (the native line pitch is 24 + `mess.line_space` 2).
        if !notice.text.is_empty() {
            let Engine {
                script_vm,
                scene_assets,
                ..
            } = self;
            let mut load = |face: u8, row: u8| {
                script_vm.read_archive_member("gfx.bin", &format!("font\\{face:02}\\{row:02}.png"))
            };
            let lines: Vec<&str> = notice.text.lines().collect();
            let height = (lines.len() * 26).saturating_sub(2) as i64;
            let top = 214 - height / 2;
            for (index, line) in lines.iter().enumerate() {
                let width = scene_assets.glyphs.measure(line, 24) as i64;
                scene_assets.glyphs.draw_text(
                    canvas,
                    (raster::SCREEN_WIDTH as i64 - width) / 2,
                    top + index as i64 * 26,
                    24,
                    line,
                    [255, 255, 255, 255],
                    Some([0, 0, 0, 255]),
                    level,
                    &mut load,
                );
            }
        }
    }

    /// One scene sheet from `gfx.bin`, cached like the other scene textures so
    /// an animated banner does not decode the same PNG on every frame.
    fn load_scene_image(&mut self, name: &str) -> Option<Arc<raster::Image>> {
        if let Some(cached) = self.scene_assets.scene_images.get(name) {
            return cached.clone();
        }
        let image = self
            .script_vm
            .read_archive_member("gfx.bin", name)
            .and_then(|data| raster::Image::from_png(&data).ok())
            .map(Arc::new);
        self.scene_assets
            .scene_images
            .insert(name.to_string(), image.clone());
        image
    }

    /// `get_cg_path`: the archive a CG kind's members live in.
    fn cg_archive(kind: i32) -> Option<&'static str> {
        match kind {
            CG_BG => Some("bg.bin"),
            CG_EV => Some("ev.bin"),
            CG_ST => Some("st.bin"),
            CG_EFX => Some("gfx.bin"),
            _ => None,
        }
    }

    /// Start or keep the `MOT` animation of a layer (`anm_base[i]` of
    /// `set_adv_cg`).
    ///
    /// `None` means the layer holds a still `LSF` image, an empty slot or a
    /// `MOT` that cannot be read. A running animation is kept while the layer
    /// holds the same image id and filter.
    fn ensure_scene_mot(&mut self, layer: usize) -> Option<()> {
        let (id, filter) = {
            let state = self.script_vm.state();
            let slot = state.scene.cg.layers.get(layer)?;
            (slot.id, slot.filter)
        };
        if id <= 0 {
            self.scene_assets.mots.remove(&layer);
            return None;
        }
        let Some(info) = self.script_vm.image_info(id) else {
            self.scene_assets.mots.remove(&layer);
            return None;
        };
        // `init_parts_option(ci.option)`: a parts list means a layered `LSF`
        // image, anything else a `MOT` animation.
        if !lsf::parse_option(&info.option).is_empty() {
            self.scene_assets.mots.remove(&layer);
            return None;
        }
        if let Some(running) = self.scene_assets.mots.get(&layer) {
            if running.id == id && running.filter == filter {
                return Some(());
            }
        }
        let Some(archive) = Self::cg_archive(info.kind) else {
            return None;
        };
        if info.file.is_empty() {
            return None;
        }
        let member = self
            .script_vm
            .resolve_member(archive, &format!("{}.mot", info.file));
        let Some(data) = member.and_then(|member| self.script_vm.read_archive_member(archive, &member))
        else {
            log::debug!("scene: {}.mot is missing from {archive}", info.file);
            return None;
        };
        let mot = match mot::Mot::parse(&data) {
            Ok(mot) => Arc::new(mot),
            Err(err) => {
                log::warn!("scene: {} is not a usable MOT: {err:#}", info.file);
                return None;
            }
        };
        let mut images = Vec::with_capacity(mot.bmps.len());
        for index in 0..mot.bmps.len() {
            let image = mot
                .image_name(index as u16)
                .and_then(|file| self.script_vm.resolve_member(archive, &file))
                .and_then(|member| self.script_vm.read_archive_member(archive, &member))
                .and_then(|data| raster::Image::from_png(&data).ok())
                // `filter_anime`: the filter runs on every bitmap of the
                // animation before it is drawn.
                .and_then(|image| {
                    if filter != 0 {
                        raster::filter_image(&image, filter)
                    } else {
                        Some(image)
                    }
                })
                .map(Arc::new);
            images.push(image);
        }
        let patterns = mot.patterns.len();
        let bitmaps = mot.bmps.len();
        let mut player = mot::MotPlayer::new(mot, images);
        // `anime_set_var`: values the script wrote before the layer loaded.
        for ((pos, index), value) in &self.script_vm.state().scene.cg.mot_vars {
            if *pos as usize == layer {
                player.set_global(*index as usize, *value);
            }
        }
        log::info!(
            "scene: layer {layer} plays {}.mot ({patterns} patterns, {bitmaps} bitmaps)",
            info.file
        );
        self.scene_assets.mots.insert(
            layer,
            SceneMot {
                id,
                filter,
                player,
                children: Vec::new(),
            },
        );
        Some(())
    }

    /// Advance the scene's `MOT` layers by `dt_ms`.
    ///
    /// `proc_mot_set` writes the animation's `gvar[]` and `proc_mot_get` reads
    /// it, so the frame copies the script's values in before the animation
    /// runs and copies the live registers back afterwards.
    fn tick_scene_mots(&mut self, dt_ms: u32) {
        let mut deferred: Vec<(usize, mot::MotEvent)> = Vec::new();
        for layer in 0..scene::LAYER_MAX {
            if self.ensure_scene_mot(layer).is_none() {
                continue;
            }
            let script_vars: Vec<(usize, i32)> = self
                .script_vm
                .state()
                .scene
                .cg
                .mot_vars
                .iter()
                .filter(|((pos, _), _)| *pos as usize == layer)
                .map(|((_, index), value)| (*index as usize, *value))
                .collect();
            let Engine {
                script_vm,
                scene_assets,
                ..
            } = self;
            let SceneAssets { mots, glyphs, .. } = scene_assets;
            let Some(animation) = mots.get_mut(&layer) else {
                continue;
            };
            {
                let player = &mut animation.player;
                for (index, value) in script_vars {
                    player.set_global(index, value);
                }
                player.advance(dt_ms);
                let globals = player.globals().to_vec();
                let events = player.take_events();
                let vars = &mut script_vm.state_mut().scene.cg.mot_vars;
                for (index, value) in globals.into_iter().enumerate() {
                    vars.insert((layer as u32, index as i32), value);
                }
                // `P_TEXT` draws with the bitmap font of `gfx.bin`, which the
                // host owns, so its queued draw runs here on the animation's
                // page.
                for event in events {
                    match event {
                        mot::MotEvent::Text { bmp, x, y, text } => {
                            let Some(page) = player.page_mut(bmp) else {
                                continue;
                            };
                            let mut load = |face: u8, row: u8| {
                                script_vm
                                    .read_archive_member("gfx.bin", &format!("font\\{face:02}\\{row:02}.png"))
                            };
                            raster::draw_text_on_image(
                                glyphs,
                                page,
                                x as i64,
                                y as i64,
                                MOT_TEXT_SIZE,
                                &text,
                                [255, 255, 255, 255],
                                255,
                                &mut load,
                            );
                        }
                        other => deferred.push((layer, other)),
                    }
                }
            }
            // Nested animations run on the same clock as their parent layer.
            for child in &mut animation.children {
                child.player.advance(dt_ms);
                let events = child.player.take_events();
                for event in events {
                    match event {
                        mot::MotEvent::Text { bmp, x, y, text } => {
                            let Some(page) = child.player.page_mut(bmp) else {
                                continue;
                            };
                            let mut load = |face: u8, row: u8| {
                                script_vm
                                    .read_archive_member("gfx.bin", &format!("font\\{face:02}\\{row:02}.png"))
                            };
                            raster::draw_text_on_image(
                                glyphs,
                                page,
                                x as i64,
                                y as i64,
                                MOT_TEXT_SIZE,
                                &text,
                                [255, 255, 255, 255],
                                255,
                                &mut load,
                            );
                        }
                        other => deferred.push((layer, other)),
                    }
                }
            }
            animation
                .children
                .retain(|child| child.player.live() > 0 && !child.player.sprites.is_empty());
        }
        for (layer, event) in deferred {
            self.dispatch_mot_event(layer, event);
        }
    }

    /// Decode a nested `MOT` animation from `archive` (`P_LOAD_*`).
    fn load_nested_mot(
        &mut self,
        archive: &str,
        filter: i32,
        name: &str,
    ) -> Option<mot::MotPlayer> {
        let with_ext = if name.to_ascii_lowercase().ends_with(".mot") {
            name.to_string()
        } else {
            format!("{name}.mot")
        };
        let mut archives = vec![archive.to_string()];
        if archive != "gfx.bin" {
            archives.push("gfx.bin".to_string());
        }
        let mut loaded = None;
        for archive in &archives {
            for candidate in [with_ext.as_str(), name] {
                let member = self.script_vm.resolve_member(archive, candidate);
                let Some(data) = member
                    .and_then(|member| self.script_vm.read_archive_member(archive, &member))
                else {
                    continue;
                };
                let mot = match mot::Mot::parse(&data) {
                    Ok(mot) => Arc::new(mot),
                    Err(err) => {
                        log::warn!("mot: nested {name:?} in {archive} is not usable: {err:#}");
                        continue;
                    }
                };
                let mut images = Vec::with_capacity(mot.bmps.len());
                for index in 0..mot.bmps.len() {
                    let image = mot
                        .image_name(index as u16)
                        .and_then(|file| self.script_vm.resolve_member(archive, &file))
                        .and_then(|member| self.script_vm.read_archive_member(archive, &member))
                        .and_then(|data| raster::Image::from_png(&data).ok())
                        .and_then(|image| {
                            if filter != 0 {
                                raster::filter_image(&image, filter)
                            } else {
                                Some(image)
                            }
                        })
                        .map(Arc::new);
                    images.push(image);
                }
                loaded = Some(mot::MotPlayer::new(mot, images));
                break;
            }
            if loaded.is_some() {
                break;
            }
        }
        if loaded.is_none() {
            log::warn!("mot: nested animation {name:?} was not found in {archive}");
        }
        loaded
    }

    /// Carry out a `MOT` request that reaches outside the animation: frame
    /// sounds, voices, nested loads and callbacks.
    fn dispatch_mot_event(&mut self, layer: usize, event: mot::MotEvent) {
        match event {
            mot::MotEvent::Sound {
                channel,
                name,
                volume,
                looped,
                fade_ms,
                pan,
            } => {
                let track = frame_sound_track(channel);
                log::info!(
                    "mot: frame sound {name:?} on track {track} (volume {volume}, looped={looped}, fade={fade_ms}, pan={pan:?})"
                );
                self.script_vm
                    .play_frame_sound(track, &name, volume, looped, fade_ms);
            }
            mot::MotEvent::StopSound { channel, fade_ms } => {
                let track = frame_sound_track(channel);
                log::info!("mot: stop frame sound on track {track} (fade={fade_ms})");
                self.script_vm.stop_frame_sound(track, fade_ms);
            }
            mot::MotEvent::Voice { id, volume, stop } => {
                if stop {
                    log::info!("mot: stop voice id {id}");
                    self.script_vm.stop_frame_voice();
                } else {
                    log::info!("mot: voice id {id} (volume {volume})");
                    self.script_vm.play_frame_voice(id, volume as i32);
                }
            }
            mot::MotEvent::Load {
                name,
                x,
                y,
                child,
                sprite,
            } => {
                let (archive, filter, parent_anchor) = {
                    let state = self.script_vm.state();
                    let layer_state = &state.scene.cg.layers[layer];
                    let info = self.script_vm.image_info(layer_state.id);
                    let archive = info
                        .as_ref()
                        .and_then(|info| Self::cg_archive(info.kind))
                        .unwrap_or("gfx.bin")
                        .to_string();
                    let anchor = self
                        .scene_assets
                        .mots
                        .get(&layer)
                        .and_then(|animation| animation.player.sprite_anchor(sprite))
                        .unwrap_or((0, 0));
                    (archive, layer_state.filter, anchor)
                };
                let Some(mut player) = self.load_nested_mot(&archive, filter, &name) else {
                    return;
                };
                if let Some(animation) = self.scene_assets.mots.get(&layer) {
                    for index in 0..animation.player.globals().len() {
                        player.set_global(index, animation.player.global(index));
                    }
                    if let Some(parent) = self.scene_assets.mots.get(&layer) {
                        let _ = parent;
                    }
                }
                let origin = (
                    parent_anchor.0 as f32 + x as f32,
                    parent_anchor.1 as f32 + y as f32,
                );
                if let Some(animation) = self.scene_assets.mots.get_mut(&layer) {
                    animation.children.push(MotChild { player, origin });
                }
                log::info!(
                    "mot: layer {layer} started nested animation {name:?} at ({},{}) child={child}",
                    origin.0,
                    origin.1
                );
            }
            mot::MotEvent::Callback { id, sprite } => {
                log::info!("mot: callback of animation {id} (sprite {sprite})");
            }
            mot::MotEvent::Text { .. } => {}
        }
    }

    /// `click_cursor_on` / `click_cursor_off` of `text.inc`: the cursor is
    /// shown while a message waits for a click (`wait_message_task` case 2 in
    /// `TEXT_NORMAL` mode) and stopped as soon as the wait ends.
    fn click_cursor_shown(&self) -> bool {
        let state = self.script_vm.state();
        state.scene.text.visible
            && state.wait_state == script::WaitState::Click
            && state.force_skip.is_none()
    }

    /// Anchor the cursor uses: right of the last glyph of the parked line.
    fn click_cursor_point(&self) -> Option<(f32, f32)> {
        let scene = &self.script_vm.state().scene;
        raster::adv_click_cursor_point(
            scene.text.frame,
            &scene.text.body,
            (scene.text.dx, scene.text.dy),
        )
    }

    /// Load `mot\adv_keywait.mot` from `gfx.bin`, the animation
    /// `click_cursor_on` plays.
    fn load_click_cursor(&mut self) -> Option<ClickCursor> {
        const ARCHIVE: &str = "gfx.bin";
        let data = self
            .script_vm
            .resolve_member(ARCHIVE, "adv_keywait.mot")
            .and_then(|member| self.script_vm.read_archive_member(ARCHIVE, &member))?;
        let mot = match mot::Mot::parse(&data) {
            Ok(mot) => Arc::new(mot),
            Err(err) => {
                log::warn!("adv: adv_keywait.mot is not a usable MOT: {err:#}");
                return None;
            }
        };
        let mut images = Vec::with_capacity(mot.bmps.len());
        for index in 0..mot.bmps.len() {
            let image = mot
                .image_name(index as u16)
                .and_then(|file| self.script_vm.resolve_member(ARCHIVE, &file))
                .and_then(|member| self.script_vm.read_archive_member(ARCHIVE, &member))
                .and_then(|data| raster::Image::from_png(&data).ok())
                .map(Arc::new);
            images.push(image);
        }
        log::debug!(
            "adv: click cursor adv_keywait.mot loaded ({} patterns, {} bitmaps, {} decoded)",
            mot.patterns.len(),
            mot.bmps.len(),
            images.iter().filter(|image| image.is_some()).count()
        );
        Some(ClickCursor {
            player: mot::MotPlayer::new(mot, images),
            x: 0.0,
            y: 0.0,
        })
    }

    /// Keep the click cursor on the last glyph of the parked line, or stop it
    /// once the wait ended.
    ///
    /// The native `anime_task` of the cursor advances one task tick per frame
    /// (`get_tick`), so the port advances it by `FRAME_MS` rather than the
    /// wall-clock delta the scene MOTs use.
    fn tick_click_cursor(&mut self) {
        if !self.click_cursor_shown() {
            self.scene_assets.click_cursor = None;
            return;
        }
        let Some((x, y)) = self.click_cursor_point() else {
            self.scene_assets.click_cursor = None;
            return;
        };
        if self.scene_assets.click_cursor.is_none() {
            self.scene_assets.click_cursor = self.load_click_cursor();
        }
        if let Some(cursor) = &mut self.scene_assets.click_cursor {
            cursor.x = x;
            cursor.y = y;
            cursor.player.advance(script::FRAME_MS as u32);
            // `adv_keywait.mot` makes no requests, but a replacement cursor
            // may; its page draws belong to the host and are not used here.
            for event in cursor.player.take_events() {
                log::debug!("click cursor: unhandled request {event:?}");
            }
        }
    }

    /// Draw only the scene layers, which is what the backlog captures for
    /// its background (`sp_draw(frame_mask)` of `init_backlog`).
    fn composite_scene_layers(&mut self, canvas: &mut raster::Canvas) {
        let layers = self.script_vm.state().scene.cg.layers.clone();
        let ids: Vec<i32> = layers.iter().map(|layer| layer.id).collect();
        if ids != self.scene_assets.last_ids {
            self.scene_assets.last_ids = ids;
            for (index, layer) in layers.iter().enumerate() {
                if layer.id > 0 {
                    let (name, file) = self
                        .script_vm
                        .image_info(layer.id)
                        .map(|info| (info.name, info.file))
                        .unwrap_or_default();
                    log::debug!(
                        "scene: layer {index} id={} ({name:?} {file:?}) priority={} position=({},{}) zoom={}x{} alpha={} filter={}",
                        layer.id,
                        layer.priority,
                        layer.x,
                        layer.y,
                        layer.zoom_x,
                        layer.zoom_y,
                        layer.alpha,
                        layer.filter
                    );
                }
            }
        }
        let mut order: Vec<usize> = (0..layers.len()).collect();
        order.sort_by_key(|index| (layers[*index].priority, *index));
        let quake = self.script_vm.state().scene.cg.quake.clone();
        for index in order {
            // The live `proc_trans` interpolation overlays the end state the
            // layer parameters already hold (`layer_trans_task`).
            let layer = self.script_vm.state().scene.cg.resolved_layer(index);
            let layer = &layer;
            if layer.id <= 0 || layer.alpha <= 0 || layer.zoom_x <= 0 || layer.zoom_y <= 0 {
                continue;
            }
            let (qx, qy) = quake
                .as_ref()
                .map(|quake| quake.layer_offset(index))
                .unwrap_or((0, 0));
            // A `MOT` layer is an animated sprite task anchored at the layer
            // position (`anime_play_id(prio, x, y, ...)`), so it draws its own
            // sprites instead of a layered image.
            if self.ensure_scene_mot(index).is_some() {
                if let Some(animation) = self.scene_assets.mots.get(&index) {
                    let level = (layer.alpha.clamp(0, 100) as u32 * 255 / 100) as u8;
                    let scale_x = layer.zoom_x as f32 / 100.0;
                    let scale_y = layer.zoom_y as f32 / 100.0;
                    let rotate = layer.rotation as f32 * std::f32::consts::TAU / 360.0;
                    animation.player.draw_into_transformed(
                        canvas,
                        ((layer.x + qx) as f32, (layer.y + qy) as f32),
                        scale_x,
                        scale_y,
                        rotate,
                        level,
                    );
                    for child in &animation.children {
                        child.player.draw_into_transformed(
                            canvas,
                            (
                                (layer.x + qx) as f32 + child.origin.0,
                                (layer.y + qy) as f32 + child.origin.1,
                            ),
                            scale_x,
                            scale_y,
                            rotate,
                            level,
                        );
                    }
                }
                continue;
            }
            let Some(sprite) = self.sprite(layer.id, layer.filter) else {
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
            // The layer position is absolute, as in the native `LAYOBJ`:
            // `proc_cg` with its reset flag seeds `CV_X` / `CV_Y` from
            // `save_temp->cg.position`, and `proc_cg_set` 11/12 adds the base
            // position to the offset. `resolved_layer` overlays any active
            // `proc_trans`; queued paths alone do not move the sprite.
            let placement = raster::SpritePlacement {
                x: layer.x + qx,
                y: layer.y + qy,
                zoom_x: layer.zoom_x,
                zoom_y: layer.zoom_y,
                rotation: layer.rotation,
                alpha: layer.alpha,
            };
            sprite.draw(canvas, placement, &states);
        }
    }

    /// `flash_task`: full-screen colour overlay at `adv_view_prio_fg + 1`,
    /// which is above the scene layers and below the text frame (`frame_prio`).
    fn composite_flash(&self, canvas: &mut raster::Canvas) {
        let Some(flash) = &self.script_vm.state().scene.cg.flash else {
            return;
        };
        if !flash.visible() {
            return;
        }
        let pixel = [flash.color[0], flash.color[1], flash.color[2], 255];
        for chunk in canvas.pixels.chunks_exact_mut(4) {
            chunk.copy_from_slice(&pixel);
        }
    }

    /// Draw the text window, its message and the speaker label.
    ///
    /// `quake_task` flag bit `1 << ADV_LAYER_MAX` empties the text frame group
    /// origin (`sp_org(1 << frame_prio, -x, -y)`), so the whole text block is
    /// rendered off-screen and blitted at the shake offset.
    fn composite_scene_text(&mut self, canvas: &mut raster::Canvas) {
        let offset = self
            .script_vm
            .state()
            .scene
            .cg
            .quake
            .as_ref()
            .map(|quake| quake.text_offset())
            .unwrap_or((0, 0));
        if offset == (0, 0) {
            self.draw_scene_text(canvas);
            return;
        }
        let mut scratch = raster::Canvas::new(raster::SCREEN_WIDTH, raster::SCREEN_HEIGHT);
        scratch.clear([0, 0, 0, 0]);
        self.draw_scene_text(&mut scratch);
        let image = raster::Image {
            width: scratch.width,
            height: scratch.height,
            pixels: scratch.pixels,
        };
        canvas.draw_image(
            &image,
            raster::Rect {
                x: offset.0 as f32,
                y: offset.1 as f32,
                width: raster::SCREEN_WIDTH as f32,
                height: raster::SCREEN_HEIGHT as f32,
            },
            255,
        );
    }

    fn draw_scene_text(&mut self, canvas: &mut raster::Canvas) {
        let text = self.script_vm.state().scene.text.clone();
        if text.visible {
            let backdrop = self.text_frame(0);
            let panel = self.text_frame(1);
            // The window itself is translucent: `set_frame_level` scales it by
            // `system->txt_frame_level[adv_cg_type]`, which `init_system_data`
            // seeds with 60 over a background and 40 over an event CG. The
            // text on top stays opaque (`set_text_level`).
            raster::composite_text_frame(
                canvas,
                text.frame,
                backdrop.as_deref(),
                panel.as_deref(),
                self.text_frame_level(),
            );
            // Body text: the message is rasterized once per (frame, body) and
            // blitted into its text area (`update_message` of `misc/text.c`).
            if !text.body.is_empty() {
                if let Some(surface) = self.message_surface(text.frame, &text.body, text.dx, text.dy)
                {
                    let area = raster::adv_text_area(text.frame);
                    canvas.draw_image(
                        &surface,
                        raster::Rect {
                            x: area.x,
                            y: area.y,
                            width: surface.width as f32,
                            height: surface.height as f32,
                        },
                        255,
                    );
                }
            }
            // Speaker label (`update_name`): the registry text and color of
            // the name row the script selected.
            if text.name > 0 {
                let name = self.script_vm.name_text(text.name);
                let color = self.script_vm.name_color(text.name);
                if let Some(name) = name.filter(|name| !name.is_empty()) {
                    let rgb = match color {
                        Some(color) => [
                            ((color >> 16) & 0xff) as u8,
                            ((color >> 8) & 0xff) as u8,
                            (color & 0xff) as u8,
                        ],
                        None => [255, 255, 255],
                    };
                    let Engine {
                        script_vm, scene_assets, ..
                    } = self;
                    let mut load = |face: u8, row: u8| {
                        script_vm.read_archive_member(
                            "gfx.bin",
                            &format!("font\\{face:02}\\{row:02}.png"),
                        )
                    };
                    raster::draw_adv_name(canvas, &name, rgb, &mut scene_assets.glyphs, &mut load);
                }
            }
        }
    }

    /// Alpha level of the text window (`system->txt_frame_level` scaled to
    /// 0..255): 60% over an ADV background, 40% over an event CG.
    fn text_frame_level(&self) -> u8 {
        let layer = &self.script_vm.state().scene.cg.layers[0];
        let over_background = self
            .script_vm
            .image_info(layer.id)
            .map(|info| info.kind == CG_BG)
            .unwrap_or(true);
        let percent = if over_background { 60 } else { 40 };
        (percent * 255 / 100) as u8
    }

    /// Rendered message surface for the parked line, cached per
    /// (frame, body, dx, dy).
    fn message_surface(
        &mut self,
        frame: u32,
        body: &str,
        dx: i32,
        dy: i32,
    ) -> Option<Arc<raster::Image>> {
        if let Some(((cached_frame, cached_body, cached_dx, cached_dy), surface)) =
            &self.scene_assets.message
        {
            if *cached_frame == frame && *cached_dx == dx && *cached_dy == dy
                && cached_body == body
            {
                return Some(surface.clone());
            }
        }
        let Engine {
            script_vm, scene_assets, ..
        } = self;
        let mut load = |face: u8, row: u8| {
            script_vm.read_archive_member("gfx.bin", &format!("font\\{face:02}\\{row:02}.png"))
        };
        let canvas =
            raster::render_adv_text(frame, body, (dx, dy), &mut scene_assets.glyphs, &mut load);
        let surface = Arc::new(canvas.into_image());
        scene_assets.message = Some(((frame, body.to_string(), dx, dy), surface.clone()));
        Some(surface)
    }

    /// Cached sprite of an image id (`None` for images without an `LSF`
    /// table, such as the `mot` animations).
    fn sprite(&mut self, id: i32, filter: i32) -> Option<Arc<raster::Sprite>> {
        if let Some(cached) = self.scene_assets.sprites.get(&(id, filter)) {
            return cached.clone();
        }
        let sprite = self.load_sprite(id, filter).map(Arc::new);
        self.scene_assets.sprites.insert((id, filter), sprite.clone());
        sprite
    }

    fn load_sprite(&mut self, id: i32, filter: i32) -> Option<raster::Sprite> {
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
        // Read every part member first: the archive handle is not shareable,
        // so the reads stay sequential while the PNG decode runs in parallel
        // (a standing image can carry dozens of parts, and decoding them one
        // by one stalls the frame that first shows the sprite).
        let members: Vec<(String, Option<Vec<u8>>)> = table
            .parts
            .iter()
            .map(|part| {
                let member = if dir.is_empty() {
                    format!("{}.png", part.name)
                } else {
                    format!("{dir}\\{}.png", part.name)
                };
                let data = self.script_vm.read_archive_member(archive, &member);
                (member, data)
            })
            .collect();
        let decoded = decode_png_members(&members);
        let mut parts = Vec::with_capacity(table.parts.len());
        for (((member, _), part), image) in members.iter().zip(&table.parts).zip(decoded) {
            let Some(image) = image else {
                log::debug!("scene: {member} missing from {archive} or not a decodable PNG");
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
        if filter != 0 {
            // `filter_image` runs on the image pixels before the layer is
            // drawn, so a tinted layer (night blue, sepia, ...) keeps its
            // alpha shape and just changes colour.
            if filter & raster::FLT_SHADE != 0 {
                log::debug!("scene: image {id} uses FLT_SHADE, the blur pass is not modelled");
            }
            for part in &mut parts {
                if let Some(filtered) = raster::filter_image(&part.image, filter) {
                    part.image = filtered;
                }
            }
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

    /// Draw the configuration screen, including its help text, over `canvas`.
    fn composite_config(&mut self, canvas: &mut raster::Canvas) {
        let Engine {
            config_screen,
            script_vm,
            scene_assets,
            ..
        } = self;
        let Some(screen) = config_screen else {
            return;
        };
        let mut load = |face: u8, row: u8| {
            let name = format!("font\\{face:02}\\{row:02}.png");
            script_vm.read_archive_member("gfx.bin", &name)
        };
        screen.draw(canvas, &mut scene_assets.glyphs, &mut load);
    }

    /// Draw the open menu over `canvas` with the `raster` compositor.
    fn composite_menu(&mut self, canvas: &mut raster::Canvas) {
        if !self.script_vm.state().scene.menu.open {
            return;
        }
        let draw = self.script_vm.state().scene.menu.draw();
        let assets = self.menu_assets();
        let Engine {
            script_vm, scene_assets, ..
        } = self;
        let mut load = |face: u8, row: u8| {
            let name = format!("font\\{face:02}\\{row:02}.png");
            script_vm.read_archive_member("gfx.bin", &name)
        };
        raster::composite_menu(canvas, &draw, &assets, &mut scene_assets.glyphs, &mut load);
    }

    /// Menu sprite sheets, read from `gfx.bin` once and kept for the run
    /// (a missing sheet is cached too, so an open menu costs no archive reads
    /// per frame).
    fn menu_assets(&mut self) -> Arc<raster::MenuAssets> {
        if let Some(cached) = &self.scene_assets.menu_assets {
            return cached.clone();
        }
        let shadow = self
            .script_vm
            .read_archive_member("gfx.bin", raster::SHADOW_ASSET)
            .and_then(|data| raster::Image::from_png(&data).ok());
        let frame = self
            .script_vm
            .read_archive_member("gfx.bin", raster::FRAME_ASSET)
            .and_then(|data| raster::Image::from_png(&data).ok());
        let assets = Arc::new(raster::MenuAssets { shadow, frame });
        self.scene_assets.menu_assets = Some(assets.clone());
        assets
    }

    /// Draw the backlog screen over `canvas` (`adv_log_task` phase 1/2).
    fn composite_backlog(&mut self, canvas: &mut raster::Canvas) {
        let bg = self.log_sheet(0);
        let line = self.log_sheet(1);
        let parts = self.log_sheet(2);
        let back = self.log_sheet(3);
        // The portraits of the visible records are read ahead of the draw
        // call, so the font loader and the portrait loader do not both have
        // to borrow the archive handle.
        let mut faces: HashMap<String, Option<Vec<u8>>> = HashMap::new();
        for face in self.backlog.pending_faces() {
            let data = self
                .script_vm
                .read_archive_member("gfx.bin", &format!("face\\log\\{face}.png"));
            faces.insert(face, data);
        }
        // The replay dialog's sheets and question, read before the engine
        // borrows split the mutable parts.
        let (confirm_frame, confirm_parts) = self.popup_confirm_sheets();
        let confirm_question = self
            .localize_table()
            .map(|table| table.text(localize::text_id::CHK_JUMP_SCENE).to_string())
            .unwrap_or_default();
        let Engine {
            script_vm,
            scene_assets,
            backlog,
            ..
        } = self;
        let mut load = |face: u8, row: u8| {
            script_vm.read_archive_member("gfx.bin", &format!("font\\{face:02}\\{row:02}.png"))
        };
        let mut portrait = |name: &str| faces.get(name).cloned().flatten();
        let assets = backlog::BacklogAssets {
            bg: bg.as_deref(),
            line: line.as_deref(),
            parts: parts.as_deref(),
            back: back.as_deref(),
            confirm_frame: confirm_frame.as_deref(),
            confirm_parts: confirm_parts.as_deref(),
            confirm_question: &confirm_question,
        };
        backlog.draw(
            canvas,
            &assets,
            &mut scene_assets.glyphs,
            &mut load,
            &mut portrait,
        );
    }

    /// One of the four backlog sheets (`BT_LOG_*` of `backlog.inc`), read
    /// from `gfx.bin` once per run.
    fn log_sheet(&mut self, index: usize) -> Option<Arc<raster::Image>> {
        if !self.scene_assets.log_sheets_loaded {
            const SHEETS: [&str; 4] = [
                backlog::LOG_BG_ASSET,
                backlog::LOG_LINE_ASSET,
                backlog::LOG_PARTS_ASSET,
                backlog::LOG_BACK_ASSET,
            ];
            for (slot, name) in SHEETS.iter().enumerate() {
                let image = self
                    .script_vm
                    .read_archive_member("gfx.bin", name)
                    .and_then(|data| raster::Image::from_png(&data).ok());
                if image.is_none() {
                    log::warn!("backlog: {name} missing from gfx.bin");
                }
                self.scene_assets.log_sheets[slot] = image.map(Arc::new);
            }
            self.scene_assets.log_sheets_loaded = true;
        }
        self.scene_assets.log_sheets[index].clone()
    }

    /// Quick menu bar state, for hosts and diagnostics.
    pub fn quick_menu(&self) -> &quick::QuickMenu {
        &self.quick_menu
    }

    /// Move the pointer over the quick menu without a window (headless
    /// diagnostics), following the same hover path as a real mouse.
    pub fn quick_menu_hover(&mut self, x: f32, y: f32) {
        self.quick_menu.hover(x, y);
    }

    /// The right-click popup menu, for hosts and diagnostics.
    pub fn popup(&self) -> &popup::Popup {
        &self.popup
    }

    /// `popup_menu()`: open the menu at the last pointer position.
    pub fn open_popup(&mut self) {
        let (x, y) = self.input_manager.mouse_position();
        let (x, _) = self.logical_point(x, y);
        self.open_popup_at(x);
    }

    /// Open the popup menu with an explicit pointer x, which is the `mouse_x`
    /// `init_popup_menu` clamps the frame anchor out of. Headless drivers and
    /// the Android entry use this because they have no window pointer.
    pub fn open_popup_at(&mut self, mouse_x: f32) {
        if self.popup.is_open() {
            return;
        }
        let slots = self.quick_slots();
        let count = slots.len();
        self.popup.open(mouse_x, slots);
        log::info!(
            "popup: opened at x={:.0} ({} quick save(s))",
            self.popup.frame_x(),
            count
        );
    }

    /// Pointer moved over the popup menu (hosts without an input manager, and
    /// the headless driver).
    pub fn popup_hover(&mut self, x: f32, y: f32) {
        self.popup.hover(x, y);
    }

    /// Left button pressed on the popup menu.
    pub fn popup_press(&mut self, x: f32, y: f32) {
        self.popup.press(x, y);
    }

    /// Left button released on the popup menu.
    pub fn popup_release(&mut self, x: f32, y: f32) {
        self.popup.release(x, y);
    }

    /// Key press routed to the popup menu (`EV_CURSOR`, `KEY_CANCEL`).
    pub fn popup_key(&mut self, key: input::KeyCode) {
        self.popup.key(key);
    }

    /// The backlog screen, for hosts and diagnostics.
    pub fn backlog(&self) -> &backlog::Backlog {
        &self.backlog
    }

    /// Whether the backlog may open: the story is on display and a text
    /// window is up (`frame_enable & CB_LOG_MASK` of the `ctrl` task). An
    /// open choice menu keeps the input, so the wheel cannot lift the backlog
    /// over it.
    pub fn can_open_backlog(&self) -> bool {
        self.title.is_none()
            && self.config_screen.is_none()
            && !self.popup.is_open()
            && !self.backlog.is_open()
            && !self.script_vm.state().scene.menu.open
            && self.script_vm.state().scene.text.visible
    }

    /// `CB_LOG`: open the backlog over the parked scene
    /// (`task_begin(5, adv_log_task, ...)`).
    pub fn open_backlog(&mut self) {
        if !self.can_open_backlog() {
            return;
        }
        let log = self.script_vm.state().scene.log.clone();
        let names = self.script_vm.name_table().clone();
        self.backlog.open(&log, &names);
        // `init_backlog` ends with `stop_voc(-1, 0)`.
        self.script_vm.stop_voc_all();
        log::info!("backlog: opened ({})", self.backlog.describe());
    }

    /// Route a key press to the open backlog (headless drivers).
    pub fn backlog_key(&mut self, key: input::KeyCode) {
        self.backlog.key(key);
    }

    /// Headless harness: replay `record` of the backlog the way the replay
    /// button and its YES answer do, then close the screen. The seek runs
    /// when the fade finished, like the native `log_jump` handover.
    pub fn backlog_jump(&mut self, record: usize) {
        self.open_backlog();
        if !self.backlog.is_open() {
            log::warn!("backlog: the jump harness could not open the screen");
            return;
        }
        self.backlog.harness_jump(record);
        self.backlog.close();
    }

    /// `snd_setpos(list[i], w->time)` of `voice_wait_task` case 1: jump the
    /// watched voice slots to the position the decide press cut to.
    fn seek_voice_slots(&mut self, time_ms: u32, track: usize) {
        let slots: Vec<usize> = if track == usize::MAX {
            (0..scene::VOC_TRACKS).collect()
        } else {
            vec![track]
        };
        for slot in slots {
            let channel = audio::AudioChannel::Voice;
            let position = time_ms as f32 / 1000.0;
            // Native `voice_wait_task` only seeks a playing voice whose own
            // duration reaches the requested position and which is still
            // before it. Idle and shorter clips are left alone.
            let should_seek = self.audio_engine.slot_playing(channel, slot as u32)
                && self
                    .audio_engine
                    .slot_duration(channel, slot as u32)
                    .map(|duration| duration >= position)
                    .unwrap_or(false)
                && self
                    .audio_engine
                    .slot_position(channel, slot as u32)
                    .map(|current| current < position)
                    .unwrap_or(false);
            if should_seek {
                if let Err(err) = self.audio_engine.seek_slot(channel, slot as u32, time_ms) {
                    log::warn!("audio: cannot seek voice track {slot}: {err:#}");
                }
            }
        }
    }

    /// `SNDPLAY` calls of `ev_adv_menu` (`SND_CURSOR` / `SND_DECIDE`).
    fn play_menu_sound(&mut self, sound: menu::MenuSound) {
        let name = match sound {
            menu::MenuSound::Cursor => "sys_cursor",
            menu::MenuSound::Decide => "sys_yes",
        };
        let Some(id) = self.load_named_sound(sounds::SoundKind::Se, name) else {
            return;
        };
        if let Err(err) = self.audio_engine.play(id, audio::AudioChannel::Se, 1.0) {
            log::warn!("audio: cannot play the menu sound {name}: {err:#}");
        }
    }

    /// `SNDPLAY` calls of the backlog task (`SND_CURSOR` / `SND_CLICK` /
    /// `SND_CANCEL`, the same system sounds the popup uses).
    fn play_backlog_sound(&mut self, sound: backlog::BacklogSound) {
        let name = match sound {
            backlog::BacklogSound::Cursor => "sys_cursor",
            backlog::BacklogSound::Click => "sys_click",
            backlog::BacklogSound::Cancel => "sys_no",
        };
        let Some(id) = self.load_named_sound(sounds::SoundKind::Se, name) else {
            return;
        };
        if let Err(err) = self.audio_engine.play(id, audio::AudioChannel::Se, 1.0) {
            log::warn!("backlog: cannot play {name}: {err:#}");
        }
    }

    /// Quick saves the popup's quick-load strip lists (`get_qsave_date`).
    ///
    /// The strip walks the slots in the native display order — newest first —
    /// showing each file's write time and the preview thumbnail the save
    /// carries; a slot without a file keeps the empty preview art of the
    /// sheet.
    fn quick_slots(&self) -> Vec<popup::QuickSlot> {
        self.save_manager
            .qsave_order()
            .iter()
            .filter_map(|slot| {
                let index = savefile::QSAVE_INDEX + slot;
                let record = self.save_manager.read(index).ok()?;
                Some((index, record))
            })
            .map(|(index, record)| popup::QuickSlot {
                date: self
                    .save_manager
                    .time(index)
                    .map(|time| {
                        format!(
                            "{:04}/{:02}/{:02} {:02}:{:02}:{:02}",
                            time.year, time.month, time.day, time.hour, time.minute, time.second
                        )
                    })
                    .unwrap_or_default(),
                thumbnail: savefile::preview_to_image(&record.preview),
            })
            .collect()
    }

    /// `screen_capture` of `global.c`: the game screen without overlays,
    /// which save previews and the file screen backdrop crop from
    /// (`BACKSCREEN`).
    fn capture_scene(&mut self) -> raster::Canvas {
        let mut canvas = raster::Canvas::new(raster::SCREEN_WIDTH, raster::SCREEN_HEIGHT);
        canvas.clear([0, 0, 0, 255]);
        self.composite_scene(&mut canvas);
        canvas
    }

    /// `screen_capture` for the file screen: over the story it captures the
    /// scene, over the title the title screen the screen replaces.
    fn capture_screen(&mut self) -> raster::Canvas {
        if self.title.is_some() {
            let mut canvas = raster::Canvas::new(raster::SCREEN_WIDTH, raster::SCREEN_HEIGHT);
            canvas.clear([0, 0, 0, 255]);
            if let Some(title) = &self.title {
                title.draw(&mut canvas);
            }
            return canvas;
        }
        self.capture_scene()
    }

    /// The save/load screen's sheets (`gload` of `init_storage`).
    fn load_file_assets(&mut self) {
        if self.scene_assets.file_assets_loaded {
            return;
        }
        let localize = self.localize_table();
        let mut assets = file_screen::FileAssets::load(&mut |name| {
            self.script_vm
                .read_archive_member("gfx.bin", name)
        });
        let (frame, parts) = self.popup_confirm_sheets();
        if let (Some(frame), Some(parts)) = (frame, parts) {
            assets.set_confirm_sheets(frame, parts);
        }
        if let Some(localize) = localize {
            assets.set_localize(localize);
        }
        self.scene_assets.file_assets = Some(assets);
        self.scene_assets.file_assets_loaded = true;
    }

    /// `file_mode = ...; call("sys\\file.c")` of the popup and the title.
    pub async fn open_file_screen(&mut self, mode: file_screen::OpenMode) -> Result<()> {
        // `main()` of `sys/file.c`: capture the screen, mute the SE tracks
        // and pause the normal-priority tasks.
        self.captured_scene = Some(self.capture_screen());
        self.load_file_assets();
        self.popup = popup::Popup::default();
        self.backlog = backlog::Backlog::default();
        let latest = self.save_manager.latest();
        let mut screen = file_screen::FileScreen::new();
        screen.open(mode, latest);
        self.file_screen = Some(screen);
        self.refresh_file_tabs();
        log::info!("file screen: opened in {:?} mode", mode);
        Ok(())
    }

    /// `update_file` of `sys/file.c`: the ten tabs of the current page.
    fn refresh_file_tabs(&mut self) {
        let Some(page) = self.file_screen.as_ref().map(|screen| screen.page) else {
            return;
        };
        let localize = self.localize_table();
        let mut views = Vec::with_capacity(file_screen::FILE_TAB_MAX);
        let mut locks = [false; file_screen::FILE_TAB_MAX];
        for tab in 0..file_screen::FILE_TAB_MAX {
            let slot = page * file_screen::FILE_TAB_MAX + tab;
            let mut view = file_screen::FileTabView {
                exists: self.save_manager.exists(slot),
                ..file_screen::FileTabView::default()
            };
            view.time = self.save_manager.time(slot);
            // `is_locked_file`: the lock bits of the system data.
            let lock_byte = self
                .config_settings
                .file_lock
                .get(slot / 8)
                .copied()
                .unwrap_or(0);
            let locked = lock_byte & (1 << (slot % 8)) != 0;
            locks[tab] = locked;
            view.locked = locked;
            if view.exists {
                if let Ok(record) = self.save_manager.read(slot) {
                    // `sd->var[VAR_DAY]` / `sd->var[VAR_ROUTE]`.
                    view.day = record.image.var.get(6).copied().unwrap_or(0);
                    view.route = record.image.var.get(7).copied().unwrap_or(0);
                    view.preview = savefile::preview_to_image(&record.preview);
                    let script_vm = self.script_vm.script_vm();
                    let message = |mess: u32| script_vm.packed_message_text(mess);
                    let name = |id: i32| script_vm.name_text(id);
                    let file_view = file_screen::FileView {
                        localize: localize.as_deref(),
                        message: &message,
                        name: &name,
                    };
                    view.message = file_screen::record_message(&record, &file_view);
                    view.speaker = String::new();
                }
            }
            views.push(view);
        }
        if let Some(screen) = self.file_screen.as_mut() {
            screen.refresh_tabs(&views, locks);
        }
    }

    /// Lock bit of a slot (`system->file_lock`).
    pub fn file_lock(&self, slot: usize) -> bool {
        self.config_settings
            .file_lock
            .get(slot / 8)
            .map(|byte| byte & (1 << (slot % 8)) != 0)
            .unwrap_or(false)
    }

    /// `set_lock_file` of `sys/file.c`, persisted with the system data.
    pub fn set_file_lock(&mut self, slot: usize, value: bool) {
        while self.config_settings.file_lock.len() <= slot / 8 {
            self.config_settings.file_lock.push(0);
        }
        let byte = &mut self.config_settings.file_lock[slot / 8];
        if value {
            *byte |= 1 << (slot % 8);
        } else {
            *byte &= !(1 << (slot % 8));
        }
        if let Err(error) = self.config_settings.save(&self.config_path) {
            log::warn!("save: cannot persist the lock bits: {error:#}");
        }
        self.persist_system_if_changed();
    }

    /// `file_task` phases 3 and 4: run the action a dialog or event picked.
    async fn file_action(&mut self, action: file_screen::FileAction) -> Result<()> {
        use file_screen::FileAction;
        match action {
            FileAction::Save(slot) => {
                self.save_game_to(slot).await?;
                if let Some(screen) = self.file_screen.as_mut() {
                    screen.save_finished(true);
                }
                self.refresh_file_tabs();
            }
            FileAction::Load(slot) => {
                let ok = self.load_game_from(slot).await?;
                if !ok {
                    // `mbox(MB_OK, "Error", LT_MSG_CORRUPTED_DATA)`: the
                    // screen stays open and the browser resumes.
                    if let Some(screen) = self.file_screen.as_mut() {
                        screen.load_finished(false);
                    }
                }
            }
            FileAction::Delete(slot) => {
                self.save_manager.delete(slot);
                // `update_file` clears the lock of a missing file.
                self.set_file_lock(slot, false);
                self.refresh_file_tabs();
            }
            FileAction::Swap(a, b) => {
                self.save_manager.swap(a, b);
                self.refresh_file_tabs();
            }
            FileAction::Lock(slot, value) => self.set_file_lock(slot, value),
            FileAction::ShowTitle => {
                self.file_screen = None;
                self.captured_scene = None;
                self.start_title().await?;
            }
            FileAction::Quit => {
                self.file_screen = None;
                self.captured_scene = None;
                self.request_exit();
            }
            FileAction::Closed => {
                self.file_screen = None;
                self.captured_scene = None;
            }
        }
        Ok(())
    }

    /// Sounds of the file screen (`SNDPLAY` calls of the event handlers).
    fn play_file_sound(&mut self, sound: file_screen::FileSound) {
        let name = sound.name();
        let Some(id) = self.load_named_sound(sounds::SoundKind::Se, name) else {
            return;
        };
        if let Err(err) = self.audio_engine.play(id, audio::AudioChannel::Se, 1.0) {
            log::warn!("file screen: cannot play {name}: {err:#}");
        }
    }

    /// Draw the save/load screen over the captured scene.
    fn composite_file_screen(&mut self, canvas: &mut raster::Canvas) {
        if self.scene_assets.file_assets.is_none() {
            return;
        }
        // The draw reads the font sheets through the script VM, so the screen
        // is taken out for the duration.
        let Some(screen) = self.file_screen.take() else {
            return;
        };
        let backdrop = self.captured_scene.clone();
        let level = if self.title.is_some() { 160 } else { 255 };
        let assets = self.scene_assets.file_assets.as_ref().unwrap();
        let mut glyphs = std::mem::take(&mut self.scene_assets.glyphs);
        {
            let script_vm = self.script_vm.script_vm_mut();
            let mut load = |face: u8, row: u8| {
                script_vm
                    .read_archive_member("gfx.bin", &format!("font\\{face:02}\\{row:02}.png"))
            };
            screen.draw(
                canvas,
                assets,
                backdrop.as_ref(),
                level,
                &mut glyphs,
                &mut load,
            );
        }
        self.scene_assets.glyphs = glyphs;
        self.file_screen = Some(screen);
    }

    /// `save_game_data(num)` of `global.c`: write the checkpoint as a native
    /// save image with a preview of the captured game screen.
    pub async fn save_game_to(&mut self, index: usize) -> Result<()> {
        let play_seconds = (self.play_ms / 1000).min(u32::MAX as u64) as u32;
        let image = self.script_vm.script_vm_mut().save_image(play_seconds)?;
        let canvas = self
            .captured_scene
            .take()
            .unwrap_or_else(|| self.capture_scene());
        let preview = savefile::preview_from_canvas(&canvas);
        let title = image.title_text();
        let record = savefile::SaveRecord { image, preview };
        self.save_manager.write(index, &record)?;
        // `save_game_data()` of `global.c` also calls `save_system_data()`.
        self.sync_system_data();
        let name = crate::save_state::SaveKind::file_name(index).unwrap_or_default();
        log::info!("save: wrote save/{name} title={title:?} play={play_seconds}s");
        Ok(())
    }

    /// `load_game_data(num)` + the ADV task's `load_game_state`: read, verify
    /// and re-enter the story at the recorded point. Returns `false` when the
    /// slot is empty or corrupted (the native `-1` / `-2` of `load_game_data`).
    pub async fn load_game_from(&mut self, index: usize) -> Result<bool> {
        let record = match self.save_manager.read(index) {
            Ok(record) => record,
            Err(savefile::LoadSaveError::Missing) => {
                log::warn!("load: slot {index} has no save file");
                return Ok(false);
            }
            Err(savefile::LoadSaveError::Corrupted) => {
                // `mbox(MB_OK, "Error", loc_text(LT_MSG_CORRUPTED_DATA))`
                log::warn!("load: slot {index} failed the crc check (corrupted data)");
                return Ok(false);
            }
        };
        if let Err(error) = self.script_vm.script_vm_mut().restore_from_image(&record.image) {
            log::warn!("load: slot {index} cannot restore the story: {error:#}");
            return Ok(false);
        }
        self.play_ms = u64::from(record.image.play_time) * 1000;
        // The native `longjmp` hands the screen back to the ADV task: every
        // overlay closes and the replayed script re-opens what it needs.
        self.popup = popup::Popup::default();
        self.backlog = backlog::Backlog::default();
        self.config_screen = None;
        self.file_screen = None;
        self.title = None;
        self.title_clock = None;
        self.stop_title_audio();
        self.captured_scene = None;
        let name = crate::save_state::SaveKind::file_name(index).unwrap_or_default();
        log::info!("load: read save/{name} title={:?} play={}", record.image.title_text(), self.play_ms / 1000);
        Ok(true)
    }

    /// `SNDPLAY` calls of the popup task.
    fn play_popup_sound(&mut self, sound: popup::PopupSound) {        let name = match sound {
            popup::PopupSound::Open => "sys_menu_window",
            popup::PopupSound::Cursor => "sys_cursor",
            popup::PopupSound::Click => "sys_click",
            popup::PopupSound::Cancel => "sys_no",
        };
        let Some(id) = self.load_named_sound(sounds::SoundKind::Se, name) else {
            return;
        };
        if let Err(err) = self.audio_engine.play(id, audio::AudioChannel::Se, 1.0) {
            log::warn!("popup: cannot play {name}: {err:#}");
        }
    }

    /// `popup_menu_task` case 4: run the entry the player picked.
    async fn popup_action(&mut self, entry: popup::PopupEntry) -> Result<()> {
        use popup::PopupEntry;
        log::info!("popup: {} selected", entry.name());
        match entry {
            PopupEntry::Config => self.open_config().await?,
            PopupEntry::Title => {
                // `stop_bgm(0); game_mode = next_mode;`: the title takes over.
                if let Err(err) = self.audio_engine.stop(audio::AudioChannel::Bgm) {
                    log::warn!("popup: cannot stop the scene BGM: {err:#}");
                }
                self.start_title().await?;
            }
            PopupEntry::Quit => self.request_exit(),
            PopupEntry::Back => {}
            PopupEntry::Save => {
                // `file_mode = FILE_SAVE; call("sys\\file.c")`.
                self.open_file_screen(file_screen::OpenMode::Save).await?;
            }
            PopupEntry::Load => {
                // `file_mode = FILE_LOAD; call("sys\\file.c")`.
                self.open_file_screen(file_screen::OpenMode::Load).await?;
            }
            PopupEntry::QSave => {
                // `case PM_QSAVE`: the popup already asked `YN_QSAVE_DATA`;
                // `get_qsave_date(); screen_capture(); save_game_data(n)`.
                let index = self.save_manager.qsave_target();
                self.save_game_to(index).await?;
                if let Some(screen) = self.file_screen.as_mut() {
                    screen.save_finished(true);
                }
            }
            PopupEntry::QLoad => {
                // `case PM_QLOAD`: load the row the strip showed
                // (`qsave_order[qload_index]`).
                let order = self.save_manager.qsave_order();
                let index = order
                    .get(self.popup.qload_index())
                    .map(|row| savefile::QSAVE_INDEX + row);
                let Some(index) = index else {
                    return Ok(());
                };
                let loaded = self.load_game_from(index).await?;
                if !loaded {
                    log::warn!("popup: the quick save of row {} is unreadable", index);
                }
            }
        }
        Ok(())
    }

    /// Draw the popup menu and its dialog over `canvas`.
    fn composite_popup(&mut self, canvas: &mut raster::Canvas) {
        if !self.popup.is_open() {
            return;
        }
        let sheet = self.popup_sheet();
        let (frame, parts) = self.popup_confirm_sheets();
        let localize = self.localize_table();
        let Engine {
            script_vm,
            scene_assets,
            popup,
            ..
        } = self;
        let mut load = |face: u8, row: u8| {
            script_vm.read_archive_member("gfx.bin", &format!("font\\{face:02}\\{row:02}.png"))
        };
        popup.draw(
            canvas,
            sheet.as_deref(),
            popup::PopupConfirmAssets {
                frame: frame.as_deref(),
                parts: parts.as_deref(),
                localize: localize.as_deref(),
            },
            &mut scene_assets.glyphs,
            &mut load,
        );
    }

    /// `sys\common\popup_menu.png`, read once from `gfx.bin`.
    fn popup_sheet(&mut self) -> Option<Arc<raster::Image>> {
        if self.scene_assets.popup_sheet_loaded {
            return self.scene_assets.popup_sheet.clone();
        }
        let image = self
            .script_vm
            .read_archive_member("gfx.bin", popup::POPUP_ASSET)
            .and_then(|data| raster::Image::from_png(&data).ok())
            .map(Arc::new);
        if image.is_none() {
            log::warn!("popup: {} missing from gfx.bin", popup::POPUP_ASSET);
        }
        self.scene_assets.popup_sheet = image.clone();
        self.scene_assets.popup_sheet_loaded = true;
        image
    }

    /// `notice_frame.png` and `confirm_parts.png` of the TITLE / QUIT dialog.
    fn popup_confirm_sheets(
        &mut self,
    ) -> (Option<Arc<raster::Image>>, Option<Arc<raster::Image>>) {
        if !self.scene_assets.popup_confirm_loaded {
            let frame = self
                .script_vm
                .read_archive_member("gfx.bin", "sys\\common\\notice_frame.png")
                .and_then(|data| raster::Image::from_png(&data).ok())
                .map(Arc::new);
            let parts = self
                .script_vm
                .read_archive_member("gfx.bin", "sys\\common\\confirm_parts.png")
                .and_then(|data| raster::Image::from_png(&data).ok())
                .map(Arc::new);
            self.scene_assets.popup_confirm_frame = frame;
            self.scene_assets.popup_confirm_parts = parts;
            self.scene_assets.popup_confirm_loaded = true;
        }
        (
            self.scene_assets.popup_confirm_frame.clone(),
            self.scene_assets.popup_confirm_parts.clone(),
        )
    }

    /// `db_localize.bin` tables, loaded once per run (`None` when missing).
    fn localize_table(&mut self) -> Option<Arc<localize::Localize>> {
        if !self.scene_assets.localize_loaded {
            let loaded = localize::Localize::load(&mut self.script_vm)
                .ok()
                .map(Arc::new);
            self.scene_assets.localize = loaded;
            self.scene_assets.localize_loaded = true;
        }
        self.scene_assets.localize.clone()
    }

    /// Draw the ADV control bar (`ctrl_frame_task`).
    ///
    /// It sits above the text window and below the choice menu, which matches
    /// the native priorities (`frame_prio+1` for the buttons, the menu task
    /// above them).
    fn composite_quick_menu(&mut self, canvas: &mut raster::Canvas) {
        if !self.quick_menu.is_visible() {
            return;
        }
        let Some(sheet) = self.quick_sheet() else {
            return;
        };
        let hints = self.quick_hints();
        let Engine {
            script_vm,
            scene_assets,
            quick_menu,
            ..
        } = self;
        let mut load = |face: u8, row: u8| {
            let name = format!("font\\{face:02}\\{row:02}.png");
            script_vm.read_archive_member("gfx.bin", &name)
        };
        quick_menu.draw(canvas, &sheet, &hints, &mut scene_assets.glyphs, &mut load);
    }

    /// Sheet of the control bar, read once from `gfx.bin`.
    fn quick_sheet(&mut self) -> Option<Arc<raster::Image>> {
        if self.scene_assets.quick_sheet_loaded {
            return self.scene_assets.quick_sheet.clone();
        }
        let image = self
            .script_vm
            .read_archive_member("gfx.bin", quick::CONTROL_ASSET)
            .and_then(|data| raster::Image::from_png(&data).ok())
            .map(Arc::new);
        if image.is_none() {
            log::warn!("quick menu: {} missing from gfx.bin", quick::CONTROL_ASSET);
        }
        self.scene_assets.quick_sheet = image.clone();
        self.scene_assets.quick_sheet_loaded = true;
        image
    }

    /// Localised help strings of the buttons, in `CB_*` order.
    fn quick_hints(&mut self) -> Vec<String> {
        match self.localize_table() {
            Some(localize) => quick::Control::ALL
                .iter()
                .map(|control| localize.text(control.hint_id()).to_string())
                .collect(),
            None => vec![String::new(); quick::Control::ALL.len()],
        }
    }

    /// Run a quick menu button. The port implements the screens it has; the
    /// others report that they are missing instead of pretending to work.
    async fn quick_action(&mut self, control: quick::Control) -> Result<()> {
        log::info!("quick menu: {} activated", control.name());
        match control {
            quick::Control::Menu => self.open_popup(),
            quick::Control::Config => self.open_config().await?,
            quick::Control::Log => self.open_backlog(),
            quick::Control::Save => {
                // `CB_SAVE` of `text.inc`: open the save browser.
                self.open_file_screen(file_screen::OpenMode::Save).await?;
            }
            quick::Control::Load => {
                // `CB_LOAD` of `text.inc`: open the load browser.
                self.open_file_screen(file_screen::OpenMode::Load).await?;
            }
            quick::Control::QSave => {
                // `CB_QSAVE`: write the next quick slot.
                let index = self.save_manager.qsave_target();
                self.save_game_to(index).await?;
                if let Some(screen) = self.file_screen.as_mut() {
                    screen.save_finished(true);
                }
            }
            quick::Control::QLoad => {
                // `CB_QLOAD`: restore the newest quick save.
                let order = self.save_manager.qsave_order();
                let index = order.first().map(|row| savefile::QSAVE_INDEX + row);
                if let Some(index) = index {
                    let loaded = self.load_game_from(index).await?;
                    if !loaded {
                        log::warn!("quick menu: the quick save of row {index} is unreadable");
                    }
                } else {
                    log::warn!("quick menu: Q.LOAD has no quick save");
                }
            }
            quick::Control::Title => {
                // `CB_TITLE` of `text.inc`: confirm and return to the title.
                if let Err(err) = self.audio_engine.stop(audio::AudioChannel::Bgm) {
                    log::warn!("quick menu: cannot stop the scene BGM: {err:#}");
                }
                self.start_title().await?;
            }
            quick::Control::Auto => {
                // `CB_AUTO` of `text.inc`: toggle auto-play.
                let current = self.script_vm.state().scene.auto_play;
                self.script_vm.state_mut().scene.auto_play = if current == 0 { 1 } else { 0 };
                log::info!("quick menu: auto-play {}", self.script_vm.state().scene.auto_play);
            }
            quick::Control::Skip => {
                // `CB_SKIP` of `text.inc`: request a force skip of the rest of
                // the current message.
                log::info!("quick menu: skip requested");
            }
            quick::Control::Hide => {
                // `text_off_task`: drop the text window and its message.
                self.script_vm.state_mut().scene.text.visible = false;
            }
            quick::Control::PrevMenu => {
                // `CB_PREV_MENU` of `text.inc`: rewind to the last recorded
                // menu and replay the story up to it.
                if !self.script_vm.seek_prev_menu() {
                    log::warn!("quick menu: PREV MENU has no scene to rewind to");
                }
            }
            quick::Control::NextMenu => {
                // `CB_NEXT_MENU` of `text.inc`: fast forward to the next menu.
                if !self.script_vm.seek_next_menu() {
                    log::warn!("quick menu: NEXT MENU needs a parked message");
                }
            }
            _ => log::warn!(
                "quick menu: {} has no implementation in the port yet",
                control.name()
            ),
        }
        Ok(())
    }

    /// Push the quick menu's master volume to the audio backend without the
    /// CONFIG screen's per-change log line.
    fn apply_quick_volume(&mut self) {
        use audio::AudioChannel;
        let settings = self.config_settings.clone();
        let groups = [
            (0usize, AudioChannel::Bgm),
            (1, AudioChannel::Bgv),
            (2, AudioChannel::Ambient),
            (3, AudioChannel::Se),
            (4, AudioChannel::Se),
            (5, AudioChannel::System),
            (6, AudioChannel::Voice),
        ];
        for (group, channel) in groups {
            if let Err(err) = self
                .audio_engine
                .set_channel_volume(channel, settings.group_gain(group))
            {
                log::warn!("quick menu: cannot set {:?} volume: {err:#}", channel);
            }
        }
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
        let size = window.inner_size();
        self.window_size = (size.width.max(1), size.height.max(1));
        self.render_engine.attach_software(&self.config, window)
    }

    /// Run a title entry. Only NEW GAME has a destination in the port; the
    /// other screens and the save loader report that they are missing instead
    /// of pretending to work.
    async fn title_action(&mut self, action: title::TitleAction) -> Result<()> {
        use title::TitleAction;
        match action {
            TitleAction::NewGame => {
                log::info!("title: NEW GAME");
                self.start_story().await?;
            }
            TitleAction::Continue => {
                // `case MENU_CONTINUE: load_game_data(file_latest)`.
                let Some(index) = self.save_manager.latest() else {
                    log::warn!("title: CONTINUE has no save to load");
                    return Ok(());
                };
                log::info!("title: CONTINUE loads slot {index}");
                let loaded = self.load_game_from(index).await?;
                if !loaded {
                    // Fall back to the title the native longjmp would leave
                    // behind (the load failed, the title stays).
                    self.start_title().await?;
                }
            }
            TitleAction::Load => {
                // `file_mode = FILE_LOAD_ONLY; call("sys\\file.c")`.
                self.open_file_screen(file_screen::OpenMode::LoadOnly).await?;
            }
            TitleAction::Config => self.open_config().await?,
            TitleAction::Extra => {
                log::warn!("title: the extra menu is not implemented and stays disabled")
            }
            TitleAction::WebSite => log::warn!(
                "title: the official site is https://www.escude.co.jp/ (no browser is launched)"
            ),
            TitleAction::Quit => {
                log::info!("title: QUIT");
                self.request_exit();
            }
        }
        Ok(())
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
        // The title animates on wall-clock time, like the native tasks.
        let now = std::time::Instant::now();
        let previous = self.title_clock.replace(now);
        let dt_ms = previous
            .map(|previous| now.duration_since(previous).as_millis().min(100) as u32)
            .unwrap_or(16);
        // The audio fades run on the native millisecond clock (`getcount(1)`),
        // so they see the real elapsed time instead of the UI's capped frame
        // delta: a long frame advances a fade by the time it took.
        let audio_dt_ms = previous
            .map(|previous| now.duration_since(previous).as_secs_f32() * 1000.0)
            .unwrap_or(16.0);
        let config_update = self.config_screen.as_mut().map(|screen| {
            screen.tick(dt_ms);
            (screen.take_sounds(), screen.take_action(), screen.take_dirty())
        });
        if let Some((sounds, action, dirty)) = config_update {
            self.play_config_sounds(sounds);
            if dirty {
                self.apply_config_audio();
            }
            match action {
                Some(config_screen::ConfigAction::Close) => self.close_config(),
                Some(config_screen::ConfigAction::Title) => {
                    self.close_config();
                    if self.title.is_none() {
                        self.start_title().await?;
                    }
                }
                Some(config_screen::ConfigAction::Quit) => {
                    self.close_config();
                    self.request_exit();
                }
                None => {}
            }
        } else {
            let (action, sounds) = if let Some(title) = &mut self.title {
                title.tick(dt_ms);
                (title.take_action(), title.take_sounds())
            } else {
                (None, Vec::new())
            };
            for sound in sounds {
                self.play_title_sound(sound);
            }
            if let Some(action) = action {
                self.title_action(action).await?;
            }
        }

        // `anime_task`: the scene's `MOT` layers run on the frame clock and
        // share their registers with `proc_mot_set` / `proc_mot_get`.
        self.tick_scene_mots(dt_ms);
        // `flash_task` / `quake_task` run on the wall clock like the native
        // tasks (`get_tick`).
        self.script_vm
            .state_mut()
            .scene
            .cg
            .tick_effects(dt_ms);
        // `click_cursor_on` / `click_cursor_off`: the click-wait cursor follows
        // the last glyph of the line that waits for a click.
        self.tick_click_cursor();

        // Update script VM. `popup_menu_task` and `adv_log_task` pause the
        // normal-priority tasks (`task_pause_prio(TP_NORMAL_MASK)`), so the
        // script and its waits stay parked while either screen is open.
        if !self.popup.is_open() && !self.backlog.is_open() && self.file_screen.is_none() {
            self.script_vm.update().await?;
        }

        // Quick menu: the native `ctrl_frame_task` only shows the row while a
        // text window is open, and the story owns it (the title and the
        // configuration screen never show it).
        let text_visible = self.script_vm.state().scene.text.visible
            && self.title.is_none()
            && self.config_screen.is_none();
        self.quick_menu.tick(dt_ms as f32, text_visible);
        if self.config_settings.master_volume != self.quick_menu.volume {
            self.config_settings.master_volume = self.quick_menu.volume;
            self.apply_quick_volume();
        }
        if let Some(control) = self.quick_menu.take_activated() {
            self.quick_action(control).await?;
        }

        // Popup menu: the 300 ms fade clock, the sounds of the event handlers
        // and the entry the task selected once it faded out.
        self.popup.tick(dt_ms as f32);
        for sound in self.popup.take_sounds() {
            self.play_popup_sound(sound);
        }
        if let Some(entry) = self.popup.take_action() {
            self.popup_action(entry).await?;
        }

        // `ev_adv_menu` sounds (`SND_CURSOR` on hover enter,
        // `SND_DECIDE` on press).
        for sound in self.script_vm.state_mut().scene.menu.take_sounds() {
            self.play_menu_sound(sound);
        }

        // The voice waits of `adv_voc_wait` / `proc_vt` end on the backend
        // state; a decide press raised a seek the engine applies here.
        if let Some((time_ms, track)) = self.script_vm.state_mut().take_voice_seek_request() {
            self.seek_voice_slots(time_ms, track);
        }
        match self.script_vm.state().wait_state {
            script::WaitState::Voice(track) => {
                let idle = if track == usize::MAX {
                    !(0..scene::VOC_TRACKS).any(|slot| {
                        self.audio_engine
                            .slot_playing(audio::AudioChannel::Voice, slot as u32)
                    })
                } else {
                    !self
                        .audio_engine
                        .slot_playing(audio::AudioChannel::Voice, track as u32)
                };
                if idle {
                    self.script_vm.state_mut().wait_state = script::WaitState::None;
                }
            }
            script::WaitState::Sync { flag, .. } => {
                let cg = &self.script_vm.state().scene.cg;
                let running = (flag & 0x02 != 0 && cg.quake.is_some())
                    || (flag & 0x04 != 0 && cg.flash.is_some())
                    || (flag & 0x08 != 0 && cg.trans.iter().any(|track| track.is_some()));
                if !running {
                    self.script_vm.state_mut().wait_state = script::WaitState::None;
                }
            }
            script::WaitState::Se(track) => {
                let idle = if track == usize::MAX {
                    !(0..scene::SE_TRACKS).any(|slot| {
                        self.audio_engine
                            .slot_playing(audio::AudioChannel::Se, slot as u32)
                    })
                } else {
                    !self
                        .audio_engine
                        .slot_playing(audio::AudioChannel::Se, track as u32)
                };
                if idle {
                    self.script_vm.state_mut().wait_state = script::WaitState::None;
                }
            }
            script::WaitState::VoicePos { time_ms, track } => {
                let slots: Vec<usize> = if track == usize::MAX {
                    (0..scene::VOC_TRACKS).collect()
                } else {
                    vec![track]
                };
                // `voice_wait_task` case 1: keep waiting while any playing
                // voice is still before the position.
                let pending = slots.iter().any(|slot| {
                    let channel = audio::AudioChannel::Voice;
                    let target = time_ms as f32 / 1000.0;
                    self.audio_engine.slot_playing(channel, *slot as u32)
                        && self
                            .audio_engine
                            .slot_duration(channel, *slot as u32)
                            .map(|duration| duration >= target)
                            .unwrap_or(false)
                        && self
                            .audio_engine
                            .slot_position(channel, *slot as u32)
                            .map(|position| position < target)
                            .unwrap_or(false)
                });
                if !pending {
                    self.script_vm.state_mut().wait_state = script::WaitState::None;
                }
            }
            _ => {}
        }

        // Save/load screen: the save/load browser pauses the normal-priority
        // tasks the same way the popup does (`task_pause_prio`).
        if let Some(screen) = self.file_screen.as_mut() {
            screen.tick(dt_ms);
        }
        if self.file_screen.is_some() {
            let page = self.file_screen.as_ref().map(|screen| screen.page);
            if page != self.file_page_cache {
                // `ev_page_index` / `ev_page_spin` re-run `update_file`.
                self.file_page_cache = page;
                self.refresh_file_tabs();
            }
        }
        if self.file_screen.is_some() {
            for sound in self.file_screen.as_mut().unwrap().take_sounds() {
                self.play_file_sound(sound);
            }
            let action = self.file_screen.as_mut().unwrap().take_action();
            if let Some(action) = action {
                self.file_action(action).await?;
            }
            if self.file_screen.is_none() {
                // A closed screen drops the capture with it.
                self.captured_scene = None;
            }
        }

        // Backlog: the 300 ms fade clock, the repeat keys and the voice
        // replay queue (`voc_queue_task`), which the engine drives because
        // the script tasks are paused.
        if self.backlog.is_open() {
            self.backlog.tick(dt_ms as f32);
            for sound in self.backlog.take_sounds() {
                self.play_backlog_sound(sound);
            }
            let playing = self.audio_engine.is_playing(audio::AudioChannel::Voice);
            if let Some(step) = self.backlog.poll_replay(playing) {
                match step {
                    backlog::ReplayStep::Restart(group) => {
                        self.script_vm.stop_voc_all();
                        self.script_vm.play_voc_group(&group);
                    }
                    backlog::ReplayStep::Next(group) => {
                        self.script_vm.play_voc_group(&group);
                    }
                    backlog::ReplayStep::Stop => self.script_vm.stop_voc_all(),
                }
            }
            for action in self.backlog.take_actions() {
                match action {
                    backlog::BacklogAction::Jump(record) => {
                        // `log_jump` of the resumed ADV control task: restore
                        // the record's scene snapshot and seek to its message.
                        let entry = self
                            .script_vm
                            .state()
                            .scene
                            .log
                            .get(record)
                            .map(|entry| (entry.scene, entry.mess));
                        if let Some((scene, mess)) = entry {
                            if !self.script_vm.seek_to_message(scene, mess) {
                                log::warn!("backlog: the replay of record {record} has no scene to seek to");
                            }
                        } else {
                            log::warn!("backlog: the replay record {record} left the history");
                        }
                    }
                    backlog::BacklogAction::VoiceSave(record) => log::warn!(
                        "backlog: the voice registration of record {record} needs ext/voice.c, which the port does not implement yet"
                    ),
                }
            }
        }

        // The story play time accumulates while the ADV runs (`getcount(10)`
        // of `save_game_data`), and the auto save `proc_auto_save` asked for
        // is written once the frame parked.
        if self.title.is_none() && self.config_screen.is_none() {
            self.play_ms = self.play_ms.saturating_add(u64::from(dt_ms));
        }
        if self.script_vm.script_vm_mut().take_auto_save_request() {
            let index = self.save_manager.asave_target();
            if let Err(error) = self.save_game_to(index).await {
                log::warn!("auto save failed: {error:#}");
            } else {
                log::info!("auto save written to save/auto_save_001.dat");
            }
        }

        // The scene records what should be sounding (bgm / ambient / effects /
        // voices / backing vocals); start and stop the backend to match it.
        if self.title.is_none() {
            let (bgm, amb, se, voc, bgv) = {
                let scene = &self.script_vm.state().scene;
                (
                    scene.bgm.clone(),
                    scene.amb.clone(),
                    scene.se.clone(),
                    scene.voc.clone(),
                    scene.bgv.clone(),
                )
            };
            self.scene_audio.sync(
                &mut self.audio_engine,
                &mut self.script_vm,
                audio_dt_ms,
                &bgm,
                &amb,
                &se,
                &voc,
                &bgv,
            );
        }

        // Update game state
        self.game_state.update(&mut self.script_vm);

        // Update audio
        self.audio_engine.update(&self.game_state);

        Ok(())
    }

    /// Compose one frame with the CPU compositor and present it.
    ///
    /// The composed surface is kept: when the scene state did not change, the
    /// previous picture is re-presented without recomposing (and the window
    /// backend skips its copy as well), so a parked ADV view costs almost
    /// nothing per frame.
    pub async fn render_frame_once(&mut self) -> Result<()> {
        let compose_started = std::time::Instant::now();
        self.persist_system_if_changed();
        let changed = self.scene_changed();
        if changed || self.scene_assets.last_frame.is_none() {
            let mut canvas = self
                .scene_assets
                .last_frame
                .take()
                .unwrap_or_else(|| raster::Canvas::new(raster::SCREEN_WIDTH, raster::SCREEN_HEIGHT));
            canvas.clear([0, 0, 0, 255]);
            self.composite_frame(&mut canvas);
            self.scene_assets.last_frame = Some(canvas);
        }
        let compose_took = compose_started.elapsed();
        let Self {
            render_engine,
            scene_assets,
            ..
        } = self;
        let canvas = scene_assets
            .last_frame
            .as_ref()
            .expect("the frame was just composed");
        let present_started = std::time::Instant::now();
        render_engine.present_frame(canvas, changed)?;
        log::trace!(
            "frame: compose {:?}, present {:?} (changed={changed})",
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