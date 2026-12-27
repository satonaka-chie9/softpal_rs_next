# Fix for frame-timing busy-spin and silent glyph/archive misses

This change replaces the event loop's `ControlFlow::Wait` plus unconditional `request_redraw()` combination, which busy-spun and blocked the event-loop thread with `thread::sleep`, with a proper frame throttle: `ControlFlow::Poll` while idle, `WaitUntil(next_frame_time)` once the engine is running. It adds a `log::warn!` when a glyph sheet fails to load, so missing bitmap-font assets surface in logs instead of silently producing no text. It adds a case-insensitive, separator-normalized fallback to `Archive::read_named()`, so members are still found when a caller supplies forward slashes or differing case. The `thread::sleep` block is gone from `frame()`.

**Watch for:** the `WaitUntil` throttle now entirely governs frame pacing on the window path; if `about_to_wait` is not called by the platform after some event, frames stall until another event arrives. The archive fallback is a linear scan over every member on each miss, which is fine for a handful of lookups but could add latency if a caller repeatedly probes missing names.

**Verdict**: APPROVED

## High-level view

The throttle is implemented in `about_to_wait`: when the frame budget has elapsed, it requests a redraw and sets `ControlFlow::Poll`; otherwise it sets `ControlFlow::WaitUntil(last_frame + frame_budget)` and lets the OS wake the loop exactly when the next frame is due. Both `run()` and `run_with_android()` set `ControlFlow::Poll` initially, and the engine-not-started guard prevents `set_control_flow` from firing before the window exists. `frame()` no longer sleeps; it just records `last_frame` after rendering.

The glyph-library change is a one-line observability fix: `sheet()` logs a warning with `face` and `row` when a load returns `None`, and the `None` is still cached, so a permanently missing sheet logs once rather than once per frame.

The archive fallback tries the HashMap first (O(1) exact match) and only falls back to a linear scan normalizing case and backslashes when that misses. The map is not mutated, so repeated fallback lookups never become faster, but they also never change archive semantics.

<details>
<summary>Issues (3)</summary>

1. **WaitUntil stall risk on Android** — if the platform's event loop skips `about_to_wait` after certain events, frames could stall until an input event; the fallback path is confirmed absent for that case. Worth a manual smoke test on Android.
2. **Linear-scan fallback cost** — repeated lookups of missing names each scan all entries; a normalized-name cache would make this O(1). Low priority; current call volume appears low.
3. **Glyph `None` cached but no caller-side retry** — a transient archive read failure is cached as a permanent miss; the log now makes this visible but nothing distinguishes transient from permanent.

</details>

<details>
<summary>Details</summary>

### Frame throttle in `about_to_wait`

`about_to_wait` sets `WaitUntil(last_frame + frame_budget)` when time remains, letting the OS wake the loop exactly on the frame deadline; when the budget has elapsed it requests a redraw and sets `ControlFlow::Poll`. Both `run()` and `run_with_android()` set `ControlFlow::Poll` initially (confirmed at lines 236 and 264), and `thread::sleep` is gone from `frame()`.

One behavioral gap worth confirming on-device (likely, not confirmed): on Android, `about_to_wait` firing cadence depends on the platform event loop. If some event path delivers input without subsequently calling `about_to_wait`, the `WaitUntil` deadline set earlier still wakes the loop, so the worst case is a frame arriving slightly late rather than a permanent stall — but this should be verified with a smoke test on the Android build.

### Glyph sheet warning

`GlyphLibrary::sheet()` logs `face` and `row` on `None` exactly once per key, since `None` is cached. The remaining concern (possible): a transient archive I/O failure during engine startup is cached as a permanent miss, so the glyph sheet is never retried for the lifetime of the `GlyphLibrary`. The log now surfaces this but callers have no way to distinguish transient from permanent.

### Archive name fallback

`read_named()` keeps `get_entry()` as the fast path, so exact matches remain a single HashMap lookup. The fallback lowercases the requested name, replaces `\` with `/`, and linearly scans `self.entries` applying the same normalization to each stored name. The `name_to_index` map is not touched, confirmed by reading the function. This makes lookups robust to the two real-world mismatches (Windows backslashes vs. forward slashes, case drift between builds) without changing any stored data. Cost concern (likely, low severity): each miss pays a full scan with two `String` allocations per entry; with ~500 members in `script.bin` and a handful of misses this is microseconds, but if a caller ever uses `read_named` in a per-frame loop with a missing name, it becomes per-frame scan overhead. A normalized lookup map built lazily on first miss would close that.

### Test coverage

The archive tests (key-stream, record decryption, path normalization) still pass per the coder's build output, and none of them exercise the new fallback path. Not tested: a case-insensitive or separator-mismatched lookup actually returning data, and the fallback's behavior on an archive with duplicate normalized names (first match wins by `find` order, which is deterministic but undocumented). The window changes have no test coverage, which is expected for a winit host, but the `WaitUntil` throttle's interaction with `request_redraw` is only verifiable by running the game.

</details>

<details>
<summary>Files changed</summary>

- `crates/acpx-engine/src/window.rs` — `ControlFlow::Poll` initial mode in both `run` entry points, `WaitUntil` throttle in `about_to_wait`, `thread::sleep` removed from `frame()`.
- `crates/acpx-engine/src/raster.rs` — `log::warn!` in `GlyphLibrary::sheet()` on failed sheet load.
- `crates/acpx-engine/src/archive.rs` — case-insensitive/separator-normalized fallback scan in `read_named()`.

Full diff: `git diff` against the base branch in the workspace.

</details>
