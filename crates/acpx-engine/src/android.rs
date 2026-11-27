//! Android entry point for the ACPX engine.
//!
//! Android does not use a `main` function; the OS loads the library and calls
//! `android_main` (provided by the `android-activity` crate's native-activity
//! backend) with an `AndroidApp` handle. This module builds the winit event
//! loop on top of that handle and hands control to the window host.
//!
//! The module is only compiled for `target_os = "android"`; see `lib.rs` for
//! the cfg gate.

pub use winit::platform::android::activity::AndroidApp;

/// Library entry point called by the Android runtime.
///
/// `#[no_mangle]` keeps the symbol name stable so the loader can find it,
/// and the function must stay private: it is the library's entry point, not
/// a public API.
#[no_mangle]
fn android_main(app: AndroidApp) {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let config = crate::config::EngineConfig::default();
    crate::window::run_with_android(config, false, app)
        .unwrap_or_else(|e| log::error!("android_main: {e:#}"));
}
