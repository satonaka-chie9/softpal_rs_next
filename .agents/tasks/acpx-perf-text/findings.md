# ACPX Engine Bug Investigation Findings

> **CORRECTION (2026-11-27):** This investigation was written against code that
> did not match the working tree. In the actual sources, `composite_scene`
> never drew the message body or the speaker label (`render_adv_text` /
> `draw_adv_name` existed but had no caller), and `window.rs` already used
> `ControlFlow::WaitUntil` with no `thread::sleep`. Both bugs are fixed now:
> text rendering is wired in `composite_scene` with a per-message surface
> cache and a persistent `GlyphLibrary`, and the frame loop skips the
> recompose/present while the hashed scene state is unchanged (parked frames
> measure ~0 CPU). The analysis below is kept only as history.

## Summary

**Bug 1 (テキストが表示されない): FALSE ALARM — the text rendering code is fully present and correct.**
The code path in `src/lib.rs` `composite_scene()` correctly calls `raster::render_adv_text()`, caches
the result in `scene_assets.text_layer`, and blits it via `canvas.draw_image()`. It also calls
`raster::draw_adv_name()` for the speaker label. The text *will* appear when the font sheets in
`gfx.bin` are found. The likely real cause of invisible text is a **font path lookup failure at runtime**
(the `load` closure silently returns `None` when the archive member is missing), which causes every glyph
draw call to be silently skipped, leaving a transparent text layer. See detail below.

**Bug 2 (ラグ): The event loop runs in a busy-spin due to `ControlFlow::Wait` + unconditional
`request_redraw()` in `about_to_wait`, plus a `thread::sleep` that blocks the event-loop thread rather
than using `ControlFlow::WaitUntil`. Combined they cause one full frame of CPU burn on the main thread
every loop iteration, starving the OS scheduler and making the window feel extremely sluggish.**

---

## Bug 1 Detail — テキストが表示されない

### Code path confirmed present (`src/lib.rs`, `composite_scene`, lines ~350–420)

```
if text.visible {
    // 1. draw text window frame backdrop + panel
    raster::composite_text_frame(canvas, text.frame, backdrop, panel, 255);

    // 2. render message body into a cached surface
    if stale {
        raster::render_adv_text(text.frame, &text.body, (text.dx,text.dy),
                                 &mut self.scene_assets.glyphs, &mut load);
    }
    canvas.draw_image(&layer, area, 255);   // <-- blits text surface

    // 3. draw speaker label
    if text.frame > 0 {
        raster::draw_adv_name(canvas, &name, rgb, &mut self.scene_assets.glyphs, &mut load);
    }
}
```

All three functions exist and are called. `raster::render_adv_text` and `raster::draw_adv_name` both
call `GlyphLibrary::draw_text()` which calls `GlyphLibrary::sheet()` → the `load` closure.

### Where glyphs silently fail

The `load` closure in `lib.rs` is:

```rust
let name = format!("font\\{face:02}\\{row:02}.png");
script_vm.read_archive_member("gfx.bin", &name)
```

This calls `ArchiveManager::get_file` → `Archive::read_named` → `Archive::get_entry(name)`.
`get_entry` does a **plain HashMap lookup** — the key must match the stored name exactly, including
separator characters.

The archive stores names with Windows-style backslashes (e.g., `font\24\00.png`).
The format string produces `font\24\00.png` — this matches. So path separators are **not** the problem.

The real failure mode is: if `gfx.bin` does **not contain** the font sheets at the expected paths
(`font\24\00.png` through `font\24\05.png` for size 24), `sheet()` returns `None`, `draw_text` silently
skips every glyph, and the rendered canvas remains fully transparent. `GlyphLibrary` caches the `None`
result so subsequent frames also skip. **No error is logged** — the failure is invisible.

### Diagnosis steps to confirm

1. Run with `RUST_LOG=debug cargo run -p acpx-engine -- run <path>` and check for lines like:
   `cannot read font\24\00.png from gfx.bin` or look for absence of any font-related log.
2. List `gfx.bin` contents: add a temporary diagnostic or use the existing `--headless-menu-png` path
   to see what `ArchiveManager` loaded.
3. The font face for `ADV_TEXT_SIZE = 24` is `font_face(24) = ((24+1)/2).clamp(6,16)*2 = 12*2 = 24`,
   so the archive must have `font\24\00.png` through `font\24\05.png` (96 JIS rows / 16 = 6 sheets).

### Secondary text display issue

`composite_text_frame` in `raster.rs` (called at line ~354 of `lib.rs`) draws the semi-transparent
backdrop and the panel texture. If those assets are missing or if `text.frame` has an unexpected value,
the frame window itself won't appear. `text.frame` is set by `proc_frame` (`VAR_TEXT_FRAME` in
`vars.rs`); default is `1` (bottom panel mode). Missing `sys\adv\text_frame00.png` or
`sys\adv\text_frame01.png` from `gfx.bin` causes the frame to be invisible but doesn't prevent text —
however the user might not notice text drawn over a black background if the text color blends in.

### Recommended fix

Add a warning log when the glyph sheet load fails so it becomes visible:

**`src/raster.rs` → `GlyphLibrary::sheet()`:**
```rust
let entry = self.sheets.entry((face, row)).or_insert_with(|| {
    let result = load(face, row).and_then(|data| Image::from_png(&data).ok());
    if result.is_none() {
        log::warn!("glyph sheet missing: face={face} row={row}");
    }
    result
});
```

If font sheets are confirmed absent from the archive, the archive member lookup needs a
case-insensitive fallback. Add to `ArchiveManager::get_file` or `Archive::read_named`:

```rust
pub fn read_named(&mut self, name: &str) -> Result<Option<Vec<u8>>> {
    // 1. Exact match first (fast path)
    let entry = match self.get_entry(name).cloned() {
        Some(e) => e,
        None => {
            // 2. Case-insensitive / separator-normalized fallback
            let lower = name.to_ascii_lowercase().replace('\\', "/");
            match self.entries.iter().find(|e| {
                e.name.to_ascii_lowercase().replace('\\', "/") == lower
            }).cloned() {
                Some(e) => e,
                None => return Ok(None),
            }
        }
    };
    self.read_entry(&entry).map(Some)
}
```

---

## Bug 2 Detail — ラグ（フレームレートが遅い）

### Root cause: busy-spin event loop + blocking sleep on the event-loop thread

**Location: `src/window.rs`**

#### Problem A — `ControlFlow::Wait` + `about_to_wait` = busy loop

```rust
// window.rs line 223
event_loop.set_control_flow(ControlFlow::Wait);

// about_to_wait (line 209)
fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
    if let Some(window) = &self.window {
        window.request_redraw();  // unconditional every iteration
    }
}
```

`ControlFlow::Wait` tells winit to sleep until the next OS event **or** `request_redraw`. Because
`about_to_wait` unconditionally calls `request_redraw()`, winit never sleeps — it fires
`RedrawRequested` → processes it → calls `about_to_wait` → `request_redraw` again, in a tight loop.
This burns 100% of one CPU core on the event-loop thread just to deliver frames.

#### Problem B — `thread::sleep` on the event-loop thread

```rust
// window.rs frame() line 150-155
let elapsed = self.last_frame.elapsed();
if elapsed < self.frame_budget {
    std::thread::sleep(self.frame_budget - elapsed);
}
```

`thread::sleep` on the winit event-loop thread blocks the entire event loop, not just the frame
budget. This means:
- Input events (keyboard, mouse) queue up and are delivered in a burst after the sleep.
- The OS may not wake the thread at exactly `frame_budget`; oversleeping is common on Linux desktop.
- Combined with Problem A's busy redraw requests, the thread alternates between spinning (during
  `about_to_wait` → `RedrawRequested` delivery) and sleeping (during `frame()`), giving inconsistent
  frame pacing.

#### Problem C — `ControlFlow::Wait` doesn't use the compositor's sleep

The correct winit pattern for a game loop is:

```
set_control_flow(ControlFlow::Poll)   // fire about_to_wait immediately every iteration
```
and throttle in `about_to_wait` using `ControlFlow::WaitUntil(next_frame_time)` after a frame,
or simply use `Poll` and sleep in `about_to_wait` before calling `request_redraw`.

#### No per-frame archive reads (caching confirmed correct)

`SceneAssets` caches:
- `sprites: HashMap<i32, Option<Arc<Sprite>>>` — sprites load once per image id
- `frames: [Option<Arc<Image>>; 2]` — text window textures load once
- `text_layer: Option<(AdvTextKey, Arc<Image>)>` — message surface rebuilt only when body/frame/offset changes

PNG decoding does **not** happen every frame once assets are cached. This is working correctly.

#### VM instruction loop is bounded correctly

`ScriptVM::update()` runs at most `MAX_STEPS_PER_FRAME = 2000` instructions per script switch, with
up to `MAX_SWITCHES_PER_FRAME = 32` switches. For a parked message (`WaitState::Message`), the
interpreter returns `RunOutcome::Idle` on the first iteration and returns immediately — the VM update
is essentially free when parked.

#### Audio engine is not a source of lag

`KiraBackend::update()` does nothing but hold the manager alive (Kira's audio thread is separate).
`AudioEngine::new()` creates one `AudioManager` once at startup — not per frame.

### Recommended fix

**`src/window.rs`:**

Replace `ControlFlow::Wait` with `ControlFlow::Poll`, and move throttling into `about_to_wait` using
`ControlFlow::WaitUntil` so the event loop thread sleeps correctly between frames:

```rust
// In run()
event_loop.set_control_flow(ControlFlow::Poll);

// In about_to_wait()
fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
    let next = self.last_frame + self.frame_budget;
    let now = Instant::now();
    if now < next {
        event_loop.set_control_flow(ControlFlow::WaitUntil(next));
    } else {
        event_loop.set_control_flow(ControlFlow::Poll);
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}
```

Remove the `thread::sleep` in `frame()`. This gives the OS scheduler proper wake-up hints and allows
input events to be processed between frames without latency spikes.

---

## Summary of Fixes

| Bug | File | Change |
|-----|------|--------|
| テキスト不可視 | `src/raster.rs` | Add `log::warn!` in `GlyphLibrary::sheet()` when font load fails |
| テキスト不可視 | `src/archive.rs` | Add case-insensitive + separator-normalized fallback in `Archive::read_named()` |
| ラグ | `src/window.rs` | Switch `ControlFlow::Wait` → `Poll`; move throttle to `about_to_wait` using `WaitUntil`; remove `thread::sleep` from `frame()` |

The text fix is defensive — if the font sheets are present and correctly named, text already works.
Run with `RUST_LOG=debug` first to confirm whether font sheets are being found before patching the
archive lookup.
