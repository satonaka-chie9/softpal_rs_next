//! Configuration for ACPX engine

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::collections::HashMap;

/// Engine configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineConfig {
    /// Game root directory
    pub game_root: PathBuf,
    /// User data directory
    pub user_root: Option<PathBuf>,
    /// Window width
    pub width: u32,
    /// Window height
    pub height: u32,
    /// Window title
    pub title: String,
    /// Enable audio
    pub audio_enabled: bool,
    /// Enable debug logging
    pub debug: bool,
    /// Text language
    pub language: String,
    /// Custom font file
    pub font_file: Option<PathBuf>,
    /// Fullscreen mode
    pub fullscreen: bool,
    /// VSync
    pub vsync: bool,
    /// Target FPS
    pub target_fps: u32,
    /// Renderer backend
    pub renderer: RendererBackend,
    /// Audio backend
    pub audio: AudioBackend,
}

/// Renderer backend
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RendererBackend {
    Auto,
    Wgpu,
    Software,
}

/// Audio backend
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioBackend {
    Auto,
    Kira,
    Symphonia,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            game_root: PathBuf::new(),
            user_root: None,
            width: 1280,
            height: 720,
            title: "ACPX Engine".to_string(),
            audio_enabled: true,
            debug: false,
            language: "jp".to_string(),
            font_file: None,
            fullscreen: false,
            vsync: true,
            target_fps: 60,
            renderer: RendererBackend::Auto,
            audio: AudioBackend::Auto,
        }
    }
}

/// Game configuration (user settings)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameConfig {
    // Audio
    pub bgm_volume: f32,
    pub se_volume: f32,
    pub voice_volume: f32,
    pub movie_volume: f32,

    // Text
    pub text_speed: u32,
    pub auto_mode_speed: u32,
    pub skip_unread: bool,
    pub skip_seen: bool,
    pub font_size: u32,
    pub line_spacing: f32,
    pub text_color: [f32; 4],
    pub name_color: [f32; 4],

    // Display
    pub fullscreen: bool,
    pub vsync: bool,
    pub window_width: u32,
    pub window_height: u32,
    pub language: String,

    // Input
    pub mouse_wheel_speed: f32,
    pub click_to_advance: bool,
    pub right_click_menu: bool,

    // Features
    pub auto_save: bool,
    pub skip_transitions: bool,
    pub show_fps: bool,
}

impl Default for GameConfig {
    fn default() -> Self {
        Self {
            bgm_volume: 0.8,
            se_volume: 1.0,
            voice_volume: 1.0,
            movie_volume: 1.0,
            text_speed: 50,
            auto_mode_speed: 50,
            skip_unread: false,
            skip_seen: true,
            font_size: 24,
            line_spacing: 1.5,
            text_color: [1.0, 1.0, 1.0, 1.0],
            name_color: [1.0, 1.0, 0.0, 1.0],
            fullscreen: false,
            vsync: true,
            window_width: 1280,
            window_height: 720,
            language: "jp".to_string(),
            mouse_wheel_speed: 1.0,
            click_to_advance: true,
            right_click_menu: true,
            auto_save: true,
            skip_transitions: false,
            show_fps: false,
        }
    }
}

/// Configuration manager
pub struct ConfigManager {
    engine_config: EngineConfig,
    game_config: GameConfig,
    config_path: PathBuf,
}

impl ConfigManager {
    /// Create a new config manager
    pub fn new(engine_config: EngineConfig) -> Result<Self> {
        let config_dir = if let Some(user_root) = &engine_config.user_root {
            user_root.join("config")
        } else {
            dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("acpx-engine")
        };

        std::fs::create_dir_all(&config_dir)?;
        let config_path = config_dir.join("config.toml");

        let game_config = if config_path.exists() {
            let data = std::fs::read_to_string(&config_path)?;
            toml::from_str(&data).unwrap_or_default()
        } else {
            GameConfig::default()
        };

        Ok(Self {
            engine_config,
            game_config,
            config_path,
        })
    }

    /// Get engine config
    pub fn engine_config(&self) -> &EngineConfig {
        &self.engine_config
    }

    /// Get mutable engine config
    pub fn engine_config_mut(&mut self) -> &mut EngineConfig {
        &mut self.engine_config
    }

    /// Get game config
    pub fn game_config(&self) -> &GameConfig {
        &self.game_config
    }

    /// Get mutable game config
    pub fn game_config_mut(&mut self) -> &mut GameConfig {
        &mut self.game_config
    }

    /// Save game config
    pub fn save(&self) -> Result<()> {
        let data = toml::to_string_pretty(&self.game_config)?;
        std::fs::write(&self.config_path, data)?;
        Ok(())
    }

    /// Reset game config to defaults
    pub fn reset(&mut self) {
        self.game_config = GameConfig::default();
    }

    /// Apply game config to engine config
    pub fn apply_to_engine(&mut self) {
        self.engine_config.fullscreen = self.game_config.fullscreen;
        self.engine_config.vsync = self.game_config.vsync;
        self.engine_config.width = self.game_config.window_width;
        self.engine_config.height = self.game_config.window_height;
        self.engine_config.language = self.game_config.language.clone();
    }
}