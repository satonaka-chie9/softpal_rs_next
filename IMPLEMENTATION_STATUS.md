# ACPX Engine (ESCUDE) Port - Implementation Status

Reference install: `廃村少女 ～妖し惑ひの籠の郷～` (read-only). Every format below
was verified against that install, against the native reader in its
`haison.exe`, and — where marked — against the engine's own C sources, which
`haison.bin` ships and which this port now extracts.

## Decoded formats

### 1. `ESC-ARC2` archives - **COMPLETE**

Every archive (`data.bin`, `script.bin`, `ev.bin`, `bg.bin`, `gfx.bin`,
`snd.bin`, `st.bin`, `voc.bin`, `haison.bin`) uses the same container:

```text
offset 0 : "ESC-ARC2"
offset 8 : u32  key-stream seed
offset 12: u32  member count       ^ key
offset 16: u32  name-table length  ^ key
offset 20: count * 12 bytes index, 4 bytes at a time ^ key
then     : name-table length bytes, NUL separated names (plain Shift-JIS)
then     : member payloads
```

Index record = `name offset into the name table`, `payload offset`,
`payload length`. The key stream is seeded with the header word and updated as

```text
state ^= 0x65ac9365
state  = state ^ (((state >> 1) ^ state) >> 3) ^ (((state << 1) ^ state) << 3)
```

per 32-bit word, so the key used for `count` is already the first update of the
seed. This matches `haison.exe` (`0x4ed557`, key update at `0x4ed5ab`) and
GARbro `ArcBIN.cs`. Implemented in `crates/acpx-engine/src/archive.rs`; the
unit test `key_stream_matches_the_native_reader` pins the stream to the real
`script.bin` values (seed `0x3a17fd5e` -> 527 members, 9919 byte name table).

> Historical note: the earlier "keystream / Group A + Group B" theory was
> wrong. There is no stream cipher on script data. `.001` members are text
> pools and `.bin` members are instruction pools, which is what looked like two
> interleaved key groups. `script_crypto.rs` and its tables are deleted.

### 2. Member payloads - **COMPLETE**

Members whose payload starts with `acp\0` are LZW compressed:

```text
offset 0 : "acp\0"
offset 4 : u32 big-endian decompressed length
offset 8 : bit stream, MSB first
```

Tokens are 9 bits wide and the width grows by one per `0x101` token:

| token | meaning |
|-------|---------|
| `0x000..0x0ff` | literal byte |
| `0x100` | end of stream |
| `0x101` | widen token width |
| `0x102` | reset width to 9 and clear the dictionary |
| `0x103..` | back reference: dictionary index `token - 0x103` |

The dictionary stores *output offsets*, not strings: entry `i` starts at
`dict[i]` and is `dict[i+1] - dict[i] + 1` bytes long, so a reference is
decoded by copying already produced output (overlapping copies included).
Implemented in `crates/acpx-engine/src/lzw.rs`. Images (PNG) and audio (OGG)
are stored verbatim, so `acp\0` detection is the only switch needed.

### 3. `@mess:__` text pools - **COMPLETE**

```text
offset 0 : "@mess:__"
offset 8 : u32  number of offset-table words
offset 12: u32  size of the string area
offset 16: u32  offsets relative to `base`
base     : base = 16 + 4 * count, string area
```

Confirmed by `load_script_mess` in the recovered `misc/script.c`, which reads
magic, count, size, the offsets, then `size` bytes of string data. Strings are
Shift-JIS, NUL terminated and **xor 0x55**. The last word of the offset table
is a sentinel the compiler never initialises (arbitrary values in all 242
pools of this install), so offsets past the string area are dropped. The
string area starts with a small binary prefix, so the first offset is not 0.

### 4. `@code:__` instruction pools - **COMPLETE**

```text
offset 0 : "@code:__"
offset 8 : u32  size of the instruction block
offset 12: u32  number of text-table offsets
offset 16: u32  size of the text block
offset 20: u32  number of messages the code references
offset 24: code block, then text_count * u32 offsets, then the text block
```

Confirmed by `load_script_file` in the same file. Each instruction is a `u8`
opcode followed by that opcode's operands, each a little-endian `i32`
(`CODE_TYPE` / `PARAM_TYPE` in `misc/script.inc`); jump operands are byte
offsets into the code block. The 45 opcodes and their operand counts are
transcribed from the native dispatch and arity tables:

```text
1 pop 0            2 pop_n 1          3 pop_ret 0        4 push_int 1
5 push_float 1     6 push_ret 0       7 push_text 1      8 push_mess 1
9 push_gvar 1     10 push_lvar 1     11 store_gvar 1    12 store_lvar 1
13 enter 1        14 leave 0         15 jmp 1           16 jmpz 1
17 call 1         18 ret 0           19 log_or 0        20 log_and 0
21 log_not 0      22 or 0            23 xor 0           24 and 0
25 not 0          26 cmp_eq 0        27 cmp_ne 0        28 cmp_lt 0
29 cmp_le 0       30 cmp_gt 0        31 cmp_ge 0        32 shl 0
33 shr 0          34 add 0           35 sub 0           36 mul 0
37 div 0          38 mod 0           39 neg 0           40 name 1
41 text 1         42 page 0          43 option 2        44 proc 1
45 line 1
```

Decoding is exhaustive: all 245 instruction pools of the install decode
byte-exactly to their declared size (632,977 instructions, no unknown opcode,
every `push_mess`/`push_text` operand in range). Implemented in
`crates/acpx-engine/src/script_pool.rs`.

### 5. ADV interpreter - **COMPLETE**

`crates/acpx-engine/src/script.rs` implements the stack machine of
`misc/script.inc` with the ADV overrides from `adv/adv_script.inc`:

* operand stack of 512 `SCR_VAR`-equivalent values (`Int`, `Float`, `Text`,
  `Mess`). It mirrors the native array-plus-pointer model (`OperandStack`):
  `pop` only moves `sp`, so `leave` can assign `sp = bp` and re-expose slots a
  function body popped past its frame, which the compiler relies on before
  `ret`,
* `enter`/`leave`/`push_lvar`/`store_lvar` frames. Local offsets are added to
  `bp` with the native unsigned wraparound, so negative offsets read the call
  arguments below the frame (`bp-4` is argument 0, `bp-3` the argument count),
* `call`/`ret` over byte-offset return addresses, `jmp`/`jmpz`,
* the full arithmetic/comparison set with the native int/float promotion and
  `strtol`/`strcmp` behaviour for string operands,
* `push_gvar`/`store_gvar` through a global bank (the value stays on the stack,
  as in `adv_inst_store_gvar`),
* `name`/`line`/`text`/`page`/`option`: `text` and `page` park on a click wait
  exactly like `adv_inst_text`/`adv_inst_page` returning false, `ret` with an
  empty stack finishes the script like `adv_inst_ret`.

### 6. Script registry - **COMPLETE**

`db_scripts.bin` (inside `data.bin`) is an `mdb` database:

```text
"mdb\0"
repeated until a zero word:
  u32 sheet size; sheet header (sheet name offset, column count,
    columns of { u16 kind, u16 size, u32 name offset })
  u32 row data size; rows
  u32 text size; text blob (NUL separated Shift-JIS)
```

Strings are offsets into the sheet's own text blob; kinds are `1` int, `2`
float, `3` fixed string, `4` string. Implemented in
`crates/acpx-engine/src/database.rs`, confirmed against the install: the
`スクリプト` sheet holds 281 rows (id 1 = `z_flow_main`, id 14 =
`a_prologue_01_01`), which is exactly the `script_dat[]` array the bytecode
indexes. `ScriptTable::file_for(id)` gives `<file>.bin`, `id_for_file` and
`id_for_name` cover `proc_call` and the script constants.

### 7. Native built-ins - **COMPLETE (87 of 87)**

`crates/acpx-engine/src/native_procs.rs` carries all 87 built-ins in their
`set_proc()` registration order (`adv/adv.c`), which *is* the `proc` operand
encoding. Implemented with the semantics of `adv/proc_sys.inc`, `proc_gfx.inc`,
`proc_snd.inc` and `proc_game.inc`:

| index | built-in | behaviour |
|-------|----------|-----------|
| 0 | `proc_end` | leaves the ADV loop |
| 1 | `proc_call` | pushes `(script << 16) \| pc` and switches script file |
| 2,3 | `proc_argv` / `proc_argc` | frame arguments relative to `bp` |
| 4 | `proc_typeof` | `VT_INT` 0, `VT_FLOAT` 1, `VT_TEXT` 2, `VT_MESS` 3 |
| 5,6 | `proc_int` / `proc_float` | conversions |
| 7 | `proc_abs` | int/float absolute value |
| 8 | `proc_rand` | 0/1/2-argument forms (LCG stand-in, not bit-exact) |
| 9,10 | `proc_min` / `proc_max` | variadic, keeps the winning operand type |
| 11,12 | `proc_rgb` / `proc_rgba` | `0xRRGGBB` / `0xAARRGGBB` |
| 13 | `proc_refer` | indexed argument selection |
| 14 | `proc_credit` | records the ending in `open_credit`, stops BGM/ambient, requests the credit mode and leaves the ADV loop (the script ends) |
| 15,16 | `proc_log_new` / `proc_log_out` | debug-log writers only when `debug_mode & DEBUG_SCRIPT` is set; the frame ends as the native `false` return does |
| 17 | `proc_title` | scene title into `save_temp->title` |
| 18 | `proc_auto_save` | yields the frame; the auto-save slot is not written yet |
| 19-22 | `proc_set_pass` / `is_pass` / `set_flag` / `get_flag` | script bitset and 1024-entry flag bank |
| 23-25 | `proc_event` / `proc_scene` / `proc_open_name` | gallery, scene-replay and speaker unlocks |
| 26,27 | `proc_notice` / `proc_place` | notice text and place banner (timed wait) |
| 28 | `proc_autoplay` | auto-play flag |
| 29-36 | `proc_face` / `cv` / `vt` / `frame` / `text` / `vals` / `clear` / `gap` | text frame state, voice list, reference values, waits |
| 37,38 | `proc_menu` / `proc_wait` | choice park with `select_option` resolution and millisecond wait (`wait 0` = decide key) |
| 39-42 | `proc_lsf_*` | per-image part state table (`lsf_stat[id][part]`, ids < 256) |
| 43-50 | `proc_cg*` | 17 image layers (`ADV_LAYER_MAX`) with `CV_*` parameters, base positions, LSF id, layer flags |
| 51-60 | `proc_path` / `tween` / `trans` / `mot_*` / `quake` / `flash` / `filter` / `effect` / `sync` | keyframe queues (including the `補間アニメ` presets), per-frame `proc_trans` interpolation of live layer parameters, MOT variables, effect timings |
| 62-83 | `proc_bgm*` / `amb*` / `se*` / `voc*` / `bgv*` | channel state: id, loop, volume (0-100), start offset, effects; BGM/ambient/SE ids resolve to their `db_sounds.bin` asset stem, and `voc`/`bgv` ids (`chr * 65536 + sample`) to `<識別子><sample:04>` inside `voc.bin` through the `音声` sheet (`voc_dat[]`) of `db_scripts.bin` (`crates/acpx-engine/src/voices.rs`) |

`ret` now splits packed `(script << 16) | pc` return addresses, so a call into
another script file returns to the right script (`adv_inst_ret`); a zero script
id stays local.

Presentation state lives in `crates/acpx-engine/src/scene.rs` and is written by
the built-ins for the renderer and audio layer to consume: text frame,
BGM/ambient/SE/voice/BGV channels, image layers (id, face, variation, position,
zoom, rotation, alpha, priority, filter, keyframe queue), LSF part states,
gallery/scene/speaker unlocks, auto-play, place banner, notice text, MOT
variables and the particle request.

`proc_set_param` / `proc_get_param` (84, 85) are no-ops because the shipped
build compiles their bodies out; `proc_omake` (86) requests the omake mode.
`proc_movie` (61) requests the opening (argument 0) or movie (argument 2) host
mode and parks on `WaitState::Movie`; `finish_movie_mode` is what a host calls
when its player ends privately, and the headless runner calls it every frame
because it has no player.

## Databases

`data.bin` ships five members; two of them feed the interpreter:

* `db_graphics.bin` (`crates/acpx-engine/src/cg.rs`) - `背景` (92),
  `イベント` (1318), `立ち` (36), `エフェクト` (57). A CG id packs
  `kind = id / 100000`, `index = id % 100000` (0 background, 1 event,
  2 standing, 3 effect); `proc_cg` resolves a name through
  event -> standing -> background, the order `get_cg_incex` uses, and the
  kind selects the `set_adv_cg` path (background/event reset the layers above
  layer 0 and their filters, standing/effect take a `place_priority` slot and
  clear the same character's other slot).
* `db_sounds.bin` (`crates/acpx-engine/src/sounds.rs`) - `ＢＧＭ` (18),
  `環境音` (77), `効果音` (5381) and `エフェクト` (9) are `bgm_dat[]`,
  `amb_dat[]`, `se_dat[]` and `effect_dat[]`. Ids are 1-based row indices
  (row 0 is the empty entry `get_*_index` falls back to); `ID` is the
  case-insensitive lookup name, `ファイル` the asset stem and `音量` the base
  volume. BGM rows also carry `曲順` and `曲名`: `proc_bgm_play` unlocks the
  `曲順` slot, and `GVAR_MUSIC_COL` returns the unlocked percentage of the
  rows that have both, exactly as `get_music_col` of `lithium.c` counts them.
  This is also what drives the `proc_cg` ambient auto-play: with
  `VAR_AUTO_AMB` set, a background named `bg_*` starts the `環境音` entry
  `amb_<rest>` on ambient track 0 and any other image stops it.
* `db_scripts.bin` (`crates/acpx-engine/src/vars.rs`) - `変数` (74 rows) is
  `var_dat[]`, the table `push_gvar` / `store_gvar` index by operand.
  `scope != 0` selects the system bank (`system->var[index]`, `GVAR_MAX` 128)
  and `scope == 0` the scene bank (`save_temp->var[index]`, `LVAR_MAX` 1024).
  Virtual system slots are computed on read (`GVAR_GAME_CLEAR`,
  `GVAR_GALLERY_COL`, `GVAR_SCENE_COL`, `GVAR_MUSIC_COL`, `GVAR_RAND`,
  `GVAR_FILE_ID`; the PC clock slots still read 0), and two scene slots map to
  dedicated fields (`TEXT_FRAME` -> `text.frame`, `GAME_COUNT` ->
  `clear_count`).
  `補間アニメ` (15 rows) is `tween_dat[]` for `proc_tween`: name, duration,
  the six `CV_*` parameters in the `X座標` / `Y座標` / `横倍率` / `縦倍率` /
  `角度` / `不透明度` order, plus the relative/defined bitmasks. Rows with an
  empty name and a non-zero defined mask continue the previous preset, which
  is the native `do { ... } while` walk.

`option` collects `(id, text, target)` where `target` is the byte offset the
native `ADVMENU.pc` carries; a selection returns the id, writes `VAR_SELECT`
and jumps to `target` when it is non-zero (`menu_task` phase 2).

Timing note: waits that the native engine implements as animation tasks
(dissolve, quake, flash, trans, frame open/close, voice position) are modelled
as millisecond waits of the same duration. `proc_se_wait`, `proc_voc_wait`,
`proc_vt`, `proc_mot_get` and `proc_sync` wait one frame instead, because the
tasks they synchronise with do not exist without the audio/render layers.

## Choice menu - **STATE, INPUT AND CPU RENDERING COMPLETE**

`crates/acpx-engine/src/menu.rs` models `adv/menu.inc` without the sprite
layer. `SceneState::menu` holds the entries `set_adv_menu` collected, the
display order (`adv_menu_order`), the cursor / hover / press rows and the fade
clock, and `proc_menu(shuffle)` opens it.

* Geometry is the native frame layout: `1038x78` frames centred on x=640 at
y=192 + row*78, a `934x24` text rect per frame, the +/-100 px alternating
slide-in and the 300 ms fade with a 50 ms stagger per entry
(`MenuState::draw`).
* `ADV_MENU_MAX` (7) is enforced on `option`, matching `set_adv_menu`.
* Keyboard: arrow up/left and down/right walk the cursor over the selectable
entries with wrap-around (`EV_CURSOR`); Enter/NumpadEnter/Space activate the
hovered entry or the one under the cursor (`ev_adv_menu`).
* Mouse/touch: move sets the hover row (`EV_CHECK`) and moves the cursor, down
arms the pressed row (`EV_LB_DOWN`), up on the same frame selects it
(`EV_LB_UP`).
* A selection returns the option id, sets `VAR_SELECT`, records the original
menu index in `menu_record` and closes the menu, as `menu_task` phase 2 does.
* The shuffle uses `rand()` natively, so the port seeds a xorshift generator
from a per-run menu counter; identical runs produce identical orders.

`--headless-menu-keys` drives the open menu one input per frame before the
route pick, and every menu prints the frames the compositor draws:

```bash
cargo run -p acpx-engine -- run "/path/to/game" --headless --auto-advance \
  --headless-frames 20000 \
  --headless-menu-keys "down,down,up,enter,hover:640x231,click:640x309"
```

Output per menu:

```
Menu opened: shadow=0 | row0 orig0 id1 "屋敷が気になる" at (21,153) 1038x78 alpha=0 text=0 enabled=true CURSOR | ...
Menu input 1/6: Move(1) -> ... CURSOR | row1 orig1 id2 "民家を見て回りたい" ...
```

Tokens are `up`, `down`, `left`, `right`, `enter` (also `confirm`),
`hover:XxY` and `click:XxY` in 1280x720 screen coordinates. A menu accepts no
input until its fade has settled (`(rows-1)*50 + 300` ms), which is also when
the settled state is logged. When the list runs out, `--headless-choices` /
the first entry takes over.

### Rendering

`crates/acpx-engine/src/raster.rs` is a CPU compositor for the menu, built on
the same assets the native task loads:

* backdrop `sys\common\sys_shadow.png` (1280x720) faded by `sp_chg_level`;
* frames `sys\adv\menu_frame.png`, which is 1038x234 = three 78px pattern
  rows selected exactly like `sp_pat_y(frame, 0, 0|1|2)`: normal, hover (gold),
  pressed;
* text from the embedded bitmap font `gfx\font\<face>\<row>.png`:
  `face = clamp((size+1)/2, 6, 16) * 2` (`get_emb_font_id`), each sheet is a
  16x6 grid of `width/16` cells, and a cell is a grayscale mask tinted with
  `smooth(..., color_page, ...)`. `put_char`'s indexing is reproduced: kanji
  convert through `sjis_to_jis` to row/cell from 0x21, ASCII uses row 94 and
  half-width kana row 95, with half-width advance `(size+1)/2`. The menu text
  is white with the `mes->edge` black one-pixel outline at 24px, centred on
  each frame.

`Engine::compose_frame()` draws the scene first, then the menu, and
`menu_png` / `--headless-menu-png DIR` encode that surface (`menu_001.png`,
`menu_002.png`, ... on every settled menu and after each scripted input).

### ADV scene

`Engine::composite_scene` draws what `compose_frame` puts under the menu, from
the state the interpreter already keeps:

* **Layers** - `save_temp->cg.layer` in `priority` order (`priority >> 4`
  group, low nibble slot; `place_priority` hands the slots out). Layer 0 holds
  the background, the other slots hold event CGs, standing art and effects;
  empty ids, `alpha == 0` and zero zoom are skipped.
* **Images** - the packed id resolves through `db_graphics.bin` to an
  `LSF` table plus PNG parts in the archive of its kind: `bg.bin` for `CG_BG`,
  `ev.bin` for `CG_EV`, `st.bin` for `CG_ST`, `gfx.bin` for `CG_EFX`. Members
  are looked up by file name because each archive keeps them in numbered
  folders (`0\bg_01_001.png`).
* **`MOT` layer animations** - a CG whose `option` column is not a parts list
  is a `MOT` animation (`sprintf(file, "%s.mot", ci.file)` of `set_adv_cg`, the
  test `init_parts_option` fails). The engine starts one `mot::MotPlayer` per
  layer in `SceneAssets::mots` (`ensure_scene_mot`), reads its bitmaps from the
  archive of the CG kind, applies the layer filter to every bitmap exactly like
  `filter_anime`, and advances it once per frame (`tick_scene_mots`, the
  `anime_task` clock). Drawing is `anime_play_id(prio, x, y, path, id)`:
  `draw_into_transformed` anchors the root at `CV_X` / `CV_Y` and applies the
  layer's separate `zx` / `zy` zoom and its `rot` turn (`anime_scale`,
  `anime_rotate`), with `alpha * 255 / 100` as the level (`anime_opaque`).
  `proc_mot_set` / `proc_mot_get` reach the live sixteen registers
  (`anime_set_var` / `anime_get_var`): the frame copies `scene.cg.mot_vars`
  into the player and the player's `gvar[]` back. Layers are drawn in
  `priority` order with the still images; the frame hash includes each
  animation's clock so a running animation keeps recomposing. Verified on the
  reference install: the prologue fog layer logs
  `scene: layer 8 plays adv_fog.mot (1 patterns, 1 bitmaps)` and
  `adv_direct003.mot` starts its own layers, with no unsupported `MOT` opcode.
  The script opcodes the port used to skip follow `misc/anime.c`:
  * `P_SE` / `P_SE_PLAY` / `P_SE_STOP` and `P_VO_PLAY` / `P_VO_STOP` emit
    `MotEvent`s; `dispatch_mot_event` starts them on the SE bank at
    `FRAME_SE_BASE` (20) + the frame channel (`FRAME_SOUND_TRACKS` 10,
    `SND_FRE_MAX`), resolves the `eff%03d` / operand name through
    `db_sounds.bin` (`play_frame_sound` of `global.c`) and stops them with
    their fade time. Each sprite keeps its `sa->se[8]` slots.
  * `P_FILL` / `P_COPY` / `P_BLEND` draw on the writable page of an `F_BLANK`
    (`WxH` blank) or `F_DIFF` bitmap, which is also the surface its sprites
    draw from; bitmaps without those flags are ignored, as in the native test.
  * `P_TEXT` is queued as a `MotEvent::Text` and drawn by the host on the page
    with the 20 px white bitmap font (`raster::draw_text_on_image`).
  * `P_CALLBACK` runs the installed hook (`MotPlayer::set_callback`) and
    reports `MotEvent::Callback` for the animation id.
  * `P_LOAD_NEW` / `P_LOAD_CHILD` parse the 32-byte animation name and hand it
    to the host as `MotEvent::Load`; the host only logs it, because the engine
    has one player per layer.
  `get_var` also returns operands at or above `R_MAX` unchanged, as the native
  does, so a colour such as `0x80ff0000` reaches `P_FILL` intact.
  Checked by unit tests (`mot::tests`); none of the 59 `MOT`s this title's
  `db_graphics.bin` references uses `P_SE` (`adv_eyeflash.mot` does, but no CG
  names it), so a live frame sound cannot be observed on this install.
* **`LSF` tables** (`crates/acpx-engine/src/lsf.rs`) - 28-byte header (`LSF\0`,
  version 2, part count, canvas size, anchor) and 164-byte part records (PNG
  stem, canvas x/y and right/bottom extents, group, state, alpha). The anchor
  is the point of the canvas that sits on the layer position: a background has
  its centre there (a 1344x784 background lands at -32,-32), a standing image
  its base (`st_籠女` 634x1154 anchors at 330,645).
* **Part states** - one variant per group: `save_temp->lsf_stat[id]` (written
  by `proc_lsf_set`, `proc_lsf_init` and the `@` suffix of `proc_cg`), topped
  up from the sheet `オプション` column (`p<group>:<state>`, e.g. `bg_01`
  `p0:4`). A group whose selected state names no part falls back to its first
  variant, which is what a freshly loaded image shows.
* **Placement** - the layer position is the native absolute `CV_X` / `CV_Y`
  (`proc_cg` with its reset flag seeds them from `save_temp->cg.position`,
  `proc_cg_set` 11/12 add the base position), and the base positions start at
  the `init_save_data` layout: layer 0 centred on the screen, layers 1-3 on the
  bottom edge at a quarter, half and three quarters of the width, the other
  layers centred. Zoom (`CV_ZX` / `CV_ZY`) and alpha (`CV_ALPHA`) are applied;
  queued `proc_path` / `proc_tween` keyframes are consumed by `proc_trans`,
  which builds the per-parameter tracks (`init_trans_key` of `proc_gfx.inc`),
  writes the last key into the live layer parameters and starts the live
  interpolation. `GraphicsState::tick_trans` advances every active track one
  frame at a time (`layer_trans_task` / `progress_trans_key`), writes the
  interpolated `x`/`y`/zoom/rotation/alpha back into the live layer so
  `proc_cg_get` and the renderer see the same values, and drops the track at
  the last key. `proc_trans` yields only the current frame (`false` in the
  native script), not a timed wait. `--headless-layer-trace` prints the
  interpolated parameters of every active transition layer each frame.
  Rotation (`CV_ROT`) is not applied yet.
* **Layer filters** - `proc_filter` stores the native `FLT_*` mode on the
  layer, and `raster::filter_image` applies it to the decoded part pixels
  before drawing (`FLT_MULTIPLY`, `FLT_NEGA`, `FLT_OVERLAY`, `FLT_MONOTONE` and
  the `FLT_BLEND_D*` partial blends). This is what tints the opening haze
  green (`FLT_MULTIPLY | 0xAABBAA`); the blur of `FLT_SHADE` is not modelled.
* **Text window** - the frame defaults to 1 (`init_save_data` sets
  `save_data->frame = 1`), the bottom panel the native game opens on; a script
  selects the full-screen 0 through `proc_frame`. `proc_frame` selects the
  texture: 0 is `sys\adv\text_frame00.png` (1280x720 shading over the picture)
  and 1 is `sys\adv\text_frame01.png` (1380x278 panel, centred horizontally and
  flush with the bottom edge). The window is translucent: `set_frame_level`
  multiplies it by `system->txt_frame_level[adv_cg_type]`, 60 over a background
  and 40 over an event CG. The frame is drawn while `proc_text` leaves the
  window visible. The parked line renders from the embedded bitmap font
  (`gfx\font\<face>\<row>.png`): the body is rasterized once per
  (frame, body, gap) into a cached surface blitted at `adv_text_area(frame)`
  (frame 0: 273,64 816x592; frame 1: 283,573 816x108), with the native first-line
  ruby reserve (`ruby_h = ruby_space = 12`, so glyphs sit 12px below the area
  top and every later line 36px lower), the drop shadow (`0x7f000000` at +2,+2)
  and the one-pixel edge; the speaker label draws at (282,547) plus the same
  12px reserve with the `name_dat` color of `save_temp->text.name`.

* **Click-wait cursor** - `click_cursor_on` / `click_cursor_off` of `text.inc`
  play `mot\adv_keywait.mot` while a message waits for a click and stop it when
  the wait ends (`wait_message_task` case 2 in `TEXT_NORMAL` mode).
  `adv_click_cursor_point` computes the anchor of `print_message`: the right
  edge of the last glyph (`afont[afont_count-1]`) plus the native 22 px gap,
  wrapped to `afont_area.left + 22` one line lower when it passes
  `right - 44`. Its 68x68 sheet (`cx = cy = 34`, the art in the middle) is
  anchored on the middle of the glyph line and drawn additively (`BLT_ADD`, the
  mode of its bitmap), so the black sheet adds nothing. The player advances one
  `FRAME_MS` tick per frame like `anime_task`, and the frame hash includes its
  clock, so the 1 s fade-in / fade-out blink keeps recomposing. The cursor is
  dropped the moment the script leaves the click wait.

Textures are decoded once per image id (`SceneAssets`) and kept across frames;
blitting a background and two or three characters is what the frame time is
now spent on. `--headless-frame-png DIR` writes `frame_0000.png`,
`frame_0300.png`, ... from the same `compose_frame`, so the headless picture
and the window picture can be compared directly.

### Frame pacing

`render_frame_once` hashes the render-relevant scene state (layer placements,
LSF selections, text fields, menu draw) and skips the recompose and the window
copy while that state is unchanged, so a view parked on a click wait costs
microseconds per frame instead of a full recompose. State changes recompose at
most once per change; a standing image is loaded with its parts decoded on
several threads (`decode_png_members`) so a new CG does not stall the frame
that first shows it.

### Window

`crates/acpx-engine/src/window.rs` runs the real window: a winit 0.30 event
loop on the main thread feeds `WindowEvent`s through `InputManager` into the
engine, and `render_frame_once` presents the `raster` surface through
`softbuffer` (the `renderer-software` feature). There is no separate window
compositor, so the menu in a window is pixel-identical to the headless dump.

* `main` builds a Tokio runtime only for the non-window commands; `run_window`
  owns the main thread because winit requires the event loop there. The host
  keeps its own current-thread runtime for the async engine calls.
* Frames are composed at 1280x720 and scaled with nearest sampling when the
  window has another size; `target_fps` paces the redraw loop.
* `RenderBackend` is no longer `Send + Sync`: `softbuffer::Surface` is neither,
  and the renderer stays on the thread that owns the window.
* `--auto-advance` also works in the window: it presses the decide key every
  frame and parks at choice menus so they stay on screen.
* `ACPX_WINDOW_DUMP=/path/frame.png` reads the window contents back from the
  display server every 60 presented frames (`softbuffer::fetch`) and writes
them as a PNG, which shows what the window actually displays. Compositors
without a readback (Wayland) fall back to the composed surface the window was
given.

```bash
cargo build -p acpx-engine --release
./target/release/acpx-engine run "/path/to/game" --auto-advance
ACPX_WINDOW_DUMP=/tmp/frame.png ./target/release/acpx-engine run "/path/to/game" --auto-advance
```

## ADV quick menu bar - **REVEAL, INPUT, STATES, HINTS AND VOLUME COMPLETE**

The strip of icons along the bottom of the native window is the ADV control
bar, not the right-click popup menu (that is `sys/popup.inc`, see **Right-click
popup menu** below). `crates/acpx-engine/src/quick.rs` reproduces
`ctrl_frame_task` of `adv/text.inc`:

* Geometry is `init_adv_text`: the frame is anchored at `(SCREEN_W,
  SCREEN_H)` and each `sp_adv_ctrl[CB_*]` child sits at its native offset, so
the 40x32 icons start at x = 279 (`CB_VOICE`) through 1223 (`CB_PIN`) with
their top edge at y = 687 when fully shown. The 112x32 volume button carries
the 100 px track at x = 334 and the 14x14 knob.
* Reveal is `ctrl_frame_task`: the pointer inside the bottom 45 px arms a
  90-frame counter (`counter = 90`), the counter spends one frame per tick
  after the pointer leaves, `txt_frame_lock` (the pin button) keeps the bar
  out, and the row slides from 20 px below the bottom edge while fading 0 to
  255 over 200 ms (`move_ctrl_frame`). The bar is only shown while a text
  window is open (`save_temp->var[VAR_FRAME_MENU]`, the port's
  `scene.text.visible`).
* Buttons draw from `gfx.bin` `sys\adv\text_ctrl.png`, pattern rows 0..3
  (disabled / normal / hover / pressed, `sp_pat_y`), with `CB_PIN` switching
  to its locked column at x = 640. The volume track is the `838,14` region
  filled to the current percent plus the knob at `944`; the CONFIG screen
  volume and the slider share one master-volume value.
* Hover shows the native help bubble above the button (`updat_adv_hint`): 26 px
  high caps from the `y = 128` strip of the same sheet and the localised help
  string (`db_localize.bin` rows `LT_ADV_REPLAY` = 5 through `LT_ADV_LOCK` =
  22) in the 14 px embedded font.
* Inputs are hit-tested from the last button like `sp_hit(sp_adv_ctrl,
  CB_MAX)`; a press on the bar owns its release even when it ends outside, so
  a button click never advances the ADV click wait. `CB_VOLUME` applies the
  native mapping `clamp(mouse_x - track_left, 0, 100)` on press and drag.
  `CB_PIN` toggles the pin, `CB_CONFIG` opens the CONFIG screen and `CB_HIDE`
  drops the text window; the remaining buttons log that their screens are not
  implemented yet.

```bash
# hold the pointer in the bottom strip and dump the bar (frame_0120.png)
cargo run -p acpx-engine -- run "/path/to/game" --headless --auto-advance \
  --headless-frames 200 --headless-quick --headless-frame-png /tmp/quick
```

`--headless-quick` keeps the pointer at (640,700) so the frame dumps show the
revealed bar. Unit tests pin the 200 ms slide/fade, the 90-frame leave delay,
the text-window gate, pin behaviour, the native button offsets and hit tests,
the volume mapping and the hint localisation rows. The real install run
composes the bar over the parked line and leaves it hidden while the pointer
is outside the strip; the window host was not opened for this change, so the
hover itself was only exercised through `quick_menu_hover`.

## Backlog screen - **OPENING, SCROLLING, BUTTONS AND RENDERING COMPLETE**

The overlay behind the mouse wheel and the control bar's `CB_LOG` button is
`adv/backlog.inc`. `crates/acpx-engine/src/backlog.rs` reproduces
`adv_log_task`, `init_adv_log` and `update_adv_log`:

* Trigger: rolling the wheel up in the ADV scene (`gms.z > 0`) or clicking
  `CB_LOG` both call `Engine::open_backlog()`, which is gated by
  `can_open_backlog()` — the story is on display, a text window is up, and the
  popup, CONFIG screen and choice menu are closed. `init_backlog` ends with
  `stop_voc(-1, 0)`, so opening the screen stops the running voices.
* Layout follows the recovered geometry: records stack from y 43 with a
  `height - 30` pitch, the 24 px font wraps at 816 px on a 48 px pitch, a
  speaker label adds its 26 px row and a portrait reserves 166 px, and the
  stack ends 112 px before `log_height`. The screen opens on the newest
  message (`update_adv_log(log_height - LOG_H)`).
* The backdrop is the captured scene without the text window
  (`disp_flag &= 0xffff0000`), converted by `process_backdrop`: monotone, two
  box-blur passes and the `SOFTLIGHT(255)` tint of the single
  `log_parts.png` pixel, covered by the `log_bg.png` smoke. Portraits come
  from `gfx.bin` `face\log\<name>.png`.
* Input: wheel (one 48 px step per frame while the accumulated delta is
  non-zero), the scroll keys with the native 500 ms / 50 ms repeat, the four
  scroll arrows, the scrollbar (page above/below, thumb drag with hover
  column), BACK, right click, and Escape/Enter/Backspace close. The replay
  button queues the record group's voices (`voc_queue_task`) through
  `poll_replay`; the jump seek and the favorite star report themselves like
  the other screens' missing actions.
* The screen is modal: `adv_log_task` pauses the normal-priority tasks, so the
  engine does not advance the script while it is open, and a menu/backlog
  click never completes the parked ADV click wait.
* Touch (Android): a touch on the record area pans the stack by the finger
  delta (`touch_press` / `touch_move` / `touch_release`); buttons and the
  scrollbar keep the mouse press path. Desktop input never enters the pan
  state, so the native mouse behaviour is untouched.
* Wheel consumption is per frame (`Engine::handle_wheel`, called by the window
  host and the headless loop after their update): winit's X11 backend reports
  one notch as a button press *and* a button release, both as `MouseWheel`, so
  a per-event consumption doubled every notch. Per-frame consumption matches
  the native `gms.z` pump (one notch = one step).

The engine composes the screen in `composite_backlog` with the same four
sheets the native task loads (`log_bg`, `log_line`, `log_parts`, `sys_back`
from `gfx.bin`), the embedded bitmap font for the record text and the
speaker colours from `name_dat[]`.

```bash
# drive the real window input path with synthetic events and dump the screen
cargo run --release -p acpx-engine --example backlog_window_check -- "/path/to/game"
```

The example clicks through the title (NEW GAME), advances a few lines, then
checks: wheel-up opens the screen (and one more notch scrolls 48 px), the BACK
button closes it, the quick menu bar reveals at the bottom strip and its
BACKLOG button reopens it, right-click closes, and the ADV line stays parked
the whole time. Verified on the reference install: opening at the newest
record, one notch = 48 px, both triggers and both close paths, with
`cargo test -p acpx-engine` pinning the layout, the scroll steps, the bar
drag, the touch pan and the button hit tests.

## Right-click popup menu - **OVERLAY, INPUT, ACTIONS AND RENDERING COMPLETE**

Right-clicking (or pressing Escape, the native KEY_CANCEL) in the ADV scene
opens the engine-side menu overlay of `sys/popup.inc`, the screen of the
reference screenshot. `crates/acpx-engine/src/popup.rs` reproduces
`popup_menu_task` and the three event handlers it polls:

* Trigger: `mouse_assign_task` sees `KEY_CANCEL`, checks
  `system->sys_mouse_assign == RMB_MENU` and calls `popup_menu()`. The port's
  `Engine` routes a right press and Escape to `open_popup()`; Escape no longer
  quits the process, the QUIT entry does. The ADV control bar's `CB_MENU`
  button opens the same menu, which is how a touch device (Android) reaches
  it, and `Engine::open_popup_at(x)` is the explicit-coordinate form the
  headless driver uses.
* Geometry is `init_popup_menu`: the frame is the 438x720 column of
  `sys\common\popup_menu.png` (`RC(0,0,438,720)`, hot spot `(272,0)`) at
  `x = clamp(mouse_x, 187, SCREEN_W-141)`, and the eight entries are 197x45
  cells (`RC(438,i*45,197,45)`, hot spot `(98,36)`) at their native offsets
  (-29,133) SAVE through (25,661) BACK. The four state columns are
  `438 + state*197`: 0 disabled, 1 normal, 2 hover (gold), 3 pressed. The
  reference screenshot (pointer at x=800) and the port's dump line up on that
  grid.
* Phases follow the task: 300 ms fade-in with `ease_out_pow`, then the event
  list, then a 300 ms fade-out, then the entry runs. No input is taken while
  the fade is pending, and the popup is modal: every button and key belongs to
  it while it is open, so a click never advances the parked ADV line.
* `ev_popup_menu`: hover highlights the entry under the pointer (disabled
  entries never take it), a press shows the pressed column, a release on the
  entry that was pressed selects it (`is_event_area`), arrows walk the enabled
  entries with wrap-around and Enter activates the highlighted one. BACK, a
  right click and Escape all select BACK, which closes the menu.
* Quick-load strip (`ev_qload` / `ev_qload_spin`): Q.LOAD is only enabled
  while a quick save exists. The strip then shows the selected 154x86 preview
  (a save capture, else the empty box art at `RC(226,292)`), the `"%02d"` save
  number in the `RC(438,436,12,15)` cells, the `%04d/%02d/%02d
  %02d:%02d:%02d` date in the `RC(438,451,7,11)` cells, and - with more than
  one save - the two 65x38 arrows at `RC(503,360)` / `RC(503,398)` whose state
  columns are `503 + state*65`. Left/right keys walk the same rows, and a
  press on the preview counts as Q.LOAD. With no quick save the strip stays
  hidden and Q.LOAD stays dim, exactly like the reference screenshot.
* Actions: CONFIG opens the port's CONFIG screen over the scene, TITLE and
  QUIT raise the native `confirm_id(YN_GO_TITILE)` / `YN_EXIT_GAME` dialog
  (`YES` runs the entry, `NO`/Escape just closes the popup, both answers end
  the task like the native `task->phase = -1`) using the shared
  `config_screen::draw_confirm_dialog`, BACK closes, and SAVE / LOAD / Q.SAVE
  / Q.LOAD report that `sys/file.c` and the native save images are not
  implemented instead of pretending to work.
* Sounds are the native `SNDPLAY` calls: `sys_menu_window` on open,
  `sys_cursor` on hover, `sys_click` on a press (except BACK, which uses
  `sys_no`). This install's `snd.bin` ships no `sys_menu_window` member, so the
  open is silent, which is what the native call does with a missing file; the
  other three resolve through `db_sounds.bin` (`se\sys_cursor.ogg`,
  `se\sys_click.ogg`, `se\sys_no.ogg`).

```bash
# open the menu at x=800, settle the fade, hover and click Q.SAVE, dump every step
cargo run -p acpx-engine -- run "/path/to/game" --headless --auto-advance \
  --headless-frames 320 --popup-png /tmp/popup \
  --popup-steps "wait:150,open:800x400,wait:30,hover:800x230,wait:2,click:800x230,wait:30"
# CONFIG entry (y=476..521) opens the configuration screen
cargo run -p acpx-engine -- run "/path/to/game" --headless --auto-advance \
  --headless-frames 260 --popup-steps "wait:120,open:800x400,wait:30,click:800x500,wait:40"
```

`--popup-steps` accepts `open:XxY`, `hover:XxY`, `press:XxY`,
`release:XxY`, `click:XxY`, `escape`, `up`, `down`, `left`, `right`,
`enter` and `wait:N`, applies one step per frame and prints the state after
each; `--popup-png` writes `popup_NNN.png` from the same `compose_frame` the
window presents. Auto-advance stops pressing the decide key while the menu is
open, and the script VM is paused like the native `task_pause_prio`, so a timed
wait cannot advance behind the overlay.

## Title screen - **LAYOUT, FADE TIMELINE, MENU, RENDERING AND SOUND COMPLETE**

The native title is engine code, not a script: `sys/title.c` (recovered from
`haison.bin`) builds a sprite scene and runs `title_view_task`, `light_task`
and `title_task` over it. `crates/acpx-engine/src/title.rs` reproduces that
scene and `crates/acpx-engine/src/mot.rs` plays its animated backdrop.

* `Engine::start` opens the title (the window and Android entries call it);
  `Engine::start_story` loads the entry script directly and is what the
  headless story diagnostics use.
* Artwork comes from the archives the native build reads: `gfx.bin`
  `sys\title\{logo_shadow,logo_base,logo_mask,logo_text,menu_text,copyright,
  light}.png` and the backdrop through `db_graphics.bin` row lookup
  (`get_bg_index("bg_タイトルa")` -> `bg_title01.mot` in `bg.bin`). The row is
  picked by the hour like `update_bg(0)` does (6-17 `a`, 17 `b`, else `c`);
  the port has no timezone database, so that hour is UTC.
* Geometry is the native sprite setup: logo anchor (656,320) with the shadow
  (cx,cy 108,290), base (90,273), light (90,272) and text (101,256) chained as
  children, copyright at (640,704), and seven menu rows anchored at
  (1256, 246+59i) with `cx = row width`, i.e. right-aligned.
* Fade timeline (`title_view_task`): backdrop zoom 7/6 -> 1 with
  `ease_out_pow` over 500 ms, shadow 500-1000 ms, base and light 1000-1500 ms,
  logo text 1500-2000 ms, menu (`zy` 0 -> 65536) and copyright 2000-2500 ms.
  A key press skips to 2500 ms like `is_push(KEY_DECIDE|KEY_CANCEL)`.
* `light_task`: the 180x544 light page is `logo_mask` multiplied by `light`
  offset by `(-x-110, y+68)` and added over the logo, sweeping y 612 -> -616
  over 6 s, repeated after a 4-6 s pause.
* Menu: `menu_text.png` carries the four 58 px rows of every entry (disabled,
  normal, hover, pressed), so no font rendering is needed. `CONTINUE` and
  `LOAD` start disabled without a save file and `EXTRA` stays disabled until a
  cleared game is recorded (`update_continue`), which the port does not
  persist yet. Hover/press/release hit-testing follows `sp_hit` with only
  enabled rows taking the hover, and a release inside the pressed row selects
  it.
* A chosen entry fades the screen to black over 1 s (`sp_fill` in
  `title_task` case 5) before it runs. `NEW GAME` then loads the entry script;
  `QUIT` exits the process. `CONTINUE`, `LOAD`, `CONFIG`, `EXTRA` and
  `OFFICIAL SITE` report that their screens are not implemented (the site is
  only logged, never opened) instead of pretending to work.
* `mot.rs` implements the container (`MOT_VER_1`/`MOT_VER_2`, bitmap modes,
  packed 26-byte patterns, byte-code script) and the instruction set the title
  script uses: `SET`, arithmetic, `RANDOM`, `LINE`, `KEY` (TCB/Catmull-Rom
  keyframes), `WAIT`, `JWAIT`, `CHILD`/`NEW`, `AWAIT`, `LOOP`, `JUMP`, the
  conditional jumps, `CALL`/`RET`, `CLAMP`/`MIN`/`MAX`, and rotation through
  the quarter-turns of `raster::draw_image_region_rotated`. Sound, fill/copy/
  blend, text, callback and nested-animation load opcodes are implemented as
  requests to the host or as page draws (see **ADV scene**); the title backdrop
  uses none of them.
* Sound follows the native registry rather than a fixed list: `play_bgm("sys_title",
  1, 0, 0)` is looked up in `db_sounds.bin` (`sys_title` -> `bgm44_01`, base
  volume 70), the OGG is read from `snd.bin`, and the same path loads
  `tit_cursor`, `tit_click` and `tit_game_start` for the menu. A hover starts
  the cursor sound, a release starts the decide sound on `NEW GAME`/`CONTINUE`
  and the click sound on the rows that only report themselves. The theme stops
  when the story takes the channel over.
* Not done: the debug/character-switch buttons (`custom_flag`, hidden on a
  fresh install) and the OS pointer shape.

```bash
cargo run -p acpx-engine -- run "/path/to/game" --headless --headless-title \
  --headless-frames 200 --headless-frame-png /tmp/title
```

`--headless-title` composes the title frames on the same wall-clock timeline as
the window (16 ms per frame) and prints the menu state every 60 frames, so the
PNG dumps can be compared with the native screen.

## Config screen - **LAYOUT, ITEMS, TRANSITIONS, SETTINGS PERSISTENCE AND AUDIO COMPLETE**

The native CONFIG screen is engine code (`sys/config.c`): a six-tab page
(`TEXT` / `SYSTEM` / `SOUND` / `CHARACTER` / `SHORT CUT` / `RESET`) with a
300 ms list transition, hover help, slider drag, +/- repeat, two-option
selectors, mute toggles, the read-colour palette, an initialisation selector,
and three confirm dialogs (`YN_DEFAULT` / `YN_GO_TITLE` / `YN_EXIT_GAME`).
`crates/acpx-engine/src/config_screen.rs` reproduces it.

* Assets come from `gfx.bin` (`sys\config\{index,frame_{text,system,sound,
  voice,manual}}.png`, `sys\common\{button,check,radio}.png`,
  `sys\common\notice_frame.png`, `sys\common\confirm_parts.png`) and the
  localised strings from `db_localize.bin` (`TEXT`/`FILE` sheets, id = row).
* Layout uses the native absolute-anchor rule (`parent anchor + child x,y`,
  draw rect `anchor - (cx,cy)`, size = src RC), with the base at (640,360)
  and the list at (0,81). Sliders are driven by `mouse_x - fader_left`
  (0..100).
* Settings persist to `<user_root>/config/acpx-config.toml` (`ConfigSettings`)
  with the native defaults (`init_system_data`) and the reversed
  `read_system_data`/`write_system_data` values. Audio gains apply through
  `AudioEngine::set_channel_volume` (master x group, mute composed).
* Confirm dialogs use `sys_confirm` bits and the `YES`/`NO` buttons from
  `confirm_parts.png`; question text is `LT_CHK_DEFAULT/TITLE/QUIT`.
* `configure.exe` (environment settings) is never launched (host programs are
  forbidden); it is a logged no-op.
* Headless driving: `--headless-config` opens the screen, and
  `--config-steps` accepts `tab:N`, `hover:XxY`, `press:XxY`, `click:XxY`,
  `drag:XxY`, `release:XxY`, `wheel:N` (`wheel:up`/`wheel:down` for one notch),
  `default`, `exit:N`, `left`, `right`, `escape`, `wait`/`wait:N`. `Config:`
  lines report page, hover, item, help, confirm, transition and the full
  settings summary; `Config final:` is printed at the end. `--user-root`
  selects the save location.
* Mouse wheel: the `gms.z != 0` block of `config_task` case 2 is reproduced in
  `ConfigScreen::wheel`. Like the native `fade_num`, which `config_help_task`
  recomputes from the live pointer every frame, the wheel acts on the item the
  pointer rests over (the whole item frame, widgets or not), moves that slider
  by `5 * notches` clamped to 0..=100, is ignored while a confirm dialog is
  open (the modal task suspends the normal-priority screen), and reaches the
  audio gains and the TOML persistence through the same dirty path as a drag.
  The window maps a positive winit scroll y (the wheel rolled away from the
  player, the native `gms.z > 0` direction) to an increase; the port also
  re-runs the hover hit test after a keyboard tab switch so the wheel follows
  the stationary pointer like the native help task does.

Not done: the colour-table magnifier lens, mist particles, and `SND_CANCEL`
(currently `sys_click` is used).

## CLI - **COMPLETE**

`crates/acpx-engine/src/main.rs`: `run`, `list`, `extract`, `disasm`.

```bash
cargo run -p acpx-engine -- list "/path/to/game" script.bin
cargo run -p acpx-engine -- extract "/path/to/game" haison.bin /tmp/haison
cargo run -p acpx-engine -- disasm "/path/to/game" a_prologue_01_01.bin
cargo run -p acpx-engine -- run "/path/to/game" --headless --debug --headless-frames 3
cargo run -p acpx-engine -- run "/path/to/game" --headless --auto-advance --headless-frames 600
cargo run -p acpx-engine -- run "/path/to/game" --headless --auto-advance --headless-choices 2,2,1
```

`--auto-advance` presses the decide key every frame, so a headless run walks
through the messages like a reader and logs each line.

`--headless` starts the entry script (`Engine::start_story`) before stepping,
so it exercises the same script path the window reaches through NEW GAME;
`--headless-title` shows the title instead.

## Verified

* `cargo test -p acpx-engine`: 195 tests (save-image layout: the 3,903,056
  byte struct size, field offsets, crc32 vector, record framing and
  corruption rejection, preview round trip, `SaveTime` wall clock and slot
  names; scene snapshots: the `save_scene_info` / `load_scene_info` round
  trip and the ring riding through the save image; the force-skip seek:
  skipping to a target message, stopping on it, replaying recorded menu
  picks, stopping at a rewound menu, and the wait/page/notice skips; save
  manager: native file names, newest-file scan and quick-save
  order; file screen: native widget geometry, page/spinner navigation, the
  save/load/delete/lock/move dialogs, locked-file protection and
  `get_save_data_message`; plus the earlier key stream vector, LZW tokens,
  text-pool parsing, opcode table, instruction decoding, stack machine,
  jump/call/return, negative local-variable offsets, slot retention across
  `leave`, click waits, arithmetic and comparison semantics, scene state
  clamps, built-in table, CG id decomposition and name lookup, variable and
  tween registry access, sound name lookup, empty-file entries, the music
  gallery count, the menu grid and fade, cursor wrap over disabled entries,
  hover/press/release hit testing, seeded shuffle, `proc_menu` opening the
  menu and `menu_confirm` returning the entry, cursor selection of a later
  entry, the `ADV_MENU_MAX` option cap, the settle time, canvas PNG round
  trip, source-over blending, destination scaling, `put_char` glyph rows and
  advances, font-face clamp, mask tinting, pattern-row selection, frame
  placement and text centring in a composed menu, `MOT` header/bitmap/pattern
  parsing, its script clock (`WAIT`, `CHILD`), `KEY` keyframes, and the title
  menu: enable rules, row hit testing that waits for the unfold, click to
  fade-out to action, keyboard NEW GAME and the cursor/decide sound queue,
  rotated sprite blitting, the sheet-volume scaling of the audio bridge, and
  the popup menu: the clamp of the frame anchor, the entry grid, Q.LOAD's
  quick-save gate, the 300 ms input gate, hover/press/release selection,
  disabled entries, Escape/right-click BACK, keyboard wrap over disabled
  entries, the TITLE/QUIT dialog (YES runs the entry, NO ends the task), the
  quick-load spin wrap and preview click, the state columns of the sheet in a
  drawn frame, the easing curve and the timestamp formatting).
* `run --headless --auto-advance --popup-steps
  "wait:150,open:800x400,wait:30,hover:800x230,wait:2,click:800x230,wait:30"
  --popup-png /tmp/popup` on the real game right-clicks into the prologue and
  composes the reference screen: the `MENU` column of `popup_menu.png` with the
  eight entries on their native offsets, Q.LOAD dim (no quick save), Q.SAVE
  turning gold under the pointer, then the fade-out and `popup: Q.SAVE needs
  sys/file.c ...` for the entry the port cannot run yet. The dumped
  `popup_005.png` / `popup_008.png` match the layout of the native screenshot
  at 1280x720. `click:800x500` opens the CONFIG screen (its `Config:` line is
  printed over the parked scene) and `click:800x545` raises the TITLE dialog,
  whose YES loads the title (`Title: elapsed=3416ms ...`). `escape` selects
  BACK and fades the menu out. The window was not opened for this change, so
  the right-button event path itself was exercised through `handle_input`
  only by inspection, not by a real click.
* `run --headless --headless-title --headless-frames 200
  --headless-frame-png /tmp/title` on the real game composes the title: the
  forest backdrop with drifting additive embers (21-24 live `MOT` sprites per
  frame), the logo chain, the seven menu rows with `CONTINUE`/`LOAD`/`EXTRA`
  dimmed, and the copyright, matching the native screen at 1280x720. The
  dumped frames show the fade order (background only at frame 0, logo at 1 s,
  logo text at 2 s, menu unfolding at 2.1 s, complete at 3.1 s) and the shine
  scrolling across the logo. Navigating the menu itself was checked with the
  unit tests above; the window was not opened for this change.
* `run --features audio-kira --headless --headless-title --auto-advance` on the
  real game initialises the `kira` backend, resolves `sys_title` through
  `db_sounds.bin` and logs `title: playing sys_title at 70%` (the sheet's base
  volume), then takes `NEW GAME` into `z_flow_main.bin`. The story run of the
  same build logs `audio: Ambient Amb_Tree_Wind_night at 100%`, `audio: Bgm
  bgm44_02 at 70%`, `audio: Bgm bgm44_01 at 70%` and `audio: Bgm bgm44_09 at
  70%` as the prologue changes scenes. Nothing was heard: the runs only prove
  the decode, the registry lookup and the volume computation, not that the
  device mixes them.
* `run --headless --headless-config --config-steps ...` on the real game
  opens the CONFIG screen without starting the story and drives it: tab
  switches log `page=` with `transition=true` for 300 ms, hovering a
  non-widget part of an item raises `item=Some(n)` and the localised help
  string, the SOUND faders answer press/drag/release (`sound=[79,80,...]`,
  `[100,...]`), MUTE toggles `mute=1`, and `config: master=... bgm=... se=...`
  logs the applied group gains. The three exit entries open confirm ids 11
  (`RESET`), 12 (`TITLE`) and 13 (`QUIT`), and `exit:3` saves
  `<user_root>/config/acpx-config.toml` (a second run loads `text=64` back).
  `--headless-frame-png` dumps all five pages: the native `CONFIG` header and
  index bar, sample windows with their centred captions, slider rows with
  numeric values, the read-colour palette, the two-button confirm dialog over
  the dimmed screen, the character volume grid, the shortcut key list and the
  `TITLE QUIT BACK` bar all match the layout recovered from `sys/config.c`.
  The screen was not opened in a window.
* The wheel steps of the same harness on the real game change the hovered
  fader by the native 5-point step: `--config-steps
  "tab:3,hover:600x150,wheel:-2,wheel:1,wait:2,exit:3"` logs the BGM row under
  `item=Some(1)` going `sound=[80,...]` -> `wheel:-2` -> `[70,...]` ->
  `wheel:1` -> `[75,...]`, `config: master=100 bgm=75 ...` shows the gain
  reaching the audio bridge, and the saved TOML keeps `sound_volume[0] = 75`.
  On the TEXT page `hover:600x380,wheel:up` moves the auto-speed fader
  `auto=75` -> `80` (`cargo test -p acpx-engine` pins the ±5 step, the clamp,
  the per-group sound mapping, the modal-dialog guard and the
  stationary-pointer tab switch).
* `extract haison.bin` reproduces the engine's own C sources (`acpx.h`,
  `adv/adv.c`, `misc/script.c`, `misc/script.inc`, ...).
* `disasm a_prologue_01_01.bin` prints the real screenplay: `enter`,
  `push_int`, `call` prologues, then `text 0 ; "歩いていると、ふと誰かに呼ば
  れたような気がして立ち止まる。"` and `name 1` speaker selections.
* `run --headless --auto-advance --headless-frames 40000` reads the
  registries (`script registry: 281 entries`, `image registry: 1499 entries`,
  `script registry: 74 variables, 15 presets`, `sound registry: 18 BGM,
  77 ambient, 5381 SE, 9 effects`), starts `z_flow_main.bin` (id 1) and
  plays the prologue into the selected route all the way to the ending:
  19,331 messages and thirteen choice menus (the decide key takes the first
  entry), ending in `c_kagome_07.bin` followed by `proc_credit(1)` in
  `z_flow_main.bin` at frame 57,721, with no script warning, fault or stack
  imbalance. The first line is
  `歩いていると、ふと誰かに呼ばれたような気がして立ち止まる。`; the run
  exits on the credit built-in with `wait=Finished` and `open_credit` bit 1.
  The background ambient auto-play started 1,690 `環境音` loops along the way.
* `run --headless --auto-advance --headless-menu-keys
  "down,down,up,enter,hover:640x231,click:640x309"` exercises the menu input
  path on the real script: the first menu (`屋敷が気になる` / `民家を見て回り
  たい` / `学校に行きたい`) moves the cursor row 0 -> 1 -> 2 -> 1 with the
  arrows, Enter takes `民家を見て回りたい` (id 2) and the route diverges from
  the first-entry run; the second menu then takes `hover:640x231` on row 1 and
  `click:640x309` on row 2 (id 3), after which the same branch continues with
  two-entry menus. 20,000 frames reach `z_flow` script 67 with `wait=None`, no
  warning and no fault.
* `run --headless --headless-menu-png /tmp/menu` on the same route writes the
  composed menu PNGs. The first menu renders the native backdrop, three red
  frames at y=153/231/309 with `屋敷が気になる` / `民家を見て回りたい` /
  `学校に行きたい` in the embedded white bitmap font with a black edge, and
  `hover:640x231` turns the second frame gold. Cursor moves alone leave the
  image unchanged, which matches the native menu: `sp_cursor` only moves the
  OS pointer, it does not restyle a frame.
* Release build in a real X11 window (`--auto-advance`): the window opens at
  1280x720, presents its first frame, and reaches the first choice menu at
  frame ~3700 (`Menu opened in window (3 entries)`). `ACPX_WINDOW_DUMP`
  readback of the window from the display server shows the same backdrop,
  three red frames and the bitmap-font text, so the presented surface is the
  `raster` output.
* Window input: pointer motion arrives as `CursorMoved` events, and a
  Down/Down/Return sequence sent to the window (`XSendEvent`, because XTest
  key events are routed to the Wayland-focused surface in this session) moved
  the cursor and selected the third entry — the script moved from id 20 /
  pc 3066 (`wait=Choice`) to id 24 and then 25 with `wait=None`.
* `run --headless --headless-choices "2,2,..."` picks another entry per menu
  (1-based, shorter lists fall back to the first entry). Selecting the second
  entry everywhere plays 19,898 messages through fourteen menus and reaches
  `proc_credit(2)` (the other ending) at frame 58,865, again with no script
  warning and no unimplemented built-in.
  Before the variable registry was wired, the same harness stopped after 392
  messages at `a_prologue_01_04.bin` (`開かない。`), so the `var_dat` bank
  mapping is what carries the route flags past the prologue.

## Save system - **NATIVE SAVE IMAGES, FILE SCREEN, POPUP ENTRIES AND TITLE ROWS COMPLETE**

`sys\file.c` and the `save_game_data` / `load_game_data` pair of `global.c`
are implemented against the recovered C sources of `haison.bin`.

* **Native save image** (`crates/acpx-engine/src/savefile.rs`) - the exact
  MSVC x86 layout of the `SAVEDATA` struct of `global.h`, pinned at
  `SAVE_IMAGE_SIZE` 3,903,056 bytes by unit tests that also fix the field
  offsets (title at 4, `GFXINFO cg` at 72, `lsf_stat` at 36,976, the log at
  103,232, `SCR_ENV` at 130,444, `scene_info[512]` at 142,920). A file is
  `[SAVEDATA][u32 crc32][154x86 RGB565 preview]`; the reader rejects a wrong
  version or crc exactly like the native `load_game_data` (`-1` missing,
  `-2` corrupted), so saves the port writes load in the native engine and
  vice versa. Fields the port does not model (the scene-replay snapshots,
  the name variables) round-trip as zeros.
* **Checkpoint** (`script.rs`) - the port keeps the native `save_data`
  working copy: `adv_inst_text` refreshes it at every new message (the
  `tinfo.flag == 0` branch) with `pc` at the text instruction (`scr_env->ppc`),
  so a load re-displays the current line; `proc_auto_save` refreshes it with
  the pc *after* the call (native `save_game_state(false)`), raises
  `auto_save_request` and yields the frame; the engine writes
  `save\auto_save_001.dat` once the frame parked. The restore maps the image
  back into the interpreter (`save_state.rs`): pc/sp/bp/ret and the typed
  operand stack (`SCR_VAR`), the flag and variable banks, the passed-script
  bitset, the menu history, the layer/LSF state, the text frame, the scene
  title and the history (bodies re-expanded from the recorded message ids and
  reference values). The system-side registries (`globals`, gallery unlocks,
  read flags) survive a load like the native `SYSTEMDATA` does, and the
  script re-enters through `set_scr_env` (`switch_script`).
* **Save manager** (`crates/acpx-engine/src/save.rs`) - the per-slot registry
  of the native screens: `get_save_path` file names (`save_%03d.dat` /
  `quick_save_%03d.dat` / `auto_save_%03d.dat` under `<user_root>/save`),
  `file_gettime` existence/timestamps, `update_latest_file`,
  `update_quick_latest_file`, the `get_qsave_date` display order (newest
  first, missing slots after), the rotating Q.SAVE target
  (`qsave_order[QSAVE_MAX-1]`: the next free slot, then the oldest) and the
  `swap_data` / `delete_data` file operations.
* **File screen** (`crates/acpx-engine/src/file_screen.rs`) - `sys\file.c`:
  21 pages of ten file tabs (pages 1-20 are the 200 normal saves, page
  21 `QUICK` the ten quick saves), the page spinner, the save/load mode
  switch with the 200 ms crossfade, per-file move / delete / lock buttons
  (`system->file_lock`, persisted in `acpx-config.toml`), the NEW marker on
  the newest file, the move-mode blink frame, the help bubble with the
  `LT_DAT_*` texts, the exit menu (TITLE / QUIT / BACK with their
  `confirm_id` dialogs), the `YN_SAVE_DATA` / `YN_OVERWRITE_DATA` /
  `YN_LOAD_DATA` / `YN_DELETE_DATA` questions, the 600 ms open animation
  (staggered tab slide), the `update_file` tab painting (slot number, day
  counter, date cells, route icon, preview thumbnail and the last message of
  `get_save_data_message`, brackets trimmed like the native), and the
  saved-data notice. The screen is modal: the script stays parked and its
  clicks never advance the story.
* **Popup and title wiring** - popup SAVE / LOAD open the screen in
  `FILE_SAVE` / `FILE_LOAD` mode; Q.SAVE / Q.LOAD raise
  `YN_QSAVE_DATA` / `YN_QLOAD_DATA` first (the confirm dialog now covers
  those questions too) and then write the next quick slot / restore the row
  the strip shows. The quick-load strip reads the real save files: each row
  shows the file's write time and the preview thumbnail decoded from the
  RGB565 block. The title enables CONTINUE / LOAD from the save registry and
  CONTINUE loads `update_latest_file`'s newest save; LOAD opens the screen in
  `FILE_LOAD_ONLY` mode.
* **Play time** - the engine accumulates the story's wall-clock time
  (`getcount(10)` of `save_game_data`) while the ADV runs, stores it in the
  image and continues from a loaded save.
* **Scene snapshots** (`lithium.c save_scene_info` / `load_scene_info`) -
  `proc_call` advances `save_temp->scene_id` and snapshots the working state
  (layers, frame, sound infos, script environment, the first 128 scene
  variables, the scene bitset, the flag bank, the menu cursor) into
  `scene_info[scene_id]`; `init_save_data`'s anchor is recorded when a story
  starts (`crates/acpx-engine/src/script.rs record_scene_snapshot`). The
  ring rides in the save image (`scene_info[512]`), so a loaded save keeps
  the replay history. The snapshots live behind an `Arc`, which keeps the
  per-message checkpoint clone a reference bump.
* **Backlog replay seek** (`log_jump_task` + the ADV control's `log_jump`) -
  the replay button raises the native `YN_LOG_JUMP` dialog
  (`LT_CHK_JUMP_SCENE` over the shared `confirm_parts.png` tree); YES arms
  the jump, the screen closes like the native `adv_log_task` end, and the
  resumed engine restores the record's snapshot (`log[].scene`), re-enters
  the script at the snapshot's pc and fast-forwards to the record's message
  (`log[].mess`).
* **Force-skip seek** (`FS_SEEK_TEXT` / `FS_SEEK_MENU` of `adv/text.inc`) -
  the seek replays text silently (checkpoint and history still refresh, like
  the native `save_game_state(true)` in the skip branch), skips pages,
  waits, notices, places, movies, credits and omake, and auto-answers every
  menu from the recorded history (`proc_menu`'s replay branch, which reads
  `menu_rec[cursor]` and rewrites the slot). The read-skip nuance of
  `FS_SEEK_MENU` (`skip = !is_read_skip() || read_flag`) degrades to
  skip-all because the port keeps no read-flag registry, which matches the
  `txt_skip_text = false` native setting.
* **Prev/next menu** (`CB_PREV_MENU` / `CB_NEXT_MENU` of `text.inc`) - the
  quick-menu buttons rewind to the newest snapshot whose menu cursor predates
  the last pick (`force_skip_id = menu_rec_id - 1`, replaying the menus up to
  it) and fast-forward to the next menu. The history cursor
  (`menu_rec_id`) is a separate counter from the recorded array, exactly like
  the native pair, so a rewound replay reads the picks past the cursor.

```bash
# headless save / load round trip (writes save/save_002.dat at the Nth park)
cargo run -p acpx-engine -- run "/path/to/game" --headless --auto-advance \
  --headless-frames 4000 --headless-save-slot 1 --headless-save-parks 40
cargo run -p acpx-engine -- run "/path/to/game" --headless --auto-advance \
  --load-slot 1 --headless-frames 400
# drive the save/load screen: open SAVE, write slot 1, then LOAD it back
cargo run -p acpx-engine -- run "/path/to/game" --headless --auto-advance \
  --headless-file-screen save --file-steps "wait:80,click:136x223,wait:40,click:520x426,wait:60"
cargo run -p acpx-engine -- run "/path/to/game" --headless --auto-advance \
  --headless-file-screen load --file-steps "wait:80,page:20,wait:20,click:218x328,wait:20"
# replay backlog record N: the YES dialog arms the seek, the story re-runs
# its scene from the snapshot to the record's message (`--headless-save-parks`
# delays the arm so the record window reaches past earlier menus)
cargo run -p acpx-engine -- run "/path/to/game" --headless --auto-advance \
  --headless-frames 12000 --headless-save-parks 900 --headless-backlog-jump 255
```

On the reference install: a save written at
`「――――きひ」` (`a_prologue_01_01` text[39]) restores to
`script 14, offset 3647` and re-displays the same line before continuing; the
written file is exactly 3,929,548 bytes (image + crc + preview); the popup's
quick-load strip lists the quick save with its thumbnail and date; the QUICK
page paints the save with `NO. 201`, the NEW marker, the message line, the
PLAY DATA row and the move / delete / lock buttons; the lock button persists
`file_lock[25] = 1` into the TOML and the CONFIG-free runs reload it.
The save image carries the replay ring: slot 0 is the story anchor
(`z_flow_main`, pc 0) and slot 1 the first `proc_call`
(`a_prologue_01_01`, pc 0, `scene_id` 1), and every history record of that
scene names slot 1 in its `log[].scene`. A loaded save replays its records
through the restored ring; a `--headless-backlog-jump` run logs
`seek: scene snapshot 1 restored, script 14 re-enters at offset 0` and parks
on the record's line.

Not done: the name variables (`name[32][128]`) stay zero — the shipped
engine never fills `name_id_map`, so the `%{…}` text references resolve
through the variable registry only, exactly as the port does; a timezone
database (the save times use the host's local offset via the `time` crate,
which falls back to UTC where the platform has no zone database), and the
favorite-voice star (`ext/voice.c`).

## Remaining work

1. **Choice menus** - state, keyboard/mouse/touch input, the CPU compositor
   (`raster.rs`: backdrop, three frame pattern rows, bitmap-font text with
   edge) and window presentation are implemented. Not done: the fade-out phase
   (`task->phase 3`), the `SND_CURSOR` / `SND_DECIDE` sounds, the OS mouse
   pointer that `sp_cursor` moves. The `proc_menu` force-skip replay path is
   implemented (see **Save system**: the seek answers menus from
   `menu_record`).
2. **Rendering** - backgrounds, event CGs, standing art and the text window are
   composited    (`composite_scene`, `raster::Sprite`); see **ADV scene**. Not
   done: starting nested `MOT` animations
   requested by `P_LOAD_NEW` / `P_LOAD_CHILD` (the host only logs them; see
   **ADV scene** for the wired-in `mot` layers). `render.rs` still has no GPU backend: the
   window uses the CPU surface through `softbuffer`.
3. **Audio** - OGG playback is on by default (`default = ["renderer-software",
   "audio-kira", ...]`, kira with symphonia decoding); `--no-audio` selects the
   silent backend. The title theme and its menu sounds play, and `audio_scene.rs`
   mirrors `scene.bgm`, `scene.amb`, the `scene.se` effect tracks, the `voc`
   voice tracks and the `bgv` backing vocals onto the backend. Effects, voices
   and BGV each own one backend slot per native track, so they mix instead of
   replacing one another, and a repeated one-shot replays (`Channel::play_sequence`).
   Volumes follow the native `volume_fade` rule (script volume scaled by the
   sheet's `音量`, `-1` keeping the track's volume) and the voice/BGV tracks are
   further scaled by the character's `system->snd_voice[group]` volume and mute.
   `fade_time` runs like `volume_fade`: a play ramps in from silence over its
   fade, a stop ramps out over its own fade (0 is immediate, a negative volume
   still disposes), and both are driven on the native millisecond clock. A
   nonzero `begin_time` starts playback at that offset, like `snd_setpos`
   (kira's `start_position`). Every change is logged (`audio: Bgm bgm44_03 at
   70% fade=1000ms begin=0ms`, `audio: Ambient … fade-in complete at 60% after
   1000ms`, `audio: Bgm … fading out over 2000ms from 100%`, `… stopped`), and
   `--headless-script NAME` loads one scene directly so a fade can be checked
   without walking the flow (`--headless-script a_prologue_05_10` logs
   `fade=1000ms` and `fade-in complete at 60% after 1000ms`); headless frames are
   paced while a fade is running so it advances on the wall clock.
   Voice assets come from `voc_dat[]` (see `voices.rs`); the lines' voices are
   started like `talk_message`, from the `proc_cv` list of the displayed text.
   A missing device falls back to the dummy backend instead of failing the run.
   Not done: cross-fades (a new BGM replaces the old one instead of overlapping
   it), panning, the volume fades of `proc_*_vol`, the `system` sound bank, and
   the voice-position waits (`proc_voc_wait` / `proc_vt` still wait one frame). The
   `sys/config.c` volume settings are implemented by the config screen below.
4. **ADV loop details** - the save system is implemented (see **Save system**
   below): `sys\file.c`, the native save images, the popup's SAVE / LOAD /
   Q.SAVE / Q.LOAD entries and the title's CONTINUE / LOAD rows, the
   `scene_info` replay ring with the backlog's seek and the quick menu's
   prev/next-menu replay. The PC date/time slots read the host's local clock
   (`gettime` of `adv_script.inc`, `year*10000 + month*100 + day` and
   `hour*10000 + min*100 + sec`). The backlog's favorite-voice star needs
   `ext/voice.c` and reports itself.
5. **Platforms** - Linux builds and runs. Android has an `android_main` entry
   point (`src/android.rs`, the `android-activity` native-activity backend,
   enabled by the `android` feature) that reads the game root from
   `ACPX_GAME_ROOT` or `game_root.txt` in the app's internal data directory and
   keeps saves/configs there; it cross-compiles to a loadable
   `libacpx_engine.so` with `cargo ndk --platform 28 -t arm64-v8a build -p
   acpx-engine --release`; the API level must be 28 or newer because the audio
   backend links `libaaudio`. The packaging around it now ships with the
   launcher: `platform/scripts/package_android_apk.sh` builds
   `libacpx_engine.so` (with `--features android`) next to `libsena.so`, and the
   shared Gradle app (`platform/android`) declares `android.app.NativeActivity`
   with the `android.app.lib_name=acpx_engine` meta-data, so the SoftPAL
   launcher and the ACPX player live in one APK. The launcher library
   (`GameEngines.java`) classifies an imported folder by its archive markers —
   `data.bin` starting with `ESC-ARC2` is ACPX, `data.pac`/`SYSTEM.INI` is
   SoftPAL — stores the engine with the entry, badges it on the tile, and
   starts the matching player: ACPX writes `game_root.txt` plus a per-game
   `acpx_user_root.txt` (`AcpxLaunchConfig.java`, read by `android.rs`) and
   starts the NativeActivity, SoftPAL keeps the `launch.json` + JNI player
   path. The chain was exercised end-to-end on an API 35 x86_64 emulator
   (`kakehana_test`): importing `/sdcard/Download/HaishionShoujo` (real
   `data.bin`/`script.bin`/`gfx.bin`) badged the tile ACPX while a
   `data.pac`-only folder badged SoftPal; tapping the ACPX tile started
   `android.app.NativeActivity`, `libacpx_engine.so` logged
   `android_main: game root /storage/emulated/0/Download/HaishionShoujo` with
   the per-game `user root .../files/acpx/<id>`, presented the title at
   2340x1080 through winit + softbuffer, and a tap on NEW GAME loaded
   `z_flow_main.bin`, advanced the prologue line and parked on its click wait;
   the SoftPal tile still starts `SenaGameActivity` (clean failure on a bogus
   root, no fatal). Untested on real devices: audio output, touch latency and
   presentation rate.

## Key files

| File | Purpose |
|------|---------|
| `crates/acpx-engine/src/archive.rs` | `ESC-ARC2` reader, key stream, member extraction |
| `crates/acpx-engine/src/lzw.rs` | `acp` LZW decompressor |
| `crates/acpx-engine/src/script_pool.rs` | `@mess:__` / `@code:__` containers, text pool, opcode table, decoder |
| `crates/acpx-engine/src/script.rs` | Program loading, disassembly, ADV interpreter, scene-snapshot ring, force-skip seek |
| `crates/acpx-engine/src/save_state.rs` | `SAVEDATA` <-> interpreter mapping, `save_scene_info` / `load_scene_info` |
| `crates/acpx-engine/src/database.rs` | `mdb` database reader, `script_dat[]` registry |
| `crates/acpx-engine/src/cg.rs` | CG database (`db_graphics.bin` sheets, packed ids, name lookup) |
| `crates/acpx-engine/src/vars.rs` | Variable registry and interpolation presets (`db_scripts.bin`) |
| `crates/acpx-engine/src/sounds.rs` | Sound registry and id-to-file lookup (`db_sounds.bin`) |
| `crates/acpx-engine/src/scene.rs` | Scene state written by the built-ins (text frame, channels, layers, unlocks) |
| `crates/acpx-engine/src/menu.rs` | Choice menu state: frame layout, cursor/hover/press, keyboard/mouse hit testing, fade snapshot |
| `crates/acpx-engine/src/popup.rs` | `sys/popup.inc` right-click menu: frame grid, fade, hover/press/selection, quick-load strip, TITLE/QUIT dialog, entry actions |
| `crates/acpx-engine/src/title.rs` | Title screen: asset loading, fade timeline, logo shine, seven-row menu, title actions, menu sounds |
| `crates/acpx-engine/src/audio_scene.rs` | Adapter that plays the scene's BGM/ambient/effect/voice/BGV channels through the audio backend, one backend slot per native track |
| `crates/acpx-engine/src/voices.rs` | Voice registry (`音声` of `db_scripts.bin`): voice id to `<識別子><sample:04>` in `voc.bin` and the per-character group |
| `crates/acpx-engine/src/mot.rs` | `MOT` container and animation player (sprites, byte-code script, keyframes, additive blits) |
| `crates/acpx-engine/src/lsf.rs` | `LSF` sprite tables: header, 164-byte part records, sheet `オプション` part states |
| `crates/acpx-engine/src/raster.rs` | CPU compositor: menu frames/backdrop, bitmap font, layered sprites, text window, PNG dump |
| `crates/acpx-engine/src/window.rs` | winit window host, input forwarding, softbuffer presentation loop |
| `crates/acpx-engine/src/native_procs.rs` | Built-in name table (operand encoding) |
| `crates/acpx-engine/src/main.rs` | CLI |
| `crates/acpx-engine/src/config_screen.rs` | `sys/config.c` CONFIG screen: tabs, items, sliders, choices, toggles, read colour, confirm dialogs, audio gain |
| `crates/acpx-engine/src/localize.rs` | `db_localize.bin` TEXT/FILE lookup (help/sample text) |
