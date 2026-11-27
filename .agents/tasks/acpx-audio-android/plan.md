# Implementation Plan: ACPX Engine — Kira Audio + Android Build

## Context

- **Crate**: `crates/acpx-engine` (binary + lib, `acpx-engine`)
- **Build command**: `cargo check -p acpx-engine --features audio-kira`
- **Test command**: `cargo test -p acpx-engine` (currently 0 unit tests; compilation success is the check)
- **Workspace Cargo.toml**: kira is already declared as `{ path = "vendor/kira", version = "=0.12.1", features = [...] }`
- **Key constraint**: `vendor/kira` is excluded from the workspace (`exclude = ["vendor/kira"]`), so kira is a path dep, not a workspace member. The features `ogg`, `vorbis`, `mp3`, `flac`, `wav`, `pcm` are already enabled in the workspace dep, which all pull in `symphonia`, enabling `StaticSoundData::from_cursor`.

## FEAT-001: Replace dummy kira types with real kira 0.12.1 API

### What to do

Rewrite the `kira_backend` module in `src/audio.rs`. Delete the inner dummy struct definitions (`AudioManager`, `AudioManagerSettings`, etc.) and replace them with real kira imports and correct API calls. The existing `AudioBackend` trait and `AudioEngine` wrapper stay unchanged.

**Root cause of current compile error**: `manager.add_sub_track(...)` is called on a local dummy struct that defined `add_sub_track` as an *associated function* (no `self`), not a method. The real `kira::AudioManager` does have `&mut self`.

**Key API facts discovered from vendor source**:
- `AudioManager::<DefaultBackend>::new(AudioManagerSettings::default())` — returns `Result<AudioManager, B::Error>` where `B::Error` is `cpal::BuildStreamError` on desktop.
- `manager.add_sub_track(TrackBuilder::new())` — returns `Result<TrackHandle, ResourceLimitReached>`.
- `StaticSoundData::from_cursor(std::io::Cursor::new(data.to_vec()))` — returns `Result<StaticSoundData, FromFileError>`. No settings argument; settings are set via builder methods on the returned data or on its `settings` field.
- Looping: `sound_data.loop_region(0.0..)` — sets `settings.loop_region = Some(Region { start: 0.0, end: EndPosition::EndOfAudio })`.
- `track_handle.play(sound_data)` — returns `Result<StaticSoundHandle, PlaySoundError<()>>`.
- `sound_handle.stop(Tween::default())` — fades out instantly and stops.
- `track_handle.set_volume(decibels_value, Tween::default())` — `volume: f32` (0.0–1.0) must be converted: `Decibels(20.0 * volume.max(1e-6).log10())` or use `Decibels::IDENTITY` for 1.0 / `Decibels::SILENCE` for 0.0.
- `track_handle.pause(Tween::default())` / `track_handle.resume(Tween::default())` — pause/resume the entire track.
- `sound_handle.state()` returns `PlaybackState` (use `PlaybackState::Playing` for `is_playing`).

**Design decision**: Keep the per-channel `TrackHandle` stored in the map. Store active `StaticSoundHandle` values per channel in a second `HashMap<AudioChannel, StaticSoundHandle>`. On `play`, stop any existing handle on that channel first, then play the new one. `is_playing` checks `sound_handle.state() != PlaybackState::Stopped && sound_handle.state() != PlaybackState::Paused`. Volume is stored as `f32` amplitude and converted to `Decibels` on each kira call: `Decibels(20.0 * amplitude.max(1e-7_f32).log10())`.

### Files

- `crates/acpx-engine/src/audio.rs` — rewrite `kira_backend` module only; leave `AudioBackend` trait, `DummyAudioBackend`, `SymphoniaBackend` and `AudioEngine` wrapper untouched.
- `crates/acpx-engine/Cargo.toml` — remove the stale `ndk`, `ndk-glue` and `android-activity = "0.4"` dependencies and the `android` feature that references them (the Android entry point is handled separately in FEAT-002 and does not use these crates with winit 0.30).

### Verify

```
cargo check -p acpx-engine --features audio-kira
```
Expected: zero errors, only pre-existing warnings.

---

## FEAT-002: Android build support with android-activity 0.6

### What to do

Add a new binary entry point `src/bin/acpx_android.rs` that serves as the `android_main` function. Wire it into `Cargo.toml` as a `[[bin]]` with `crate-type = ["cdylib"]` only on Android.

**Design decision**: Follow the same pattern as winit's own examples and the existing `pal-vm` Android host. The `android_main` function receives `AndroidApp`, passes it to `EventLoopBuilder::with_android_app()`, and delegates to the existing `run_window()`. On Android, `clap` parsing is skipped — config comes from a JSON file in the app's internal storage (matching the `pal-vm` approach) or hardcoded defaults.

**Exact winit 0.30 Android API** (from `winit-0.30.13/src/platform/android.rs`):
```rust
use winit::platform::android::EventLoopBuilderExtAndroid;
// In android_main:
let event_loop = EventLoop::builder().with_android_app(app).build()?;
```
The `AndroidApp` type is re-exported at `winit::platform::android::activity::AndroidApp`, so the binary only needs `winit` as a dep — no direct `android-activity` dep is needed.

**What to add to Cargo.toml**:
- Remove old `ndk = "0.7"`, `ndk-glue = "0.7"`, `android-activity = "0.4"` and the `android` feature (done in FEAT-001 cleanup).
- Add `android-activity = { workspace = false, version = "0.6", features = ["native-activity"], optional = true }` or just rely on winit's re-export.
- Add a `[[bin]]` entry that is cfg-gated to `target_os = "android"`:
  ```toml
  [[bin]]
  name = "acpx-android"
  path = "src/bin/acpx_android.rs"
  required-features = ["android-entry"]
  ```
- Add `android-entry` feature: `android-entry = ["android-activity"]`.
- **Simpler alternative** (chosen): a single `lib` section with `crate-type = ["cdylib"]` gated to Android, plus the `android_main` function inside `src/main.rs` behind `#[cfg(target_os = "android")]`. This avoids a separate binary and keeps the entry point in one file.

**Actual plan**: Add an `android_main` free function to `src/main.rs` behind `#[cfg(target_os = "android")]`. The function signature is `#[no_mangle] fn android_main(app: winit::platform::android::activity::AndroidApp)`. Add a `[lib]` section to `Cargo.toml` with `crate-type = ["cdylib"]` only when building for Android — cargo doesn't support conditional crate-type natively, so instead add a `src/lib_android.rs` shim that is included via a `[[bin]]` with `required-features`. **Revised simpler approach**: add `android-activity = { version = "0.6", features = ["native-activity"], optional = true }` as a workspace-level dep, enable it via a new `android` feature in acpx-engine that replaces the old one, and add `src/bin/acpx_android.rs` with `crate-type = ["cdylib"]` declared in the bin's own manifest or via a build script. Since cargo does not support per-bin `crate-type` yet cleanly, **the standard approach** is a separate `lib` section. For this crate that is already a binary, the cleanest solution matching winit examples is:

1. Add `[lib]` with `crate-type = ["cdylib"]` to `Cargo.toml`. This makes the crate also build as a `.so` on Android.
2. `src/lib.rs` already exists and exports the engine. The `android_main` entry point goes in a new `src/android.rs` module, included from `src/lib.rs` under `#[cfg(target_os = "android")]`.
3. The `android_main` function initializes `env_logger`/`android_logger`, reads game root from app internal storage, builds an `EngineConfig`, then calls `run_window(config, false)` after setting up the event loop with `with_android_app`.

### Files

- `crates/acpx-engine/Cargo.toml` — add `android-activity = { version = "0.6", features = ["native-activity"], optional = true }` dep; replace old `android` feature with `android = ["android-activity"]`; add `[lib]` section with `crate-type = ["cdylib", "rlib"]` (rlib keeps the existing binary working).
- `crates/acpx-engine/src/android.rs` — new file with `#[no_mangle] fn android_main(app: AndroidApp)`.
- `crates/acpx-engine/src/lib.rs` — add `#[cfg(all(target_os = "android", feature = "android"))] pub mod android;`.

### Verify

On host (Linux x86_64), the `android` feature can be compile-checked without an Android target by guarding the entry point with `#[cfg(target_os = "android")]`:

```
cargo check -p acpx-engine --features android
```

This should succeed on the host because `android_main` is excluded by `#[cfg(target_os = "android")]`. The `android-activity` dependency itself compiles on non-Android hosts.

For a true Android cross-compile check (requires `aarch64-linux-android` toolchain + NDK):
```
cargo check -p acpx-engine --target aarch64-linux-android --features android
```

---

## Ordering

1. **FEAT-001 first**: fixes the compile error under `--features audio-kira` and cleans up the stale `ndk`/`ndk-glue` deps. FEAT-002 depends on the cleaned-up `Cargo.toml` from FEAT-001.
2. **FEAT-002 second**: adds the `android` feature with correct `android-activity 0.6` dep and the `android_main` entry point.
