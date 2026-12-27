//! Game state management for ACPX engine

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use crate::config::GameConfig;
use crate::render::{RenderCommand, TextureId};
use crate::audio::AudioChannel;

/// Game state
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameState {
    // Scene
    pub current_scene: String,
    pub current_chapter: String,
    pub scene_args: HashMap<String, String>,

    // Background
    pub background: Option<String>,
    pub background_pos: (f32, f32),
    pub background_scale: (f32, f32),

    // Sprites
    pub sprites: Vec<SpriteState>,

    // Text
    pub current_text: Option<TextState>,
    pub text_history: Vec<TextHistoryEntry>,
    pub name_display: Option<String>,

    // Choices
    pub current_choices: Vec<Choice>,
    pub choice_result: Option<usize>,

    // Audio
    pub bgm_playing: Option<String>,
    pub bgm_volume: f32,
    pub bgm_position: f32,
    pub bgm_loop: bool,

    // Flags
    pub flags: HashMap<String, bool>,
    pub variables: HashMap<String, i64>,

    // Progression
    pub seen_scenes: Vec<String>,
    pub seen_texts: Vec<String>,
    pub unlocked_cgs: Vec<String>,
    pub unlocked_movies: Vec<String>,
    pub unlocked_music: Vec<String>,
    pub choices_made: HashMap<String, usize>,

    // Config
    pub config: GameConfig,

    // System
    pub playtime: u64,
    pub should_exit: bool,
    pub in_menu: bool,
    pub menu_stack: Vec<String>,
}

/// Sprite state
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpriteState {
    pub id: u32,
    pub name: String,
    pub texture_id: Option<TextureId>,
    pub x: f32,
    pub y: f32,
    pub origin_x: f32,
    pub origin_y: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub rotation: f32,
    pub alpha: f32,
    pub color: [f32; 4],
    pub visible: bool,
    pub animation: Option<String>,
    pub animation_frame: usize,
    pub animation_timer: f32,
    pub animation_speed: f32,
    pub layer: i32,
}

/// Text state
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextState {
    pub speaker: Option<String>,
    pub text: String,
    pub voice: Option<String>,
    pub speed: f32,
    pub color: [f32; 4],
    pub font_size: f32,
    pub reveal_progress: f32,
    pub wait_for_click: bool,
    pub auto_advance_timer: f32,
}

/// Text history entry
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextHistoryEntry {
    pub speaker: Option<String>,
    pub text: String,
    pub voice: Option<String>,
    pub timestamp: u64,
}

/// Choice
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Choice {
    pub text: String,
    pub target_scene: Option<String>,
    pub target_label: Option<String>,
    pub condition: Option<String>,
    pub enabled: bool,
    pub selected: bool,
}

/// Render command batch
#[derive(Debug, Default)]
pub struct RenderCommandBatch {
    pub commands: Vec<RenderCommand>,
}

impl GameState {
    /// Create a new game state
    pub fn new() -> Self {
        Self {
            current_scene: String::new(),
            current_chapter: String::new(),
            scene_args: HashMap::new(),
            background: None,
            background_pos: (0.0, 0.0),
            background_scale: (1.0, 1.0),
            sprites: Vec::new(),
            current_text: None,
            text_history: Vec::new(),
            name_display: None,
            current_choices: Vec::new(),
            choice_result: None,
            bgm_playing: None,
            bgm_volume: 1.0,
            bgm_position: 0.0,
            bgm_loop: true,
            flags: HashMap::new(),
            variables: HashMap::new(),
            seen_scenes: Vec::new(),
            seen_texts: Vec::new(),
            unlocked_cgs: Vec::new(),
            unlocked_movies: Vec::new(),
            unlocked_music: Vec::new(),
            choices_made: HashMap::new(),
            config: GameConfig::default(),
            playtime: 0,
            should_exit: false,
            in_menu: false,
            menu_stack: Vec::new(),
        }
    }

    /// Update game state
    pub fn update(&mut self, vm: &mut crate::vm::VM) {
        // Update playtime
        self.playtime += 16; // ~60 FPS

        // Update text reveal
        if let Some(text) = &mut self.current_text {
            if text.reveal_progress < 1.0 {
                text.reveal_progress += text.speed * 0.016; // 60 FPS
                if text.reveal_progress > 1.0 {
                    text.reveal_progress = 1.0;
                }
            }
        }

        // Update sprite animations
        for sprite in &mut self.sprites {
            if let Some(anim) = &sprite.animation {
                sprite.animation_timer += sprite.animation_speed * 0.016;
                // TODO: Update animation frame based on timer
            }
        }

        // Update BGM position
        if self.bgm_playing.is_some() {
            self.bgm_position += 0.016;
        }

        // Process VM wait states
        match vm.wait_state() {
            crate::script::WaitState::Click => {
                if let Some(text) = &mut self.current_text {
                    text.wait_for_click = true;
                }
            }
            crate::script::WaitState::Time(frames) => {
                // Handled by VM
            }
            crate::script::WaitState::Choice => {
                // Choices are shown, waiting for input
            }
            crate::script::WaitState::Transition => {
                // Transition in progress
            }
            crate::script::WaitState::Movie => {
                // Movie playing
            }
            _ => {}
        }
    }

    /// Prepare render commands for current frame
    pub fn prepare_render_commands(&self) -> RenderCommandBatch {
        let mut batch = RenderCommandBatch::default();

        // Clear screen
        batch.commands.push(RenderCommand::Clear { color: [0.0, 0.0, 0.0, 1.0] });

        // Draw background
        if let Some(bg) = &self.background {
            // TODO: Get background texture
            batch.commands.push(RenderCommand::DrawRect {
                x: self.background_pos.0,
                y: self.background_pos.1,
                width: 1280.0 * self.background_scale.0,
                height: 720.0 * self.background_scale.1,
                color: [1.0, 1.0, 1.0, 1.0],
            });
        }

        // Draw sprites (sorted by layer)
        let mut sorted_sprites = self.sprites.clone();
        sorted_sprites.sort_by_key(|s| s.layer);
        for sprite in sorted_sprites {
            if sprite.visible && sprite.texture_id.is_some() {
                batch.commands.push(RenderCommand::DrawSprite {
                    texture_id: sprite.texture_id.unwrap().0,
                    x: sprite.x,
                    y: sprite.y,
                    width: 100.0, // TODO: Get from texture
                    height: 100.0,
                    rotation: sprite.rotation,
                    scale_x: sprite.scale_x,
                    scale_y: sprite.scale_y,
                    alpha: sprite.alpha,
                    color: sprite.color,
                    src_rect: None,
                });
            }
        }

        // Draw text
        if let Some(text) = &self.current_text {
            let reveal_len = (text.text.len() as f32 * text.reveal_progress) as usize;
            let revealed = &text.text[..reveal_len.min(text.text.len())];

            batch.commands.push(RenderCommand::DrawText {
                text: revealed.to_string(),
                x: 100.0,
                y: 500.0,
                font_size: text.font_size,
                color: text.color,
                font_id: None,
                alignment: crate::render::TextAlignment::Left,
            });

            // Draw name if present
            if let Some(speaker) = &text.speaker {
                batch.commands.push(RenderCommand::DrawText {
                    text: speaker.clone(),
                    x: 100.0,
                    y: 450.0,
                    font_size: text.font_size * 0.8,
                    color: self.config.name_color,
                    font_id: None,
                    alignment: crate::render::TextAlignment::Left,
                });
            }
        }

        // Draw choices
        for (i, choice) in self.current_choices.iter().enumerate() {
            let y = 300.0 + i as f32 * 50.0;
            let color = if choice.selected { [1.0, 1.0, 0.0, 1.0] } else { [1.0, 1.0, 1.0, 1.0] };
            batch.commands.push(RenderCommand::DrawText {
                text: format!("> {}", choice.text),
                x: 150.0,
                y,
                font_size: 24.0,
                color,
                font_id: None,
                alignment: crate::render::TextAlignment::Left,
            });
        }

        batch
    }

    /// Add text to history
    pub fn add_text_to_history(&mut self, entry: TextHistoryEntry) {
        self.text_history.push(entry);
        // Limit history size
        if self.text_history.len() > 1000 {
            self.text_history.remove(0);
        }
    }

    /// Set a flag
    pub fn set_flag(&mut self, name: &str, value: bool) {
        self.flags.insert(name.to_string(), value);
    }

    /// Get a flag
    pub fn get_flag(&self, name: &str) -> bool {
        self.flags.get(name).copied().unwrap_or(false)
    }

    /// Set a variable
    pub fn set_variable(&mut self, name: &str, value: i64) {
        self.variables.insert(name.to_string(), value);
    }

    /// Get a variable
    pub fn get_variable(&self, name: &str) -> i64 {
        self.variables.get(name).copied().unwrap_or(0)
    }

    /// Mark scene as seen
    pub fn mark_scene_seen(&mut self, scene: &str) {
        if !self.seen_scenes.contains(&scene.to_string()) {
            self.seen_scenes.push(scene.to_string());
        }
    }

    /// Check if scene was seen
    pub fn is_scene_seen(&self, scene: &str) -> bool {
        self.seen_scenes.contains(&scene.to_string())
    }

    /// Request exit
    pub fn request_exit(&mut self) {
        self.should_exit = true;
    }

    /// Check if should exit
    pub fn should_exit(&self) -> bool {
        self.should_exit
    }

    /// Add a sprite
    pub fn add_sprite(&mut self, sprite: SpriteState) {
        self.sprites.push(sprite);
    }

    /// Remove a sprite
    pub fn remove_sprite(&mut self, id: u32) {
        self.sprites.retain(|s| s.id != id);
    }

    /// Get sprite by ID
    pub fn get_sprite(&mut self, id: u32) -> Option<&mut SpriteState> {
        self.sprites.iter_mut().find(|s| s.id == id)
    }

    /// Show choices
    pub fn show_choices(&mut self, choices: Vec<Choice>) {
        self.current_choices = choices;
        self.choice_result = None;
    }

    /// Hide choices
    pub fn hide_choices(&mut self) {
        self.current_choices.clear();
    }

    /// Select choice
    pub fn select_choice(&mut self, index: usize) {
        if index < self.current_choices.len() {
            self.choice_result = Some(index);
            self.current_choices[index].selected = true;
        }
    }
}

impl Default for GameState {
    fn default() -> Self {
        Self::new()
    }
}