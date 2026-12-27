//! VM integration for ACPX engine

use anyhow::Result;
use crate::archive::ArchiveManager;
use crate::script::{ScriptVM, WaitState, RenderCommands};
use crate::render::RenderEngine;
use crate::audio::AudioEngine;
use crate::input::InputManager;
use crate::game::GameState;

/// VM wrapper that integrates script VM with engine systems
pub struct VM {
    script_vm: ScriptVM,
    render_engine: Option<RenderEngine>,
    audio_engine: Option<AudioEngine>,
    input_manager: Option<InputManager>,
    game_state: Option<GameState>,
}

impl VM {
    /// Create a new VM
    pub async fn new(archive_manager: ArchiveManager) -> Result<Self> {
        let script_vm = ScriptVM::new(archive_manager).await?;
        Ok(Self { 
            script_vm,
            render_engine: None,
            audio_engine: None,
            input_manager: None,
            game_state: None,
        })
    }

    /// Set render engine
    pub fn set_render_engine(&mut self, render_engine: RenderEngine) {
        self.render_engine = Some(render_engine);
    }

    /// Set audio engine
    pub fn set_audio_engine(&mut self, audio_engine: AudioEngine) {
        self.audio_engine = Some(audio_engine);
    }

    /// Set input manager
    pub fn set_input_manager(&mut self, input_manager: InputManager) {
        self.input_manager = Some(input_manager);
    }

    /// Set game state
    pub fn set_game_state(&mut self, game_state: GameState) {
        self.game_state = Some(game_state);
    }

    /// Reference to the interpreter state.
    pub fn state(&self) -> &crate::script::VMState {
        self.script_vm.state()
    }

    /// Mutable interpreter state, for host-side screen actions such as the
    /// quick menu's text-hide button.
    pub fn state_mut(&mut self) -> &mut crate::script::VMState {
        self.script_vm.state_mut()
    }

    /// Drop a requested movie mode, as a host without a movie player would
    /// after the movie ends.
    pub fn finish_movie_mode(&mut self) -> bool {
        self.script_vm.finish_movie_mode()
    }

    /// `init_save_data` of `lithium.c`: a fresh story records scene
    /// snapshot 0, the anchor of the replay ring.
    pub fn init_scene_snapshots(&mut self) {
        self.script_vm.init_scene_snapshots();
    }

    /// Install the host clock of `gettime()`.
    pub fn set_host_clock(&mut self, clock: crate::script::HostClock) {
        self.script_vm.set_host_clock(clock);
    }

    /// The backlog's replay button: restore the record's scene snapshot and
    /// fast forward the script until the record's message displays.
    pub fn seek_to_message(&mut self, scene: u32, mess: u32) -> bool {
        self.script_vm.seek_to_message(scene, mess)
    }

    /// The control bar's `CB_PREV_MENU`: rewind to the last recorded menu.
    pub fn seek_prev_menu(&mut self) -> bool {
        self.script_vm.seek_prev_menu()
    }

    /// The control bar's `CB_NEXT_MENU`: fast forward to the next menu.
    pub fn seek_next_menu(&mut self) -> bool {
        self.script_vm.seek_next_menu()
    }

    /// Pick an entry of the awaiting choice menu (`0` is the top entry).
    pub fn select_option(&mut self, index: usize) -> bool {
        self.script_vm.select_option(index)
    }

    /// Move the open menu's cursor by `delta` rows.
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

    /// Load entry script
    pub async fn load_entry_script(&mut self) -> Result<()> {
        self.script_vm.load_entry_script().await
    }

    /// Load one script file by name (headless diagnostics).
    pub fn load_named_script(&mut self, name: &str) -> Result<()> {
        self.script_vm.load_named_script(name)
    }

    /// Update VM - executes script instructions and updates engine systems
    pub async fn update(&mut self) -> Result<()> {
        // Update input
        if let Some(input) = &mut self.input_manager {
            input.poll_events();
        }

        // Update script VM
        self.script_vm.update().await?;

        // Update audio
        if let (Some(audio), Some(game_state)) = (&mut self.audio_engine, &self.game_state) {
            audio.update(game_state);
        }

        // Render frame
        if let Some(render) = &mut self.render_engine {
            // Get render commands from script VM
            let commands = self.script_vm.prepare_render_commands();
            // Convert RenderCommands to RenderCommand slice
            let render_commands: Vec<crate::render::RenderCommand> = Vec::new(); // TODO: Convert
            render.render_frame(&render_commands).await?;
        }

        Ok(())
    }

    /// Check if VM is waiting
    pub fn is_waiting(&self) -> bool {
        self.script_vm.wait_state() != WaitState::None
    }

    /// Get wait state
    pub fn wait_state(&self) -> WaitState {
        self.script_vm.wait_state()
    }

    /// Check if engine should exit
    pub fn should_exit(&self) -> bool {
        self.script_vm.should_exit()
    }

    // Input handlers - delegate to script VM and input manager
    pub fn handle_key_down(&mut self, key: crate::input::KeyCode) {
        self.script_vm.handle_key_down(key);
        if let Some(input) = &mut self.input_manager {
            // InputManager uses process_event for window events
            // Key events are handled via window events
        }
    }

    pub fn handle_key_up(&mut self, key: crate::input::KeyCode) {
        self.script_vm.handle_key_up(key);
    }

    pub fn handle_mouse_move(&mut self, x: f32, y: f32) {
        self.script_vm.handle_mouse_move(x, y);
    }

    pub fn handle_mouse_down(&mut self, button: crate::input::MouseButton, x: f32, y: f32) {
        self.script_vm.handle_mouse_down(button, x, y);
    }

    pub fn handle_mouse_up(&mut self, button: crate::input::MouseButton, x: f32, y: f32) {
        self.script_vm.handle_mouse_up(button, x, y);
    }

    pub fn handle_touch_start(&mut self, id: u64, x: f32, y: f32) {
        self.script_vm.handle_touch_start(id, x, y);
    }

    pub fn handle_touch_move(&mut self, id: u64, x: f32, y: f32) {
        self.script_vm.handle_touch_move(id, x, y);
    }

    pub fn handle_touch_end(&mut self, id: u64, x: f32, y: f32) {
        self.script_vm.handle_touch_end(id, x, y);
    }

    /// Get script VM reference
    pub fn script_vm(&self) -> &ScriptVM {
        &self.script_vm
    }

    /// Get mutable script VM reference
    pub fn script_vm_mut(&mut self) -> &mut ScriptVM {
        &mut self.script_vm
    }

    /// Image sheet entry of a packed image id (`get_cg_info`).
    pub fn image_info(&self, id: i32) -> Option<crate::cg::CgInfo> {
        self.script_vm.image_info(id)
    }

    /// Display name of a speaker row (`name_dat[id].text`).
    pub fn name_text(&self, id: i32) -> Option<String> {
        self.script_vm.name_text(id)
    }

    /// Text color of a speaker row (`name_dat[id].color`, `0xRRGGBB`).
    pub fn name_color(&self, id: i32) -> Option<u32> {
        self.script_vm.name_color(id)
    }

    /// The speaker registry (`name_dat[]`), for the backlog's portraits.
    pub fn name_table(&self) -> &crate::names::NameTable {
        self.script_vm.name_table()
    }

    /// `stop_voc(-1, 0)`: stop every voice track at once.
    pub fn stop_voc_all(&mut self) {
        self.script_vm.stop_voc_all()
    }

    /// `play_voc_id` for every track of one backlog record message.
    pub fn play_voc_group(&mut self, ids: &[i32]) {
        self.script_vm.play_voc_group(ids)
    }

    /// Sound row named `name` (`get_bgm_index` and friends).
    pub fn sound_entry(
        &self,
        kind: crate::sounds::SoundKind,
        name: &str,
    ) -> Option<crate::sounds::SoundEntry> {
        self.script_vm.sound_entry(kind, name)
    }

    /// Packed image id of a registration name (`get_bg_index`).
    pub fn image_id(&self, name: &str) -> Option<i32> {
        self.script_vm.image_id(name)
    }

    /// Member of an archive by file name, whatever its directory is.
    pub fn resolve_member(&mut self, archive: &str, file_name: &str) -> Option<String> {
        self.script_vm.resolve_member(archive, file_name)
    }

    /// Raw bytes of an archive member.
    pub fn read_archive_member(&mut self, archive: &str, name: &str) -> Option<Vec<u8>> {
        self.script_vm.read_archive_member(archive, name)
    }

    /// `play_frame_sound` of `global.c`: start a `MOT` frame sound.
    pub fn play_frame_sound(
        &mut self,
        track: usize,
        name: &str,
        volume: u8,
        looped: bool,
        fade_ms: u32,
    ) {
        self.script_vm
            .play_frame_sound(track, name, volume, looped, fade_ms);
    }

    /// `stop_frame_sound` of `global.c`: fade out a frame sound track.
    pub fn stop_frame_sound(&mut self, track: usize, fade_ms: u32) {
        self.script_vm.stop_frame_sound(track, fade_ms);
    }

    /// `play_voc` for a `MOT` script.
    pub fn play_frame_voice(&mut self, id: i32, volume: i32) {
        self.script_vm.play_frame_voice(id, volume);
    }

    /// `stop_voc` for a `MOT` script.
    pub fn stop_frame_voice(&mut self) {
        self.script_vm.stop_frame_voice();
    }
}