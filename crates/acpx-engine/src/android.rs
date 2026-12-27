//! Android entry point for the ACPX engine.
//!
//! Android does not use a `main` function; the OS loads the library and calls
//! `android_main` (provided by the `android-activity` crate's native-activity
//! backend) with an `AndroidApp` handle. This module builds the winit event
//! loop on top of that handle and hands control to the window host.
//!
//! The module is only compiled for `target_os = "android"`; see `lib.rs` for
//! the cfg gate.

use std::path::PathBuf;

pub use winit::platform::android::activity::AndroidApp;

/// Library entry point called by the Android runtime.
///
/// `#[no_mangle]` keeps the symbol name stable so the loader can find it,
/// and the function must stay private: it is the library's entry point, not
/// a public API.
#[no_mangle]
fn android_main(app: AndroidApp) {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let data_dir = app.internal_data_path();
    let game_root = locate_game_root(data_dir.as_deref());
    let mut config = crate::config::EngineConfig::default();
    // The launcher writes `acpx_user_root.txt` alongside `game_root.txt` so
    // every library entry keeps its own saves/config directory; without it the
    // app data directory itself is the user root (the previous behaviour).
    config.user_root = locate_user_root(data_dir.as_deref()).or(data_dir.clone());
    match game_root {
        Some(root) => {
            log::info!("android_main: game root {}", root.display());
            config.game_root = root;
        }
        None => log::error!(
            "android_main: no game root; set ACPX_GAME_ROOT or write the path \
             into game_root.txt in the app's internal data directory"
        ),
    }
    if let Some(user_root) = &config.user_root {
        log::info!("android_main: user root {}", user_root.display());
    }
    crate::window::run_with_android(config, false, app)
        .unwrap_or_else(|e| log::error!("android_main: {e:#}"));
}

/// `ACPX_GAME_ROOT` first, then `game_root.txt` (one line, the directory that
/// holds `data.bin` / `script.bin`), as the app's storage is the only place a
/// packaged install can point at.
fn locate_game_root(data_dir: Option<&std::path::Path>) -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("ACPX_GAME_ROOT") {
        return Some(PathBuf::from(root));
    }
    read_marker_file(data_dir, "game_root.txt")
}

/// Optional per-game data directory from `acpx_user_root.txt`, so two library
/// entries do not share one config/save store.
fn locate_user_root(data_dir: Option<&std::path::Path>) -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("ACPX_USER_ROOT") {
        return Some(PathBuf::from(root));
    }
    read_marker_file(data_dir, "acpx_user_root.txt")
}

fn read_marker_file(data_dir: Option<&std::path::Path>, name: &str) -> Option<PathBuf> {
    let dir = data_dir?;
    let text = std::fs::read_to_string(dir.join(name)).ok()?;
    let path = text.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}
