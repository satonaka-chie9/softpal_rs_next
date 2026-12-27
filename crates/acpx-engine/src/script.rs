//! Script handling for the ACPX engine.
//!
//! `script.bin` members are decoded by [`crate::script_pool`]; this module
//! loads them, pairs a `*.bin` instruction pool with the `*.001` text pool of
//! the same scene and executes the ADV bytecode.
//!
//! Instruction semantics follow the engine's own sources, recovered from
//! `haison.bin`: `misc/script.inc` (core machine) and `adv/adv_script.inc`
//! (ADV overrides for stack access, globals, return, text and menus).

use anyhow::Result;
use std::collections::{HashMap, HashSet};

use crate::archive::ArchiveManager;
use crate::database::ScriptTable;
use crate::input::{KeyCode, MouseButton as InputMouseButton};
use crate::menu::{MenuItem, ADV_MENU_MAX};
use crate::names::NameTable;
use crate::sounds;
use winit::keyboard::KeyCode as WinitKeyCode;
use crate::cg::{CgDatabase, CgInfo, CG_BG, CG_EV, CG_MASK as CG_ID_MASK, CG_ST};
use crate::vars::{
    TweenTable, VarTable, GVAR_FILE_ID, GVAR_GALLERY_COL, GVAR_GAME_CLEAR, GVAR_MUSIC_COL,
    GVAR_PC_DATE, GVAR_PC_TIME, GVAR_RAND, GVAR_SCENE_COL, VAR_GAME_COUNT, VAR_TEXT_FRAME,
};
use crate::scene::{
    BacklogEntry, Bank, Channel, PathKey, SceneState, CV_ALPHA, CV_ID, CV_MAX_PARAMS, CV_PARAM,
    CV_ROT, CV_VARIATION, CV_X, CV_Y, CV_ZX, CV_ZY, LAYER_MAX, LSF_MAX, ModeRequest, PATH_MAX,
    PTCL_ARG_MAX, PTCL_ARG_SORT, VAR_AUTO_AMB, VAR_MULTI_CHAR, VAR_SELECT, VOC_TRACKS,
};
use crate::script_pool::{self, Instruction, Opcode, PoolKind, STACK_SIZE};
use crate::sounds::{SoundRegistry, SOUND_VOLUME_DEFAULT};
use crate::savefile::SaveImage;
use crate::voices::VoiceTable;
use log::{debug, info, warn};

/// Render commands for the render engine
#[derive(Debug, Default, Clone)]
pub struct RenderCommands {
    pub sprites: Vec<SpriteRenderCommand>,
    pub backgrounds: Vec<BackgroundRenderCommand>,
    pub text: Option<TextRenderCommand>,
    pub choices: Vec<ChoiceRenderCommand>,
    pub transitions: Vec<TransitionRenderCommand>,
}

#[derive(Debug, Clone)]
pub struct SpriteRenderCommand {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub alpha: f32,
    pub color: [f32; 4],
    pub texture_id: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct BackgroundRenderCommand {
    pub id: u32,
    pub texture_id: Option<u32>,
    pub alpha: f32,
}

#[derive(Debug, Clone)]
pub struct TextRenderCommand {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub color: [f32; 4],
    pub font_size: f32,
}

#[derive(Debug, Clone)]
pub struct ChoiceRenderCommand {
    pub id: usize,
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub selected: bool,
}

#[derive(Debug, Clone)]
pub struct TransitionRenderCommand {
    pub transition_type: u32,
    pub progress: f32,
}

/// A value on the interpreter's operand stack (native `SCR_VAR`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    /// `VT_INT`
    Int(i32),
    /// `VT_FLOAT`
    Float(f32),
    /// `VT_TEXT`: index into the program's text table.
    Text(u32),
    /// `VT_MESS`: index into the program's message pool.
    Mess(u32),
}

impl Value {
    fn to_int(self, program: &ScriptProgram) -> i32 {
        match self {
            Value::Int(value) => value,
            Value::Float(value) => value as i32,
            // The native machine parses text and message values with `strtol`.
            Value::Text(index) => program
                .text_table
                .get(index as usize)
                .and_then(|text| parse_c_int(text))
                .unwrap_or(0),
            Value::Mess(index) => program
                .messages
                .get(index as usize)
                .and_then(|text| parse_c_int(text))
                .unwrap_or(0),
        }
    }

    fn to_float(self, program: &ScriptProgram) -> f32 {
        match self {
            Value::Int(value) => value as f32,
            Value::Float(value) => value,
            Value::Text(index) => program
                .text_table
                .get(index as usize)
                .and_then(|text| text.trim().parse::<f32>().ok())
                .unwrap_or(0.0),
            Value::Mess(index) => program
                .messages
                .get(index as usize)
                .and_then(|text| text.trim().parse::<f32>().ok())
                .unwrap_or(0.0),
        }
    }

    fn to_bool(self, program: &ScriptProgram) -> bool {
        match self {
            Value::Int(value) => value != 0,
            Value::Float(value) => value != 0.0,
            Value::Text(index) => match program.text_table.get(index as usize) {
                Some(text) => !text.is_empty(),
                None => false,
            },
            Value::Mess(index) => match program.messages.get(index as usize) {
                Some(text) => !text.is_empty(),
                None => false,
            },
        }
    }

    /// String form used by the native string comparisons.
    fn as_str<'a>(self, program: &'a ScriptProgram) -> &'a str {
        match self {
            Value::Text(index) => program
                .text_table
                .get(index as usize)
                .map(String::as_str)
                .unwrap_or(""),
            Value::Mess(index) => program
                .messages
                .get(index as usize)
                .map(String::as_str)
                .unwrap_or(""),
            Value::Int(_) | Value::Float(_) => "",
        }
    }
}

/// `conv_text` of `global.c`: expand the `%0`..`%9` reference values and drop
/// the escape byte in front of a literal character.
pub(crate) fn expand_text_values(text: &str, vals: &[i32]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\u{1b}' => {
                // The escaped character is copied literally (`src++` then copy).
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            '%' => match chars.peek().and_then(|next| next.to_digit(10)) {
                Some(digit) => {
                    chars.next();
                    let value = vals.get(digit as usize).copied().unwrap_or(0);
                    out.push_str(&value.to_string());
                }
                None => out.push('%'),
            },
            _ => out.push(ch),
        }
    }
    out
}

/// `strtol` style parse of a leading decimal, hexadecimal or octal number.
fn parse_c_int(text: &str) -> Option<i32> {
    let text = text.trim_start();
    let negative = text.starts_with('-');
    let body = text.trim_start_matches(['-', '+']);
    let (digits, radix) = if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X"))
    {
        (hex, 16)
    } else if let Some(octal) = body.strip_prefix('0') {
        (octal, 8)
    } else {
        (body, 10)
    };
    let end = digits
        .find(|c: char| !c.is_digit(radix))
        .unwrap_or(digits.len());
    if end == 0 {
        return Some(0);
    }
    let value = i32::from_str_radix(&digits[..end], radix).ok()?;
    Some(if negative { -value } else { value })
}

/// A decoded script: instruction pool plus the pools its operands index.
#[derive(Debug, Clone)]
pub struct ScriptProgram {
    pub name: String,
    pub pool: PoolKind,
    pub instructions: Vec<Instruction>,
    /// `push_text` table.
    pub text_table: Vec<String>,
    /// `push_mess` table; for an instruction pool this is the message list of
    /// the paired `*.001` member.
    pub messages: Vec<String>,
    /// Byte offset -> instruction index, used to resolve jump targets.
    pub offset_index: HashMap<u32, usize>,
}

impl ScriptProgram {
    fn index_of(&self, offset: i32) -> Option<usize> {
        if offset < 0 {
            return None;
        }
        self.offset_index.get(&(offset as u32)).copied()
    }

    /// Message text referenced by a `push_mess`/`text` operand.
    pub fn message(&self, index: i32) -> Option<&str> {
        if index < 0 {
            return None;
        }
        self.messages.get(index as usize).map(String::as_str)
    }
}

/// Wait state of the interpreter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitState {
    /// Free to execute instructions.
    None,
    /// Parked on a displayed message; released by a click.
    Click,
    /// Parked on a page break; released by a click.
    Page,
    /// Timed wait in milliseconds, used by the ADV waits and frame animations.
    Time(u64),
    /// Waiting for input that is not a message advance.
    Input,
    /// Waiting for a scene transition to finish.
    Transition,
    /// Waiting for a movie to finish.
    Movie,
    /// Waiting for a menu selection.
    Choice,
    /// `adv_voc_wait`: waiting for the voice on this 0-based track to finish.
    /// The engine releases it when the backend slot goes idle, and a click
    /// cuts it like the native decide key.
    Voice(usize),
    /// `adv_se_wait`: waiting for the sound effect on this 0-based track to
    /// finish. `usize::MAX` waits every track (`track >= SND_SE_MAX`).
    Se(usize),
    /// `proc_sync`: waiting for the flash/quake/trans tasks selected by
    /// `flag` (`SYNC_*`); `cancel` lets a decide press kill them.
    Sync { flag: i32, cancel: bool },
    /// `proc_vt`: waiting for the voices to reach `time_ms`. Track `None`
    /// watches every voice slot (`track >= SND_VOC_MAX`).
    VoicePos { time_ms: u32, track: usize },
    /// Parked on a native built-in the port does not implement yet.
    NativeProc(u32),
    /// The script returned from its top frame.
    Finished,
}

/// Operand stack of the interpreter.
///
/// The native engine uses a fixed `SCR_VAR var[512]` array plus a stack
/// pointer, and popping only moves the pointer. `leave` then assigns
/// `sp = bp`, which re-exposes slots that a function body popped past its
/// frame — the compiler relies on that to balance `pop_ret` sequences. A plain
/// `Vec` cannot express this, so the slots and the pointer are kept apart.
#[derive(Debug, Clone, Default)]
pub struct OperandStack {
    slots: Vec<Value>,
    sp: usize,
}

impl OperandStack {
    /// Number of live slots (`scr_env->sp`).
    pub fn len(&self) -> usize {
        self.sp
    }

    pub fn is_empty(&self) -> bool {
        self.sp == 0
    }

    /// Push a value; slots left behind by earlier pops are overwritten.
    pub fn push(&mut self, value: Value) {
        if self.sp < self.slots.len() {
            self.slots[self.sp] = value;
        } else {
            self.slots.push(value);
        }
        self.sp += 1;
    }

    /// Pop a value, keeping the slot contents for a later `leave`.
    pub fn pop(&mut self) -> Option<Value> {
        if self.sp == 0 {
            return None;
        }
        self.sp -= 1;
        self.slots.get(self.sp).cloned()
    }

    /// Read a live slot.
    pub fn get(&self, index: usize) -> Option<&Value> {
        if index < self.sp {
            self.slots.get(index)
        } else {
            None
        }
    }

    /// Overwrite a live slot.
    pub fn set(&mut self, index: usize, value: Value) -> bool {
        if index < self.sp {
            self.slots[index] = value;
            return true;
        }
        false
    }

    /// Top of the stack.
    pub fn last(&self) -> Option<&Value> {
        if self.sp == 0 {
            None
        } else {
            self.slots.get(self.sp - 1)
        }
    }

    /// Set the stack pointer (`sp = len`), keeping the slot contents.
    pub fn truncate(&mut self, len: usize) {
        self.sp = len.min(self.slots.len());
    }

    /// Drop the live range (`sp = 0`).
    pub fn clear(&mut self) {
        self.sp = 0;
    }

    /// Live slots, for diagnostics and tests.
    pub fn to_vec(&self) -> Vec<Value> {
        self.slots[..self.sp].to_vec()
    }

    /// Rebuild a stack from live slots (`load_game_data` restoring
    /// `SCR_ENV.var` and `sp`).
    pub fn from_values(values: &[Value]) -> Self {
        Self {
            slots: values.to_vec(),
            sp: values.len(),
        }
    }
}

/// Interpreter state (native `SCR_ENV` plus the ADV-side registers).
#[derive(Debug, Clone)]
pub struct VMState {
    /// Index into the current program's instruction list.
    pub pc: usize,
    /// Operand stack (native `SCR_VAR var[512]` plus `sp`).
    pub stack: OperandStack,
    /// Frame base pointer.
    pub bp: usize,
    /// Value moved by `pop_ret` / `push_ret`.
    pub ret: Value,
    /// Global variable bank, addressed by the `var_dat` registry index.
    pub globals: HashMap<i32, i32>,
    /// Id of the script being executed (native `scr_env->id`).
    pub script_id: u32,
    /// Script flags (`save_temp->flag`, 1024 entries).
    pub flags: Vec<i32>,
    /// `system->game_clear`: set once the game has been completed.
    pub game_clear: i32,
    /// `save_temp->clear_count` (`VAR_GAME_COUNT`).
    pub clear_count: i32,
    /// `system->open_credit`: bitset of the endings whose credits were shown.
    pub open_credit: u32,
    /// `system->open_bgm`: `曲順` slots of the BGM gallery the player unlocked.
    pub open_bgm: HashSet<u32>,
    /// Selections of cleared menus (`save_temp->menu_rec`), replayed by a seek.
    /// The native array keeps the picks recorded past the cursor, so a
    /// rewound seek can read them again; `menu_record_pos` is the cursor
    /// (`save_temp->menu_rec_id`).
    pub menu_record: Vec<i32>,
    /// Menu history cursor (`save_temp->menu_rec_id`).
    pub menu_record_pos: usize,
    /// Scripts the player has reached (`save_temp->scene` bitset).
    pub passed: HashSet<u32>,
    /// Presentation state written by the built-ins.
    pub scene: SceneState,
    /// Remaining wait in milliseconds (`proc_wait`, frame animations).
    pub timer_ms: u64,
    /// True when `proc_wait` waits for a click instead of a timer.
    pub wait_for_click: bool,
    pub wait_state: WaitState,
    pub choice_result: Option<usize>,
    /// Operand of the last `name` instruction (speaker selection).
    pub speaker: i32,
    /// Operand of the last `line` instruction (source line).
    pub line: i32,
    /// Message index of the text the script is parked on.
    pub displayed: Option<u32>,
    /// Menu entries collected by `option` instructions: option id, text,
    /// branch target and whether the entry can be selected.
    pub options: Vec<(i32, String, i32, bool)>,
    /// Menus opened so far; seeds the deterministic shuffle of `proc_menu`.
    pub menus_shown: u32,
    /// Set by `proc_auto_save`; the engine layer writes the auto-save slot
    /// once the frame ends and clears it.
    pub auto_save_request: bool,
    /// Scene-replay snapshots (`save_temp->scene_info`), keyed by the ring
    /// slot `save_scene_info` wrote. Only the recorded slots are kept, and
    /// the map is shared through an `Arc` so the per-message checkpoint
    /// clone does not copy the whole ring; a save image fills the untouched
    /// slots with blanks.
    pub scene_info: std::sync::Arc<HashMap<u32, crate::savefile::SceInfo>>,
    /// Ring cursor of the scene snapshots (`save_temp->scene_id`).
    pub scene_id: i32,
    /// Set by `proc_call`; the engine records the scene snapshot once the
    /// script switch landed (`save_scene_info` runs after `set_scr_env`).
    pub pending_scene_snapshot: bool,
    /// Force-skip seek (`force_skip` / `force_skip_id` of `adv/text.inc`).
    pub force_skip: Option<SeekTarget>,
    /// Seek the watched voice slots to this position, raised when a decide
    /// press cut a `proc_vt` wait (`snd_setpos(list[i], w->time)`); the
    /// engine consumes it.
    pub voice_seek_request: Option<(u32, usize)>,
    /// True once the script returned from its top frame.
    pub halted: bool,
    /// Instructions executed since the interpreter was created.
    pub steps: u64,
}

/// A force-skip seek target (`FS_SEEK_TEXT` / `FS_SEEK_MENU` of
/// `adv/text.inc` with `force_skip_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekTarget {
    /// `FS_SEEK_TEXT`: run the script until the message with this packed id
    /// displays, replaying the recorded menu picks on the way.
    Text(u32),
    /// `FS_SEEK_MENU`: replay recorded menu picks until the menu recorded at
    /// this history position, then stop there for a new pick. `0` stops at
    /// the next menu (`CB_NEXT_MENU`).
    Menu(u32),
}

impl Default for VMState {
    fn default() -> Self {
        Self {
            pc: 0,
            stack: OperandStack::default(),
            bp: 0,
            ret: Value::Int(0),
            globals: HashMap::new(),
            script_id: 0,
            flags: vec![0; FLAG_COUNT],
            game_clear: 0,
            clear_count: 0,
            open_credit: 0,
            open_bgm: HashSet::new(),
            menu_record: Vec::new(),
            menu_record_pos: 0,
            passed: HashSet::new(),
            scene: SceneState::default(),
            timer_ms: 0,
            wait_for_click: false,
            wait_state: WaitState::None,
            choice_result: None,
            speaker: 0,
            line: 0,
            displayed: None,
            options: Vec::new(),
            menus_shown: 0,
            auto_save_request: false,
            scene_info: std::sync::Arc::new(HashMap::new()),
            scene_id: 0,
            pending_scene_snapshot: false,
            force_skip: None,
            voice_seek_request: None,
            halted: false,
            steps: 0,
        }
    }
}

/// Number of script flags (native `FLAG_MAX`).
pub const FLAG_COUNT: usize = 1024;
/// Size of the recorded menu selections (`MENU_REC_MAX`).
pub const MENU_REC_MAX: usize = 1024;
/// Messages per script of the packed message ids (`SCR_LINE_MAX` of
/// `misc/script.h`).
pub const SCR_LINE_MAX: u32 = 4096;

impl VMState {
    /// The pending `proc_call` snapshot flag, cleared by the read.
    pub fn take_pending_scene_snapshot(&mut self) -> bool {
        std::mem::take(&mut self.pending_scene_snapshot)
    }
}

// Native built-in indices, in `adv/adv.c` registration order.
const PROC_END: u32 = 0;
const PROC_CALL: u32 = 1;
const PROC_ARGV: u32 = 2;
const PROC_ARGC: u32 = 3;
const PROC_TYPEOF: u32 = 4;
const PROC_INT: u32 = 5;
const PROC_FLOAT: u32 = 6;
const PROC_ABS: u32 = 7;
const PROC_RAND: u32 = 8;
const PROC_MIN: u32 = 9;
const PROC_MAX: u32 = 10;
const PROC_RGB: u32 = 11;
const PROC_RGBA: u32 = 12;
const PROC_REFER: u32 = 13;
const PROC_CREDIT: u32 = 14;
const PROC_LOG_NEW: u32 = 15;
const PROC_LOG_OUT: u32 = 16;
const PROC_TITLE: u32 = 17;
const PROC_AUTO_SAVE: u32 = 18;
const PROC_SET_PASS: u32 = 19;
const PROC_IS_PASS: u32 = 20;
const PROC_SET_FLAG: u32 = 21;
const PROC_GET_FLAG: u32 = 22;
const PROC_EVENT: u32 = 23;
const PROC_SCENE: u32 = 24;
const PROC_OPEN_NAME: u32 = 25;
const PROC_NOTICE: u32 = 26;
const PROC_PLACE: u32 = 27;
const PROC_AUTOPLAY: u32 = 28;
const PROC_FACE: u32 = 29;
const PROC_CV: u32 = 30;
const PROC_VT: u32 = 31;
const PROC_FRAME: u32 = 32;
const PROC_TEXT: u32 = 33;
const PROC_VALS: u32 = 34;
const PROC_CLEAR: u32 = 35;
const PROC_GAP: u32 = 36;
const PROC_MENU: u32 = 37;
const PROC_WAIT: u32 = 38;
const PROC_LSF_INIT: u32 = 39;
const PROC_LSF_SET: u32 = 40;
const PROC_LSF_GET: u32 = 41;
const PROC_LSF_BREAK: u32 = 42;
const PROC_CG: u32 = 43;
const PROC_CG_OPT: u32 = 44;
const PROC_CG_POS: u32 = 45;
const PROC_CG_SET: u32 = 46;
const PROC_CG_GET: u32 = 47;
const PROC_CG_EM: u32 = 48;
const PROC_CG_CLR: u32 = 49;
const PROC_CG_DISP: u32 = 50;
const PROC_TWEEN: u32 = 52;
const PROC_MOVIE: u32 = 61;
const PROC_PATH: u32 = 51;
const PROC_TRANS: u32 = 53;
const PROC_MOT_SET: u32 = 54;
const PROC_MOT_GET: u32 = 55;
const PROC_QUAKE: u32 = 56;
const PROC_FLASH: u32 = 57;
const PROC_FILTER: u32 = 58;
const PROC_EFFECT: u32 = 59;
const PROC_SYNC: u32 = 60;
// `adv/adv_script.inc`: `SYNC_*` bits of `proc_sync`.
const SYNC_QUAKE: i32 = 0x02;
const SYNC_FLASH: i32 = 0x04;
const SYNC_TRANS: i32 = 0x08;
const SYNC_CANCEL: i32 = 0x80;
const PROC_BGM_PLAY: u32 = 62;
const PROC_BGM_STOP: u32 = 63;
const PROC_BGM_VOL: u32 = 64;
const PROC_BGM_FX: u32 = 65;
const PROC_AMB_PLAY: u32 = 66;
const PROC_AMB_STOP: u32 = 67;
const PROC_AMB_VOL: u32 = 68;
const PROC_AMB_FX: u32 = 69;
const PROC_SE_PLAY: u32 = 70;
const PROC_SE_STOP: u32 = 71;
const PROC_SE_WAIT: u32 = 72;
const PROC_SE_VOL: u32 = 73;
const PROC_SE_FX: u32 = 74;
const PROC_VOC_PLAY: u32 = 75;
const PROC_VOC_STOP: u32 = 76;
const PROC_VOC_WAIT: u32 = 77;
const PROC_VOC_VOL: u32 = 78;
const PROC_VOC_FX: u32 = 79;
const PROC_BGV_PLAY: u32 = 80;
const PROC_BGV_STOP: u32 = 81;
const PROC_BGV_VOL: u32 = 82;
const PROC_BGV_FX: u32 = 83;
const PROC_SET_PARAM: u32 = 84;
const PROC_GET_PARAM: u32 = 85;
const PROC_OMAKE: u32 = 86;

/// Voice ids are packed as `group * VOC_MASK + id`.
const VOC_MASK: i32 = 65536;
/// Entries of the text reference values (`TXT_VAL_MAX`).
const TEXT_VAL_MAX: usize = 8;
/// Mask applied to image ids by the LSF built-ins (`PARAM_MASK`).
const PARAM_MASK: i32 = 65536;
/// One frame of a 60 Hz host loop, in milliseconds.
pub(crate) const FRAME_MS: u64 = 16;

/// Clamp a volume argument to percent (`clamp(arg, 0, 100)`).
fn clamp_volume(value: i32) -> u8 {
    value.clamp(0, 100) as u8
}

/// `if(volume > 100){ volume = previous; }` of `adv_bgm_play` and friends.
/// The scripts pass `-1` (which is huge when read as the native's `uint`) to
/// keep whatever volume the track already has.
fn kept_volume(value: i32, previous: u8) -> u8 {
    if (0..=100).contains(&value) {
        value as u8
    } else {
        previous
    }
}

/// Result of executing one instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Continue,
    /// Stop executing for this frame.
    Park,
    /// Hand execution to another script (`proc_call`, cross-file `ret`).
    Switch { id: u32, pc: u32 },
}

/// Outcome of one interpreter run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    /// The script parked, finished, or used up its step budget.
    Idle,
    /// The host has to switch to another script file and keep executing.
    Switch { id: u32, pc: u32 },
}

/// The host clock of `gettime()` (`adv_script.inc`), returning the
/// `GVAR_PC_DATE` and `GVAR_PC_TIME` values of the local wall clock.
pub type HostClock = Box<dyn Fn() -> (i32, i32) + Send + Sync>;

/// The bytecode interpreter. Kept separate from the loader so the program map
/// can be borrowed while the machine executes.
pub struct Interpreter {
    state: VMState,
    /// Native `save_data`: the checkpoint the save files write
    /// (`push_save_data` of `global.c`). Refreshed at every new message by
    /// `adv_inst_text` and by `proc_auto_save`.
    checkpoint: Option<VMState>,
    /// Native built-ins already reported as unimplemented, logged once each.
    reported_procs: HashSet<u32>,
    /// State of the `rand()` stand-in used by `proc_rand`.
    rand_state: u32,
    /// Image database (`db_graphics.bin`), when the install ships it.
    cg: Option<CgDatabase>,
    /// Variable registry (`var_dat[]` of `db_scripts.bin`).
    vars: Option<VarTable>,
    /// Animation presets (`tween_dat[]` of `db_scripts.bin`).
    tweens: Option<TweenTable>,
    /// Sound registry (`db_sounds.bin`), when the install ships it.
    sounds: Option<SoundRegistry>,
    /// Speaker registry (`登場人物` of `db_scripts.bin`).
    names: NameTable,
    /// Voice registry (`音声` of `db_scripts.bin`), which names the
    /// `proc_voc_play` / `proc_bgv_play` assets.
    voices: VoiceTable,
    /// Host clock of `gettime()`, when the platform layer provides one.
    host_clock: Option<HostClock>,
    /// Instruction index a step wants the pc to resume at, set by a replayed
    /// menu pick whose branch target must survive the `pc = next` tail.
    resume_pc: Option<usize>,
    /// Menu row the player picked, applied when the fade out finished
    /// (`menu_task` phase 2 runs after `adv_menu_task` phase 3).
    pending_menu_pick: Option<usize>,
}

impl VMState {
    /// The voice seek a decide press raised during a `proc_vt` wait,
    /// cleared by the read.
    pub fn take_voice_seek_request(&mut self) -> Option<(u32, usize)> {
        self.voice_seek_request.take()
    }
}

impl Default for Interpreter {
    fn default() -> Self {
        Self {
            state: VMState::default(),
            checkpoint: None,
            reported_procs: HashSet::new(),
            rand_state: 0x1234_5678,
            cg: None,
            vars: None,
            tweens: None,
            sounds: None,
            names: NameTable::default(),
            voices: VoiceTable::default(),
            host_clock: None,
            resume_pc: None,
            pending_menu_pick: None,
        }
    }
}

impl Interpreter {
    pub fn state(&self) -> &VMState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut VMState {
        &mut self.state
    }

    /// Restart at the first instruction.
    pub fn reset(&mut self) {
        self.state = VMState::default();
        self.checkpoint = None;
    }

    /// `push_save_data` of `global.c`: snapshot the working state into the
    /// save checkpoint. Callers run inside an instruction handler, so the
    /// snapshot keeps `pc` at that instruction — the native `scr_env->ppc`
    /// a load re-enters at.
    pub fn push_checkpoint(&mut self) {
        self.checkpoint = Some(self.state.clone());
    }

    /// The save checkpoint, if one has been taken.
    pub fn checkpoint(&self) -> Option<&VMState> {
        self.checkpoint.as_ref()
    }

    /// Replace the checkpoint (`load_game_data` restoring the save image).
    pub fn set_checkpoint(&mut self, state: VMState) {
        self.checkpoint = Some(state);
    }

    /// Execute up to `max_steps` instructions (native `scr_exec` loop).
    pub fn run(&mut self, program: &ScriptProgram, max_steps: usize) -> RunOutcome {
        if self.state.halted
            || self.state.wait_state != WaitState::None
            || self.state.timer_ms > 0
        {
            return RunOutcome::Idle;
        }
        for _ in 0..max_steps {
            if self.state.pc >= program.instructions.len() {
                self.state.halted = true;
                self.state.wait_state = WaitState::Finished;
                return RunOutcome::Idle;
            }
            // Borrowing the instruction avoids a `Vec` clone per executed
            // step; `program` outlives the call and `step` cannot replace it.
            let instruction = &program.instructions[self.state.pc];
            match self.step(program, instruction) {
                Step::Continue => {}
                Step::Park => return RunOutcome::Idle,
                Step::Switch { id, pc } => return RunOutcome::Switch { id, pc },
            }
            if self.state.wait_state != WaitState::None {
                return RunOutcome::Idle;
            }
        }
        RunOutcome::Idle
    }

    /// Point the interpreter at a byte offset of the current program.
    pub fn jump_to_offset(&mut self, program: &ScriptProgram, offset: u32) -> bool {
        match program.offset_index.get(&offset) {
            Some(index) => {
                self.state.pc = *index;
                true
            }
            None => {
                warn!(
                    "script {}: offset {offset} is not an instruction boundary",
                    program.name
                );
                self.state.halted = true;
                false
            }
        }
    }

    /// Release a click, page or timed wait (the native `wait_task` also
    /// resumes on the decide key).
    fn release_wait(&mut self) {
        // `sync_task` only ends on cancel when `SYNC_CANCEL` was requested;
        // otherwise a click leaves the wait alone.
        if let WaitState::Sync { flag, cancel } = self.state.wait_state {
            if cancel {
                if flag & SYNC_QUAKE != 0 {
                    self.state.scene.cg.quake = None;
                }
                if flag & SYNC_FLASH != 0 {
                    self.state.scene.cg.flash = None;
                }
                if flag & SYNC_TRANS != 0 {
                    for track in &mut self.state.scene.cg.trans {
                        *track = None;
                    }
                }
                self.state.wait_state = WaitState::None;
                self.state.timer_ms = 0;
                self.state.wait_for_click = false;
            }
            return;
        }
        // `adv_voc_wait_task`: cancelling the wait also cuts the voice.
        if let WaitState::Voice(track) = self.state.wait_state {
            if track == usize::MAX {
                self.state.scene.stop_all(Bank::Voc);
            } else if let Some(channel) = self.state.scene.channel_mut(Bank::Voc, track as i32) {
                channel.stop_with(0);
            }
        }
        // `adv_se_wait_task`: a cancel cuts the watched effect and ends the
        // wait (`stop_se(track, 0)`).
        if let WaitState::Se(track) = self.state.wait_state {
            if track == usize::MAX {
                self.state.scene.stop_all(Bank::Se);
            } else if let Some(channel) = self.state.scene.channel_mut(Bank::Se, track as i32) {
                channel.stop_with(0);
            }
        }
        // `voice_wait_task` case 1: a decide press seeks the watched voices
        // to the target position, then the wait ends.
        if let WaitState::VoicePos { time_ms, track } = self.state.wait_state {
            self.state.voice_seek_request = Some((time_ms, track));
        }
        if matches!(
            self.state.wait_state,
            WaitState::Click
                | WaitState::Page
                | WaitState::Time(_)
                | WaitState::Voice(_)
                | WaitState::Se(_)
                | WaitState::VoicePos { .. }
        ) {
            // `notice_task` case 2: a decide / cancel press during the hold
            // starts the fade out, and the script stays paused through it.
            if let Some(notice) = self.state.scene.notice.as_mut() {
                let hold_start = crate::scene::NOTICE_FADE_MS.saturating_add(notice.hold_ms);
                if notice.elapsed_ms < hold_start {
                    notice.elapsed_ms = hold_start;
                    self.state.wait_state = WaitState::Time(FRAME_MS);
                    self.state.timer_ms = crate::scene::NOTICE_FADE_MS as u64;
                    self.state.wait_for_click = false;
                    return;
                }
            }
            self.state.wait_state = WaitState::None;
            self.state.timer_ms = 0;
            self.state.wait_for_click = false;
        }
    }

    /// Park the script for `ms` milliseconds.
    fn wait_ms(&mut self, ms: u64) -> Step {
        let ms = ms.max(1);
        self.state.timer_ms = ms;
        self.state.wait_for_click = false;
        self.state.wait_state = WaitState::Time(ms);
        Step::Park
    }

    /// Install the image database (native `bg_dat[]` and friends).
    pub fn set_cg_database(&mut self, database: CgDatabase) {
        self.cg = Some(database);
    }

    /// Install the variable registry and animation presets.
    pub fn set_script_data(&mut self, vars: VarTable, tweens: TweenTable) {
        self.vars = Some(vars);
        self.tweens = Some(tweens);
    }

    pub fn set_sound_data(&mut self, sounds: SoundRegistry) {
        self.sounds = Some(sounds);
    }

    /// Install the speaker registry (`name_dat[]`).
    pub fn set_names(&mut self, names: NameTable) {
        self.names = names;
    }

    /// Install the voice registry (`voc_dat[]`).
    pub fn set_voices(&mut self, voices: VoiceTable) {
        self.voices = voices;
    }

    /// Install the host clock of `gettime()`.
    pub fn set_host_clock(&mut self, clock: HostClock) {
        self.host_clock = Some(clock);
    }

    /// Display name of a speaker row, when it has one.
    pub fn name_text(&self, id: i32) -> Option<String> {
        self.names
            .get(id)
            .map(|entry| entry.text.clone())
            .filter(|text| !text.is_empty())
    }

    /// Text color of a speaker row (`0xRRGGBB`).
    pub fn name_color(&self, id: i32) -> Option<u32> {
        self.names.get(id).map(|entry| entry.color)
    }

    /// The speaker registry (`name_dat[]`), for hosts that need the columns
    /// the display name does not carry (the backlog uses the face file and
    /// the voice group).
    pub fn name_table(&self) -> &NameTable {
        &self.names
    }

    /// `stop_voc(-1, 0)`: stop every voice track at once.
    pub fn stop_voc_all(&mut self) {
        self.state.scene.stop_all(Bank::Voc);
    }

    /// `play_voc_id(track, id, 0, 0, 0, effect)` for every track of one
    /// backlog record message (`voc_queue_task` case 1). The voices run at
    /// the user volume, like the displayed line does.
    pub fn play_voc_group(&mut self, ids: &[i32]) {
        for (track, id) in ids.iter().enumerate() {
            let id = *id;
            if id <= 0 || track >= VOC_TRACKS {
                continue;
            }
            let Some(voice) = self.voices.file_for(id) else {
                continue;
            };
            if voice.group < 32 {
                self.state.scene.open_names.insert(voice.group as u32);
            }
            self.start_channel(
                Bank::Voc,
                track as i32,
                id,
                false,
                100,
                0,
                Some(voice.file),
                sounds::SOUND_VOLUME_DEFAULT,
                Some(voice.group),
                0,
            );
        }
    }

    /// `get_music_col` of `lithium.c`: percentage of the BGM gallery entries
    /// the player has unlocked, counting rows with a `曲順` and a `曲名`.
    fn music_collection(&self) -> i32 {
        let Some(sounds) = self.sounds.as_ref() else {
            return 0;
        };
        let (unlocked, total) = sounds
            .bgm
            .music_unlocks(|order| self.state.open_bgm.contains(&order));
        if total == 0 {
            return 0;
        }
        (unlocked * 100 / total) as i32
    }

    /// `adv_inst_push_gvar`: read a registry variable, computing the virtual
    /// system slots.
    fn global_value(&mut self, n: i32) -> i32 {
        let Some(entry) = self.vars.as_ref().and_then(|table| table.get(n)) else {
            return 0;
        };
        let (scope, index) = (entry.scope, entry.index);
        if scope != 0 {
            match index {
                GVAR_GAME_CLEAR => self.state.game_clear,
                GVAR_GALLERY_COL => self.state.scene.unlocked_cgs.len() as i32,
                GVAR_SCENE_COL => self.state.scene.unlocked_scenes.len() as i32,
                GVAR_MUSIC_COL => self.music_collection(),
                GVAR_RAND => (self.next_rand() * 0x7fff_ffff_u32 as f32) as i32,
                // `gettime(&st)`: the local wall clock of the host.
                GVAR_PC_DATE | GVAR_PC_TIME => match self.host_clock.as_deref() {
                    Some(clock) => {
                        let (date, time) = clock();
                        if index == GVAR_PC_DATE {
                            date
                        } else {
                            time
                        }
                    }
                    None => 0,
                },
                GVAR_FILE_ID => self.state.script_id as i32,
                _ => self.state.globals.get(&index).copied().unwrap_or(0),
            }
        } else {
            match index {
                VAR_GAME_COUNT => self.state.clear_count,
                VAR_TEXT_FRAME => self.state.scene.text.frame as i32,
                _ => self.state.scene.var(index.max(0) as usize),
            }
        }
    }

    /// `adv_inst_store_gvar`: write a registry variable.
    fn store_global(&mut self, n: i32, value: i32) {
        let Some(entry) = self.vars.as_ref().and_then(|table| table.get(n)) else {
            return;
        };
        let (scope, index) = (entry.scope, entry.index);
        if scope != 0 {
            match index {
                GVAR_GAME_CLEAR => self.state.game_clear = value,
                GVAR_RAND | GVAR_GALLERY_COL | GVAR_SCENE_COL | GVAR_MUSIC_COL | GVAR_PC_DATE
                | GVAR_PC_TIME | GVAR_FILE_ID => {}
                _ => {
                    self.state.globals.insert(index, value);
                }
            }
        } else {
            match index {
                VAR_GAME_COUNT => self.state.clear_count = value,
                VAR_TEXT_FRAME => self.state.scene.text.frame = value.max(0) as u32,
                _ => self.state.scene.set_var(index.max(0) as usize, value),
            }
        }
    }

    /// `get_cg_info` of the loaded database.
    fn cg_info(&self, id: i32) -> Option<CgInfo> {
        self.cg.as_ref().and_then(|database| database.info(id)).cloned()
    }

    /// `get_bgm_index` / `get_amb_index` / `get_se_index` plus the sheet row.
    fn sound_entry(
        &self,
        kind: crate::sounds::SoundKind,
        name: &str,
    ) -> Option<crate::sounds::SoundEntry> {
        self.sounds
            .as_ref()
            .and_then(|sounds| sounds.find(kind, name))
            .cloned()
    }

    /// `get_cg_incex`: registration name to packed image id.
    fn cg_id(&self, name: &str) -> Option<i32> {
        self.cg.as_ref().and_then(|database| database.id_for_name(name))
    }

    /// Native `scr_arg_str` for a text operand.
    fn arg_text(&self, program: &ScriptProgram, index: usize) -> Option<String> {
        match self.arg(index) {
            Some(Value::Text(at)) => program.text_table.get(at as usize).cloned(),
            Some(Value::Mess(at)) => program.message(at as i32).map(str::to_string),
            _ => None,
        }
    }

    /// `open_cg_flag`: unlock an image and its related image for the gallery.
    fn open_cg_flag(&mut self, id: i32) {
        self.open_cg_flag_at(id, 0, id);
    }

    fn open_cg_flag_at(&mut self, id: i32, depth: u32, first: i32) {
        if depth >= 10 {
            return;
        }
        if depth > 0 && id == first {
            return;
        }
        if id <= 0 || id % CG_ID_MASK <= 0 {
            return;
        }
        let Some(info) = self.cg_info(id) else { return };
        if info.index <= 0 {
            return;
        }
        // One set per kind (`system->open_bg` / `open_ev` / `open_st`).
        self.state.scene.unlocked_cgs.insert(id as u32);
        let linked = (id / CG_ID_MASK) * CG_ID_MASK + info.link;
        self.open_cg_flag_at(linked, depth + 1, first);
    }

    /// Parse the `@` suffix of a `proc_cg` image name into the LSF part states:
    /// `#` aligns the cursor to the next ten, `_` advances one part and digits
    /// accumulate into the current part.
    fn set_lsf_parts(&mut self, id: u32, suffix: &str) {
        let Some(parts) = self.state.scene.cg.lsf_mut(id) else {
            return;
        };
        *parts = [0; LSF_MAX];
        let mut index = 0usize;
        for byte in suffix.bytes() {
            if index >= LSF_MAX {
                break;
            }
            match byte {
                b'#' => index = ((index + 10) / 10) * 10,
                b'_' => index += 1,
                _ => {
                    // The native guard `(c >= '0') || (c <= '9')` is always
                    // true, so whatever follows is folded in as a digit.
                    let digit = (byte as i32 - b'0' as i32).rem_euclid(256) as u8;
                    let slot = &mut parts[index];
                    *slot = slot.wrapping_mul(10).wrapping_add(digit);
                }
            }
        }
    }

    /// Drop every layer showing the character image `character`
    /// (`proc_cg`'s LSF refresh, animation layers excluded).
    fn clear_layers_for_character(&mut self, character: i32) {
        if character <= 0 {
            return;
        }
        for layer in 0..LAYER_MAX {
            let id = self.state.scene.cg.layers[layer].id;
            if id == 0 {
                continue;
            }
            let Some(info) = self.cg_info(id) else { continue };
            if info.character == character && !info.option.eq_ignore_ascii_case("mot") {
                self.state.scene.cg.layers[layer].id = -1;
            }
        }
    }

    /// `set_adv_cg`: install an image on a layer. A background or event image
    /// goes to layer 0 and resets the upper layers, a standing image or effect
    /// takes the next free display slot of its priority group.
    fn set_adv_cg(&mut self, flag: u8, id: i32, face: i32, variation: i32) {
        let pos = ((flag >> 4) & 0x0f) as usize;
        let group = flag & 0x0f;
        {
            let cg = &mut self.state.scene.cg;
            cg.init_layer(pos as u32);
            cg.set_param(pos as i32, CV_ID, id);
            cg.set_param(pos as i32, CV_VARIATION, variation);
            cg.set_param(pos as i32, CV_PARAM, face);
            cg.set_param(pos as i32, CV_X, 0);
            cg.set_param(pos as i32, CV_Y, 0);
        }
        let info = self.cg_info(id);
        self.open_cg_flag(id);
        let Some(info) = info else { return };
        match info.kind {
            CG_BG | CG_EV => {
                if pos == 0 {
                    let cg = &mut self.state.scene.cg;
                    cg.layers[0].filter = 0;
                    cg.layers[0].priority = 0;
                    for layer in 1..LAYER_MAX {
                        cg.init_layer(layer as u32);
                        cg.layers[layer].filter = 0;
                        cg.layers[layer].priority = (layer - 1) as u8;
                    }
                }
            }
            CG_ST | crate::cg::CG_EFX => {
                if info.index == 0 {
                    return;
                }
                self.state.scene.cg.place_priority(pos, group);
            }
            _ => {}
        }
    }

    /// Start channels of a multi-track bank; a negative track addresses all of
    /// them (`adv_se_play` and friends).
    /// `bgm_dat[id].volume` / `amb_dat[id].volume` / `se_dat[id].volume`, the
    /// base volume `volume_fade` scales by.
    fn sound_row_volume(&self, kind: sounds::SoundKind, id: i32) -> u8 {
        let table = match kind {
            sounds::SoundKind::Bgm => self.sounds.as_ref().map(|sounds| &sounds.bgm),
            sounds::SoundKind::Amb => self.sounds.as_ref().map(|sounds| &sounds.amb),
            sounds::SoundKind::Se => self.sounds.as_ref().map(|sounds| &sounds.se),
            sounds::SoundKind::Effect => None,
        };
        table
            .and_then(|table| table.get(id))
            .map(|entry| entry.volume)
            .unwrap_or(sounds::SOUND_VOLUME_DEFAULT)
    }

    /// Volume the given track currently holds (`save_temp->se[i].volume`).
    fn track_volume(&mut self, bank: Bank, track: i32) -> u8 {
        let default = Channel::default().volume;
        if track < 0 {
            return default;
        }
        self.state
            .scene
            .bank_mut(bank)
            .get(track as usize)
            .map(|channel| channel.volume)
            .unwrap_or(default)
    }

    fn start_channel(
        &mut self,
        bank: Bank,
        track: i32,
        id: i32,
        looped: bool,
        volume: i32,
        begin_ms: i32,
        file: Option<String>,
        db_volume: u8,
        voice_group: Option<u8>,
        fade_ms: u32,
    ) {
        let mut channel = Channel::playing(id, looped, clamp_volume(volume), begin_ms);
        channel.file = file;
        channel.db_volume = db_volume;
        channel.voice_group = voice_group;
        channel.fade_ms = fade_ms;
        if track < 0 {
            let tracks = self.state.scene.bank_mut(bank);
            if tracks.is_empty() {
                tracks.push(channel);
            } else {
                for slot in tracks.iter_mut() {
                    *slot = channel.clone();
                }
            }
        } else if let Some(slot) = self.state.scene.channel_mut(bank, track) {
            *slot = channel;
        }
    }

    /// `talk_message` of `adv/text.inc`: stop the voice bank and start the
    /// entries `proc_cv` attached to the displayed line. The native plays them
    /// at full user volume, so the script volume is 100 here.
    fn start_text_voices(&mut self) {
        let voices = self.state.scene.text.voc.clone();
        if voices.iter().all(|id| *id <= 0) {
            return;
        }
        self.state.scene.stop_all(Bank::Voc);
        for (track, id) in voices.into_iter().enumerate() {
            if id <= 0 {
                continue;
            }
            let Some(voice) = self.voices.file_for(id) else {
                continue;
            };
            if voice.group < 32 {
                self.state.scene.open_names.insert(voice.group as u32);
            }
            self.start_channel(
                Bank::Voc,
                track as i32,
                id,
                false,
                100,
                0,
                Some(voice.file),
                SOUND_VOLUME_DEFAULT,
                Some(voice.group),
                0,
            );
        }
    }

    /// Stop one channel or every channel of a bank. `fade_ms` is the native
    /// `fade_time` of the stop call (`0` is immediate).
    fn stop_channel(&mut self, bank: Bank, track: i32, fade_ms: u32) {
        if track < 0 {
            for channel in self.state.scene.bank_mut(bank) {
                channel.stop_with(fade_ms);
            }
        } else if let Some(channel) = self.state.scene.channel_mut(bank, track) {
            channel.stop_with(fade_ms);
        }
    }

    /// `play_frame_sound` of `global.c`: start a `MOT` frame sound on `track`
    /// of the SE bank. The name resolves through `db_sounds.bin` when a row
    /// matches, otherwise it is the asset stem itself.
    pub fn play_frame_sound(
        &mut self,
        track: usize,
        name: &str,
        volume: u8,
        looped: bool,
        fade_ms: u32,
    ) {
        let id = self
            .sounds
            .as_ref()
            .map(|sounds| sounds.se.index_of(name))
            .unwrap_or(0);
        let (file, db_volume) = if id > 0 {
            (
                self.sounds
                    .as_ref()
                    .and_then(|sounds| sounds.se.file_for(id))
                    .map(str::to_string),
                self.sound_row_volume(sounds::SoundKind::Se, id),
            )
        } else {
            (Some(name.to_string()), 100)
        };
        self.start_channel(
            Bank::Se,
            track as i32,
            id,
            looped,
            volume as i32,
            0,
            file,
            db_volume,
            None,
            fade_ms,
        );
    }

    /// `stop_frame_sound` of `global.c`: fade out a frame sound track.
    pub fn stop_frame_sound(&mut self, track: usize, fade_ms: u32) {
        self.stop_channel(Bank::Se, track as i32, fade_ms);
    }

    /// `play_voc` for a `MOT` script: play voice `id` on voice track 0 with the
    /// speaker-group bookkeeping of `proc_voc_play`.
    pub fn play_frame_voice(&mut self, id: i32, volume: i32) {
        match self.voices.file_for(id) {
            Some(voice) => {
                if voice.group < 32 {
                    self.state.scene.open_names.insert(voice.group as u32);
                }
                self.start_channel(
                    Bank::Voc,
                    0,
                    id,
                    false,
                    clamp_volume(volume) as i32,
                    0,
                    Some(voice.file),
                    sounds::SOUND_VOLUME_DEFAULT,
                    Some(voice.group),
                    0,
                );
            }
            None => self.stop_channel(Bank::Voc, 0, 0),
        }
    }

    /// `stop_voc` for a `MOT` script.
    pub fn stop_frame_voice(&mut self) {
        self.stop_channel(Bank::Voc, 0, 0);
    }

    /// Set the volume of one channel or of every channel of a bank.
    fn set_channel_volume(&mut self, bank: Bank, track: i32, volume: i32, fade_ms: u32) {
        let volume = clamp_volume(volume);
        // `adv_*_volume`: `if(force_skip){ return; }` leaves the sound alone
        // after the state write, and a skip collapses the fade.
        let fade_ms = if self.state.force_skip.is_some() { 0 } else { fade_ms };
        if track < 0 {
            for channel in self.state.scene.bank_mut(bank) {
                channel.volume = volume;
                channel.volume_fade_ms = fade_ms;
            }
        } else if let Some(channel) = self.state.scene.channel_mut(bank, track) {
            channel.volume = volume;
            channel.volume_fade_ms = fade_ms;
        }
    }

    /// Ambient auto-play of `proc_cg` (`adv/proc_gfx.inc`).
    ///
    /// When `VAR_AUTO_AMB` is set, a background image named `bg_*` maps to the
    /// ambient entry `amb_<rest>` (a trailing `_` before the final letter is
    /// dropped) and starts it on ambient track 0. Every other image stops the
    /// track. The native fades are not modelled: the channel state jumps to
    /// its end value.
    fn update_auto_ambient(&mut self, pos: i32, id: i32) {
        if pos != 0 || self.state.scene.var(VAR_AUTO_AMB) == 0 {
            return;
        }
        let mut index = 0;
        if let Some(info) = self.cg_info(id) {
            if info.kind == CG_BG && info.name.len() >= 6 && info.name.starts_with("bg_") {
                let mut name = format!("amb_{}", &info.name[3..]);
                let length = name.len();
                if length >= 2 && name.as_bytes()[length - 2] == b'_' {
                    name.truncate(length - 2);
                }
                index = self
                    .sounds
                    .as_ref()
                    .map(|sounds| sounds.amb.index_of(&name))
                    .unwrap_or(0);
            }
        }
        if index > 0 {
            let entry = self.sounds.as_ref().and_then(|sounds| sounds.amb.get(index));
            let volume = entry
                .map(|entry| entry.volume)
                .unwrap_or(SOUND_VOLUME_DEFAULT);
            let file = entry
                .map(|entry| entry.file.clone())
                .filter(|file| !file.is_empty());
            let mut channel = Channel::playing(index, true, volume, 0);
            channel.file = file;
            self.state.scene.amb = channel;
            debug!("image {id} starts ambient entry {index}");
        } else {
            // `adv_amb_stop(0, 1000)`: the fade is not modelled.
            self.state.scene.amb.stop();
            self.state.scene.amb.begin_ms = 0;
        }
    }

    /// Handle a click or key press that advances the current message, page or
    /// timed wait.
    /// Pick one entry of a parked `proc_menu` (`menu_task` phase 2 of
    /// `adv/proc_sys.inc`).
    ///
    /// The pick starts the native `task->phase 3` fade out; the selection
    /// itself applies when the frames finished fading
    /// ([`Self::finish_menu_close`]), which keeps the script parked while the
    /// menu task is still on screen, exactly like the native task pair.
    pub fn select_option(&mut self, program: &ScriptProgram, index: usize) -> bool {
        if self.state.wait_state != WaitState::Choice || !self.state.scene.menu.open {
            return false;
        }
        if self.state.scene.menu.is_closing() {
            return false;
        }
        if index >= self.state.options.len() {
            return false;
        }
        self.pending_menu_pick = Some(index);
        self.state.scene.menu.begin_close();
        let _ = program;
        true
    }

    /// `menu_task` phase 2: apply the pick the fade out just finished.
    /// Returns the option id, stores it in `VAR_SELECT` and moves the
    /// program counter to the option target, which is the byte offset the
    /// `option` instruction carried. The update loop calls this once the
    /// closing fade finished; tests may drive it directly.
    pub fn finish_menu_close(&mut self, program: &ScriptProgram) -> bool {
        let Some(index) = self.pending_menu_pick.take() else {
            return false;
        };
        let Some((id, _, target, _)) = self.state.options.get(index).cloned() else {
            self.state.scene.menu.close();
            self.state.wait_state = WaitState::None;
            return false;
        };
        self.record_menu_pick(index);
        self.state.options.clear();
        self.state.scene.menu.close();
        self.state.ret = Value::Int(id);
        self.state.scene.set_var(VAR_SELECT, id);
        self.state.wait_state = WaitState::None;
        self.state.wait_for_click = false;
        if target > 0 {
            self.jump_to_offset(program, target as u32);
        }
        // With target 0 the pc already sits after the `proc` instruction
        // (`step` advanced it when the menu parked), like the native
        // machine that only jumps for `pc > 0`.
        debug!(
            "script {}: menu pick {} (option id {id}) applied",
            program.name, index
        );
        true
    }

    /// `save_temp->menu_rec[menu_rec_id] = result; menu_rec_id++` of
    /// `menu_task` phase 2: record a pick at the cursor, overwriting a slot a
    /// rewound seek is replaying and appending on a fresh run.
    fn record_menu_pick(&mut self, index: usize) {
        // The native clears the text history and the cursor when the history
        // fills up (`proc_menu` head).
        if self.state.menu_record_pos >= MENU_REC_MAX {
            self.state.scene.log.clear();
            self.state.menu_record.clear();
            self.state.menu_record_pos = 0;
        }
        let pos = self.state.menu_record_pos;
        if pos == self.state.menu_record.len() {
            self.state.menu_record.push(index as i32);
        } else {
            self.state.menu_record[pos] = index as i32;
        }
        self.state.menu_record_pos = pos + 1;
    }

    /// The replay branch of `proc_menu`: answer this menu from the recorded
    /// history and keep the seek running. Returns the `Step` the caller
    /// returns, or `None` when the recorded position is out of range (the
    /// native machine would read a stale array slot; the port replays the
    /// first entry instead).
    fn replay_menu_choice(
        &mut self,
        program: &ScriptProgram,
        rec_id: usize,
    ) -> Option<Step> {
        let recorded = self.state.menu_record.get(rec_id).copied().unwrap_or(0);
        let index = recorded.max(0) as usize;
        let Some((id, _, target, _)) = self.state.options.get(index).cloned() else {
            warn!(
                "script {}: seek replays menu record {rec_id}, but the menu holds {} entries",
                program.name,
                self.state.options.len()
            );
            return None;
        };
        debug!(
            "script {}: seek replays menu record {rec_id} -> option {id}",
            program.name
        );
        // `adv_menu[adv_menu_result].pc > 0` moves the pc, `scr_ret_int` sets
        // the return value, `VAR_SELECT` records the pick and
        // `menu_rec_id++` rewrites the history slot.
        self.record_menu_pick(index);
        self.state.options.clear();
        self.state.scene.menu.close();
        self.state.ret = Value::Int(id);
        self.state.scene.set_var(VAR_SELECT, id);
        if target > 0 {
            // The jump must survive the `pc = next` tail of `step`, which
            // would otherwise rewind it to the instruction after the `proc`.
            match program.index_of(target) {
                Some(index) => self.resume_pc = Some(index),
                None => {
                    warn!(
                        "script {}: seek menu target {target} is not an instruction boundary",
                        program.name
                    );
                    return None;
                }
            }
        }
        Some(Step::Continue)
    }

    /// Move the menu cursor by `delta` rows (`EV_CURSOR` of `ev_adv_menu`).
    pub fn menu_move(&mut self, delta: isize) -> Option<usize> {
        if self.state.wait_state != WaitState::Choice {
            return None;
        }
        let row = self.state.scene.menu.move_cursor(delta);
        debug!("script {}: menu cursor row {:?}", self.state.script_id, row);
        row
    }

    /// Activate the hovered entry, or the one under the keyboard cursor
    /// (`EV_LB_UP` selecting `is_event_area`).
    pub fn menu_confirm(&mut self, program: &ScriptProgram) -> bool {
        if self.state.wait_state != WaitState::Choice {
            return false;
        }
        let Some(row) = self.state.scene.menu.active() else {
            return false;
        };
        let Some(original) = self.state.scene.menu.original_of(row) else {
            return false;
        };
        // The keyboard decide routes like `EV_LB_DOWN` (`SND_DECIDE`).
        self.state.scene.menu.queue_sound(crate::menu::MenuSound::Decide);
        self.select_option(program, original)
    }

    /// Track the mouse over the menu (`EV_CHECK`).
    pub fn menu_hover(&mut self, x: f32, y: f32) -> Option<usize> {
        if self.state.wait_state != WaitState::Choice {
            return None;
        }
        self.state.scene.menu.set_hover(x, y)
    }

    /// Press and release the left button on the same entry (`EV_LB_DOWN` then
    /// `EV_LB_UP` inside the frame area).
    pub fn menu_click(&mut self, program: &ScriptProgram, x: f32, y: f32) -> bool {
        if self.state.wait_state != WaitState::Choice {
            return false;
        }
        self.state.scene.menu.press(x, y);
        let Some(row) = self.state.scene.menu.release(x, y) else {
            return false;
        };
        let Some(original) = self.state.scene.menu.original_of(row) else {
            return false;
        };
        self.select_option(program, original)
    }

    fn advance(&mut self) {
        self.release_wait();
        self.state.timer_ms = 0;
        self.state.wait_for_click = false;
    }

    /// Execute one instruction.
    fn step(&mut self, program: &ScriptProgram, instruction: &Instruction) -> Step {
        let name = program.name.as_str();
        let mut next = self.state.pc + 1;
        let mut step = Step::Continue;

        match instruction.opcode {
            Opcode::Pop => {
                if self.pop(program).is_none() {
                    return self.fault();
                }
            }
            Opcode::PopN => {
                let count = instruction.params.first().copied().unwrap_or(0).max(0) as usize;
                if self.state.stack.len() < count {
                    warn!("script {name}: pop_n {count} underflows the stack");
                    return self.fault();
                }
                self.state.stack.truncate(self.state.stack.len() - count);
            }
            Opcode::PopRet => {
                if let Some(value) = self.state.stack.pop() {
                    self.state.ret = value;
                }
            }
            Opcode::PushInt => {
                self.push(Value::Int(instruction.params.first().copied().unwrap_or(0)));
            }
            Opcode::PushFloat => {
                let bits = instruction.params.first().copied().unwrap_or(0);
                self.push(Value::Float(f32::from_bits(bits as u32)));
            }
            Opcode::PushRet => {
                let ret = self.state.ret;
                self.push(ret);
            }
            Opcode::PushText => {
                self.push(Value::Text(
                    instruction.params.first().copied().unwrap_or(0).max(0) as u32,
                ));
            }
            Opcode::PushMess => {
                self.push(Value::Mess(
                    instruction.params.first().copied().unwrap_or(0).max(0) as u32,
                ));
            }
            Opcode::PushGlobal => {
                let n = instruction.params.first().copied().unwrap_or(0);
                let value = self.global_value(n);
                self.push(Value::Int(value));
            }
            Opcode::PushLocal => {
                let offset = instruction.params.first().copied().unwrap_or(0);
                match self.local_index(offset) {
                    Some(index) => {
                        let value = self
                            .state
                            .stack
                            .get(index)
                            .cloned()
                            .unwrap_or(Value::Int(0));
                        self.push(value);
                    }
                    None => {
                        warn!(
                            "script {name}: push_lvar {offset} from bp {} is outside the stack",
                            self.state.bp
                        );
                        return self.fault();
                    }
                }
            }
            Opcode::StoreGlobal => {
                let n = instruction.params.first().copied().unwrap_or(0);
                let value = match self.pop(program) {
                    Some(value) => value,
                    None => return self.fault(),
                };
                self.store_global(n, value.to_int(program));
                // `adv_inst_store_gvar` leaves the assigned value on the stack.
                self.push(value);
            }
            Opcode::StoreLocal => {
                let offset = instruction.params.first().copied().unwrap_or(0);
                let index = self.local_index(offset);
                let value = match self.pop(program) {
                    Some(value) => value,
                    None => return self.fault(),
                };
                match index {
                    Some(index) => {
                        self.state.stack.set(index, value);
                    }
                    None => {
                        warn!(
                            "script {name}: store_lvar {offset} from bp {} is outside the stack",
                            self.state.bp
                        );
                        return self.fault();
                    }
                }
                self.push(value);
            }
            Opcode::Enter => {
                let size = instruction.params.first().copied().unwrap_or(0).max(0) as usize;
                let bp = self.state.bp as i32;
                self.push(Value::Int(bp));
                self.state.bp = self.state.stack.len();
                for _ in 0..size {
                    self.push(Value::Int(0));
                }
            }
            Opcode::Leave => {
                // The native `leave` assigns `sp = bp`, so a frame whose body
                // popped below its base is repaired instead of corrupting the
                // caller's return address.
                let bp = self.state.bp;
                self.state.stack.truncate(bp);
                while self.state.stack.len() < bp {
                    self.state.stack.push(Value::Int(0));
                }
                match self.pop(program) {
                    Some(value) => self.state.bp = value.to_int(program).max(0) as usize,
                    None => return self.fault(),
                }
            }
            Opcode::Jump => {
                let target = instruction.params.first().copied().unwrap_or(-1);
                match program.index_of(target) {
                    Some(index) => next = index,
                    None => {
                        warn!("script {name}: jmp to invalid offset {target}");
                        return self.fault();
                    }
                }
            }
            Opcode::JumpIfZero => {
                let target = instruction.params.first().copied().unwrap_or(-1);
                let condition = match self.pop(program) {
                    Some(value) => value,
                    None => return self.fault(),
                };
                if !condition.to_bool(program) {
                    match program.index_of(target) {
                        Some(index) => next = index,
                        None => {
                            warn!("script {name}: jmpz to invalid offset {target}");
                            return self.fault();
                        }
                    }
                }
            }
            Opcode::Call => {
                let target = instruction.params.first().copied().unwrap_or(-1);
                debug!("call target {target} from {} sp {}", instruction.offset, self.state.stack.len());
                let return_offset = program
                    .instructions
                    .get(next)
                    .map(|instruction| instruction.offset)
                    .unwrap_or(0) as i32;
                match program.index_of(target) {
                    Some(index) => {
                        self.push(Value::Int(return_offset));
                        next = index;
                    }
                    None => {
                        warn!("script {name}: call to invalid offset {target}");
                        return self.fault();
                    }
                }
            }
            Opcode::Return => {
                // `adv_inst_ret`: an empty stack ends the script.
                if self.state.stack.is_empty() {
                    self.state.halted = true;
                    self.state.wait_state = WaitState::Finished;
                    return Step::Park;
                }
                let packed = match self.pop(program) {
                    Some(value) => value.to_int(program) as u32,
                    None => return self.fault(),
                };
                // `adv_inst_ret` splits `(script << 16) | pc`; a zero script id
                // means "stay in the current script".
                let script = packed >> 16;
                let offset = (packed & 0xffff) as i32;
                if script == 0 || script == self.state.script_id {
                    match program.index_of(offset) {
                        Some(index) => next = index,
                        None => {
                            warn!(
                                "script {name}: ret to invalid offset {offset} (packed {packed}, instr {})",
                                instruction.offset
                            );
                            return self.fault();
                        }
                    }
                } else {
                    return Step::Switch {
                        id: script,
                        pc: offset as u32,
                    };
                }
            }
            Opcode::LogOr => {
                let rhs = self.pop(program);
                let lhs = self.pop(program);
                match (lhs, rhs) {
                    (Some(lhs), Some(rhs)) => {
                        self.push(Value::Int(i32::from(
                            lhs.to_bool(program) || rhs.to_bool(program),
                        )));
                    }
                    _ => return self.fault(),
                }
            }
            Opcode::LogAnd => {
                let rhs = self.pop(program);
                let lhs = self.pop(program);
                match (lhs, rhs) {
                    (Some(lhs), Some(rhs)) => {
                        self.push(Value::Int(i32::from(
                            lhs.to_bool(program) && rhs.to_bool(program),
                        )));
                    }
                    _ => return self.fault(),
                }
            }
            Opcode::LogNot => match self.pop(program) {
                Some(value) => self.push(Value::Int(i32::from(!value.to_bool(program)))),
                None => return self.fault(),
            },
            Opcode::BitOr | Opcode::BitXor | Opcode::BitAnd => {
                let rhs = self.pop(program);
                let lhs = self.pop(program);
                match (lhs, rhs) {
                    (Some(lhs), Some(rhs)) => {
                        let lhs = lhs.to_int(program);
                        let rhs = rhs.to_int(program);
                        let value = match instruction.opcode {
                            Opcode::BitOr => lhs | rhs,
                            Opcode::BitXor => lhs ^ rhs,
                            _ => lhs & rhs,
                        };
                        self.push(Value::Int(value));
                    }
                    _ => return self.fault(),
                }
            }
            Opcode::BitNot => match self.pop(program) {
                Some(value) => self.push(Value::Int(!value.to_int(program))),
                None => return self.fault(),
            },
            Opcode::CmpEq
            | Opcode::CmpNe
            | Opcode::CmpLt
            | Opcode::CmpLe
            | Opcode::CmpGt
            | Opcode::CmpGe => {
                let rhs = self.pop(program);
                let lhs = self.pop(program);
                match (lhs, rhs) {
                    (Some(lhs), Some(rhs)) => {
                        let ordering = compare_values(lhs, rhs, program);
                        let result = match instruction.opcode {
                            Opcode::CmpEq => ordering == 0,
                            Opcode::CmpNe => ordering != 0,
                            Opcode::CmpLt => ordering < 0,
                            Opcode::CmpLe => ordering <= 0,
                            Opcode::CmpGt => ordering > 0,
                            _ => ordering >= 0,
                        };
                        self.push(Value::Int(i32::from(result)));
                    }
                    _ => return self.fault(),
                }
            }
            Opcode::Shl | Opcode::Shr => {
                let rhs = self.pop(program);
                let lhs = self.pop(program);
                match (lhs, rhs) {
                    (Some(lhs), Some(rhs)) => {
                        let lhs = lhs.to_int(program);
                        let shift = rhs.to_int(program).clamp(0, 31) as u32;
                        let value = if instruction.opcode == Opcode::Shl {
                            lhs.wrapping_shl(shift)
                        } else {
                            lhs.wrapping_shr(shift)
                        };
                        self.push(Value::Int(value));
                    }
                    _ => return self.fault(),
                }
            }
            Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::Div | Opcode::Mod => {
                let rhs = self.pop(program);
                let lhs = self.pop(program);
                match (lhs, rhs) {
                    (Some(lhs), Some(rhs)) => match arith(instruction.opcode, lhs, rhs, program) {
                        Some(value) => self.push(value),
                        None => {
                            warn!("script {name}: invalid operands for {}", instruction.opcode.mnemonic());
                            return self.fault();
                        }
                    },
                    _ => return self.fault(),
                }
            }
            Opcode::Neg => match self.pop(program) {
                Some(Value::Int(value)) => self.push(Value::Int(value.wrapping_neg())),
                Some(Value::Float(value)) => self.push(Value::Float(-value)),
                Some(_) => {
                    warn!("script {name}: neg on a string value");
                    return self.fault();
                }
                None => return self.fault(),
            },
            Opcode::Name => {
                let id = instruction.params.first().copied().unwrap_or(0).max(0);
                self.state.speaker = id;
                // `adv_inst_name` writes `save_temp->text.name`.
                self.state.scene.text.name = id;
            }
            Opcode::Text => {
                let index = instruction.params.first().copied().unwrap_or(0).max(0) as u32;
                let mess_id = self.state.script_id.wrapping_mul(SCR_LINE_MAX) + index;
                // `adv_inst_text`: under a force-skip the message either
                // replays silently (FS_SEEK_TEXT until the target id shows up)
                // or stops the seek on the target line.
                if let Some(target) = self.state.force_skip {
                    let skip = match target {
                        // `skip = force_skip_id != mess_id`
                        SeekTarget::Text(target) => target != mess_id,
                        // FS_SEEK_MENU: `skip = !is_read_skip() || read_flag`.
                        // The port keeps no read-flag registry, which matches
                        // `txt_skip_text = false`: replay every line.
                        SeekTarget::Menu(_) => true,
                    };
                    if skip {
                        // The replay branch of `adv_inst_text`: refresh the
                        // checkpoint and the history like a new message, but
                        // display nothing and keep running.
                        let new_message = self.state.scene.text.flag == 0;
                        self.state.displayed = Some(index);
                        if new_message {
                            self.push_checkpoint();
                        }
                        let raw = program.message(index as i32).unwrap_or("").to_string();
                        let text = &mut self.state.scene.text;
                        let entry = BacklogEntry {
                            scene: self.state.scene_id as u32,
                            name: text.name,
                            mess: mess_id,
                            voc: std::mem::take(&mut text.voc),
                            flag: text.flag,
                            vals: text.vals.clone(),
                            body: expand_text_values(&raw, &text.vals),
                        };
                        self.state.scene.push_log(entry);
                        self.state.scene.text.flag |= 0x03;
                        debug!("script {name}: text[{index}] = {raw} (replayed)");
                        self.state.pc = next;
                        return Step::Continue;
                    }
                    // The target line: `turbo_off(false)` cleared the seek, and
                    // `pc = ppc` re-runs this instruction, which now displays.
                    self.state.force_skip = None;
                    info!("script {name}: seek reached message {mess_id:#x}");
                }
                // `adv_inst_text`: `tinfo` snapshots the text block before the
                // line runs, and a zero flag marks a new message — the moment
                // the native engine calls `save_game_state(true)` and the save
                // checkpoint moves to this instruction (`scr_env->ppc`).
                let new_message = self.state.scene.text.flag == 0;
                self.state.displayed = Some(index);
                if new_message {
                    self.push_checkpoint();
                }
                let raw = program.message(index as i32).unwrap_or("").to_string();
                debug!("script {name}: text[{index}] = {raw}");
                // `adv_inst_text` -> `print_message`: `conv_text` expands the
                // `%n` reference values, then `open_text_frame` shows the text
                // window, so every message displays the frame as well.
                self.state.scene.text.body =
                    expand_text_values(&raw, &self.state.scene.text.vals);
                self.state.scene.text.visible = true;
                // `message_log`: the displayed message enters the text
                // history, then the next message continues this record unless
                // a page separates them (`save_temp->text.flag |= 0x03`).
                // `save_temp->text.scene = save_temp->scene_id` ties the
                // record to the scene snapshot the replay button restores.
                let text = &self.state.scene.text;
                let entry = BacklogEntry {
                    scene: self.state.scene_id as u32,
                    name: text.name,
                    mess: mess_id,
                    voc: text.voc.clone(),
                    flag: text.flag,
                    vals: text.vals.clone(),
                    body: text.body.clone(),
                };
                self.state.scene.push_log(entry);
                self.state.scene.text.flag |= 0x03;
                // `talk_message`: the line starts the voices `proc_cv` attached
                // to it, after stopping every voice track.
                self.start_text_voices();
                // `adv_inst_text` returns false: the interpreter waits for the
                // player to advance the message.
                self.state.wait_state = WaitState::Click;
                step = Step::Park;
            }
            Opcode::Page => {
                // `adv_inst_page`: a page closes the message block, so the
                // next `text` instruction starts a fresh record with no
                // speaker. Novel mode (frame 0) keeps the block and only asks
                // the next message to break the line instead.
                if self.state.scene.text.frame != 0 {
                    let visible = self.state.scene.text.visible;
                    self.state.scene.reset_text();
                    self.state.scene.text.visible = visible;
                } else {
                    self.state.scene.text.flag &= !0x01;
                }
                // `if(force_skip){ return true; }`: a seek pages without
                // waiting for the click.
                if self.state.force_skip.is_some() {
                    self.state.pc = next;
                    return Step::Continue;
                }
                self.state.wait_state = WaitState::Page;
                step = Step::Park;
            }
            Opcode::Option => {
                let text_index = instruction.params.first().copied().unwrap_or(0);
                let target = instruction.params.get(1).copied().unwrap_or(0);
                let id = match self.pop(program) {
                    Some(value) => value.to_int(program),
                    None => return self.fault(),
                };
                let text = program.message(text_index).unwrap_or("").to_string();
                // `set_adv_menu` refuses entries beyond `ADV_MENU_MAX`.
                if self.state.options.len() >= ADV_MENU_MAX {
                    warn!(
                        "script {name}: option {id} dropped, menu already holds {ADV_MENU_MAX} entries"
                    );
                } else {
                    // `adv_menu_enable` is 1 unless an ignored source clears it.
                    self.state.options.push((id, text, target, true));
                }
            }
            Opcode::Proc => {
                let proc = instruction.params.first().copied().unwrap_or(0).max(0) as u32;
                let return_offset = program
                    .instructions
                    .get(next)
                    .map(|instruction| instruction.offset)
                    .unwrap_or(0);
                step = self.builtin(program, proc, return_offset);
            }
            Opcode::Line => {
                self.state.line = instruction.params.first().copied().unwrap_or(0);
            }
            Opcode::Unknown => {
                warn!("script {name}: unknown opcode at offset {}", instruction.offset);
                return self.fault();
            }
        }

        // A replayed menu pick's branch target overrides the sequential pc.
        match self.resume_pc.take() {
            Some(index) => self.state.pc = index,
            None => self.state.pc = next,
        }
        self.state.steps += 1;
        step
    }

    /// Argument count of the pending built-in call (`scr_arg_count`).
    fn arg_count(&self) -> i32 {
        match self.state.stack.last() {
            Some(Value::Int(count)) => *count,
            _ => 0,
        }
    }

    /// Argument `index` of the pending call. The native helpers peek down from
    /// the stack top: the count sits on top and the first argument right below.
    fn arg(&self, index: usize) -> Option<Value> {
        let sp = self.state.stack.len();
        if sp < index + 2 {
            return None;
        }
        self.state.stack.get(sp - index - 2).copied()
    }

    fn arg_int(&self, program: &ScriptProgram, index: usize) -> i32 {
        self.arg(index)
            .map(|value| value.to_int(program))
            .unwrap_or(0)
    }

    fn arg_float(&self, program: &ScriptProgram, index: usize) -> f32 {
        self.arg(index)
            .map(|value| value.to_float(program))
            .unwrap_or(0.0)
    }

    /// Native `scr_arg_type`: `VT_INT` 0, `VT_FLOAT` 1, `VT_TEXT` 2,
    /// `VT_MESS` 3, and `-1` when the argument is missing.
    fn arg_type(&self, index: usize) -> i32 {
        match self.arg(index) {
            Some(Value::Int(_)) => 0,
            Some(Value::Float(_)) => 1,
            Some(Value::Text(_)) => 2,
            Some(Value::Mess(_)) => 3,
            None => -1,
        }
    }

    /// Address of a local variable: `scr_env->bp + offset` with the native
    /// unsigned wraparound, so negative offsets read the call arguments that
    /// sit below the frame (`bp-4` is argument 0 of an ADV script call).
    fn local_index(&self, offset: i32) -> Option<usize> {
        let index = (self.state.bp as u32).wrapping_add(offset as u32) as usize;
        (index < self.state.stack.len()).then_some(index)
    }

    fn ret_int(&mut self, value: i32) {
        self.state.ret = Value::Int(value);
    }

    fn ret_float(&mut self, value: f32) {
        self.state.ret = Value::Float(value);
    }

    /// Linear congruential stand-in for the C library `rand()` used by
    /// `proc_rand`. It is not bit-compatible with the native generator.
    fn next_rand(&mut self) -> f32 {
        self.rand_state = self
            .rand_state
            .wrapping_mul(1_103_515_245)
            .wrapping_add(12_345);
        ((self.rand_state >> 8) & 0x00FF_FFFF) as f32 / 16_777_216.0
    }

    /// Frame argument count (`proc_argc`): the count sits three slots below the
    /// frame base, above the saved base pointer and the return address.
    fn frame_arg_count(&self) -> i32 {
        match self
            .state
            .bp
            .checked_sub(3)
            .and_then(|index| self.state.stack.get(index))
        {
            Some(Value::Int(count)) => *count,
            _ => 0,
        }
    }

    /// Execute a native built-in (`inst_proc`).
    fn builtin(&mut self, program: &ScriptProgram, proc: u32, return_offset: u32) -> Step {
        match proc {
            PROC_END => {
                // `proc_end` of `adv/proc_sys.inc`: stop the music beds, then
                // either record the clear of ending `num` and yield one frame
                // or leave the ADV loop (`num < 0`).
                self.state.scene.bgm.stop_with(0);
                self.state.scene.amb.stop_with(0);
                let num = self.arg_int(program, 0);
                if num >= 0 {
                    if num < 31 {
                        self.state.game_clear |= 1 << num;
                    }
                    self.state.clear_count = self.state.clear_count.saturating_add(1);
                    let count = self.state.clear_count;
                    self.state.scene.set_var(VAR_GAME_COUNT as usize, count);
                    return self.wait_ms(FRAME_MS);
                }
                // `proc_end` leaves the ADV loop.
                self.state.halted = true;
                self.state.wait_state = WaitState::Finished;
                return Step::Park;
            }
            PROC_CALL => {
                let id = self.arg_int(program, 0).max(0) as u32;
                // The native call stores `(script << 16) | pc` as its return
                // address before switching to the new script.
                let ret = ((self.state.script_id << 16) | (return_offset & 0xffff)) as i32;
                self.push(Value::Int(ret));
                // `proc_call` snapshots the scene after `set_scr_env` landed;
                // the engine records it once the switch is applied.
                self.state.pending_scene_snapshot = true;
                return Step::Switch { id, pc: 0 };
            }
            PROC_ARGV => {
                let index = self.arg_int(program, 0).max(0) as usize;
                let argc = self.frame_arg_count().max(0) as usize;
                let value = if index < argc {
                    self.state
                        .bp
                        .checked_sub(index + 4)
                        .and_then(|at| self.state.stack.get(at))
                        .copied()
                } else {
                    None
                };
                self.state.ret = value.unwrap_or(Value::Int(0));
            }
            PROC_ARGC => {
                let at = self.state.bp.checked_sub(3);
                let value = at.and_then(|at| self.state.stack.get(at)).copied();
                self.state.ret = value.unwrap_or(Value::Int(0));
            }
            PROC_TYPEOF => {
                let kind = self.arg_type(0);
                self.ret_int(kind);
            }
            PROC_INT => {
                let value = self.arg_int(program, 0);
                self.ret_int(value);
            }
            PROC_FLOAT => {
                let value = self.arg_float(program, 0);
                self.ret_float(value);
            }
            PROC_ABS => match self.arg_type(0) {
                1 => {
                    let value = self.arg_float(program, 0).abs();
                    self.ret_float(value);
                }
                0 => {
                    let value = self.arg_int(program, 0).wrapping_abs();
                    self.ret_int(value);
                }
                _ => {
                    self.error(program, "proc_abs");
                    return Step::Park;
                }
            },
            PROC_RAND => {
                let count = self.arg_count();
                let f = self.next_rand();
                if count <= 0 {
                    self.ret_float(f);
                } else if count == 1 {
                    if self.arg_type(0) == 1 {
                        let max = self.arg_float(program, 0);
                        self.ret_float(f * max);
                    } else {
                        let max = self.arg_int(program, 0);
                        self.ret_int((f * max as f32) as i32);
                    }
                } else if self.arg_type(0) == 1 || self.arg_type(1) == 1 {
                    let min = self.arg_float(program, 0);
                    let max = self.arg_float(program, 1);
                    self.ret_float(f * (max - min) + min);
                } else {
                    let min = self.arg_int(program, 0);
                    let max = self.arg_int(program, 1);
                    self.ret_int((f * (max - min) as f32 + min as f32) as i32);
                }
            }
            PROC_MIN | PROC_MAX => {
                let want_max = proc == PROC_MAX;
                let count = self.arg_count().max(0) as usize;
                let mut best: Option<Value> = None;
                for index in 0..count {
                    let candidate = match self.arg(index) {
                        Some(value @ Value::Int(_)) | Some(value @ Value::Float(_)) => value,
                        Some(_) => {
                            self.error(program, "proc_min/max");
                            return Step::Park;
                        }
                        None => break,
                    };
                    let better = match best {
                        None => true,
                        Some(current) => {
                            let lhs = candidate.to_float(program);
                            let rhs = current.to_float(program);
                            if want_max {
                                lhs > rhs
                            } else {
                                lhs < rhs
                            }
                        }
                    };
                    if better {
                        best = Some(candidate);
                    }
                }
                self.state.ret = best.unwrap_or(Value::Int(if want_max { i32::MIN } else { i32::MAX }));
            }
            PROC_RGB => {
                let r = self.arg_int(program, 0) as u8 as u32;
                let g = self.arg_int(program, 1) as u8 as u32;
                let b = self.arg_int(program, 2) as u8 as u32;
                self.ret_int(((r << 16) | (g << 8) | b) as i32);
            }
            PROC_RGBA => {
                let r = self.arg_int(program, 0) as u8 as u32;
                let g = self.arg_int(program, 1) as u8 as u32;
                let b = self.arg_int(program, 2) as u8 as u32;
                let a = self.arg_int(program, 3) as u8 as u32;
                self.ret_int(((a << 24) | (r << 16) | (g << 8) | b) as i32);
            }
            PROC_REFER => {
                let count = self.arg_count();
                let index = self.arg_int(program, 0) + 1;
                if index >= 1 && index < count {
                    self.state.ret = self.arg(index as usize).unwrap_or(Value::Int(0));
                } else {
                    self.ret_int(0);
                }
            }
            PROC_CREDIT => {
                // `proc_credit` opens the ending-credit mode and leaves the ADV
                // loop (`exit_task`), so the script ends here.
                let number = self.arg_int(program, 0);
                // A seek replays over the ending without leaving the story.
                if self.state.force_skip.is_some() {
                    return Step::Continue;
                }
                if (1..=2).contains(&number) {
                    self.state.open_credit |= 1 << number;
                    // The native clears the saved channel numbers; the mode
                    // switch is what actually stops playback.
                    self.state.scene.bgm.stop();
                    self.state.scene.amb.stop();
                    self.state.scene.mode_request = Some(ModeRequest::Credit(number));
                    info!("script {}: ending credits {number}", program.name);
                    self.state.halted = true;
                    self.state.wait_state = WaitState::Finished;
                    return Step::Park;
                }
                // An out-of-range id falls through; the native body returns
                // false, which ends the frame's `scr_exec` loop.
                return self.wait_ms(FRAME_MS);
            }
            PROC_LOG_NEW | PROC_LOG_OUT => {
                // Both built-ins only write a debug log when
                // `debug_mode & DEBUG_SCRIPT` is set, and their native bodies
                // return false, which ends the frame's `scr_exec` loop.
                return self.wait_ms(FRAME_MS);
            }
            PROC_TITLE => {
                if let Some(title) = self.arg_text(program, 0) {
                    self.state.scene.title = title;
                }
            }
            PROC_AUTO_SAVE => {
                // `proc_auto_save` of `proc_sys.inc`:
                // `save_game_state(false); screen_capture(); save_game_data(...)`.
                // The checkpoint keeps the pc *after* this instruction (the
                // native `push_save_data` copies the live pc), the engine
                // layer writes the file once the frame ends.
                let mut checkpoint = self.state.clone();
                checkpoint.pc = self.state.pc + 1;
                checkpoint.wait_state = WaitState::None;
                checkpoint.timer_ms = 0;
                checkpoint.auto_save_request = false;
                self.checkpoint = Some(checkpoint);
                self.state.auto_save_request = true;
                // The native body returns false, ending the frame.
                return Step::Park;
            }
            PROC_SET_PASS => {
                let id = self.arg_int(program, 0).max(0) as u32;
                let value = self.arg_int(program, 1);
                if value == 0 {
                    self.state.passed.remove(&id);
                } else {
                    self.state.passed.insert(id);
                }
            }
            PROC_IS_PASS => {
                let id = self.arg_int(program, 0).max(0) as u32;
                let value = i32::from(self.state.passed.contains(&id));
                self.ret_int(value);
            }
            PROC_SET_FLAG => {
                let id = self.arg_int(program, 0).max(0) as usize;
                let value = self.arg_int(program, 1);
                if let Some(slot) = self.state.flags.get_mut(id) {
                    *slot = value;
                }
            }
            PROC_GET_FLAG => {
                let id = self.arg_int(program, 0).max(0) as usize;
                let value = self.state.flags.get(id).copied().unwrap_or(0);
                self.ret_int(value);
            }
            PROC_EVENT => {
                let id = self.arg_int(program, 0);
                self.open_cg_flag(id);
            }
            PROC_SCENE => {
                let id = self.arg_int(program, 0).max(0) as u32;
                if id < 1024 {
                    self.state.scene.unlocked_scenes.insert(id);
                }
            }
            PROC_OPEN_NAME => {
                let id = self.arg_int(program, 0);
                if (0..32).contains(&id) {
                    self.state.scene.open_names.insert(id as u32);
                }
            }
            PROC_NOTICE => {
                // `if(force_skip)` with a seek skips the notice entirely.
                if self.state.force_skip.is_some() {
                    return Step::Continue;
                }
                let text_id = self.arg_int(program, 0).max(0) as usize;
                let time = self.arg_int(program, 1).max(0) as u64;
                let text = program
                    .text_table
                    .get(text_id)
                    .cloned()
                    .unwrap_or_default();
                // `notice()`: `param[2] = (time == 0) ? 0x7fffffff : time`, and
                // `notice_task` pauses the script through the whole timeline —
                // the 200 ms zoomed fade in, the hold, the 200 ms fade out.
                let hold = if time > 0 {
                    time.min(u32::MAX as u64 - 1000) as u32
                } else {
                    // `notice()`: an unbounded hold is 0x7fffffff, not the
                    // largest u32; this also leaves room for both fades.
                    0x7fff_ffff
                };
                self.state.scene.notice = Some(crate::scene::NoticeBanner {
                    text,
                    hold_ms: hold,
                    elapsed_ms: 0,
                });
                if time > 0 {
                    return self.wait_ms(crate::scene::NOTICE_FADE_MS as u64 * 2 + hold as u64);
                }
                // `time == 0` holds until the decide / cancel key.
                self.state.wait_for_click = true;
                self.state.wait_state = WaitState::Click;
                return Step::Park;
            }
            PROC_PLACE => {
                // `if(force_skip){ return true; }`
                if self.state.force_skip.is_some() {
                    return Step::Continue;
                }
                let id = self.arg_int(program, 0);
                // `update_place`: `adv_place_task` runs beside the script
                // (`exec_prio`), so the park is the one frame the native
                // `return false` costs; the banner animates on its own clock.
                if id != 0 {
                    self.state.scene.place = Some(crate::scene::PlaceBanner {
                        id,
                        elapsed_ms: 0,
                    });
                } else {
                    self.state.scene.place = None;
                }
                return self.wait_ms(FRAME_MS);
            }
            PROC_AUTOPLAY => {
                self.state.scene.auto_play = self.arg_int(program, 0);
            }
            PROC_FACE => {
                self.state.scene.text.face = self.arg_int(program, 0);
                self.state.scene.text.face_param = self.arg_int(program, 1);
            }
            PROC_CV => {
                let count = self.arg_count().clamp(0, VOC_TRACKS as i32) as usize;
                self.state.scene.text.voc.clear();
                for index in 0..count {
                    // The low 16 bits are the voice slot; zero means unset.
                    let value = self.arg_int(program, index);
                    let slot = if value % VOC_MASK > 0 { value } else { 0 };
                    // `proc_cv` opens the speaker group of every listed voice.
                    if slot > 0 {
                        if let Some(voice) = self.voices.file_for(slot) {
                            if voice.group < 32 {
                                self.state.scene.open_names.insert(voice.group as u32);
                            }
                        }
                    }
                    self.state.scene.text.voc.push(slot);
                }
            }
            PROC_VT => {
                // `proc_vt(time, track)` of `proc_sys.inc`: wait until the
                // voices reach the playback position (`voice_wait_task`).
                let time = self.arg_int(program, 0).max(0) as u32;
                let track = self.arg_int(program, 1) - 1;
                if self.state.force_skip.is_some() {
                    return Step::Continue;
                }
                self.state.wait_state = WaitState::VoicePos {
                    time_ms: time,
                    track: if track < 0 {
                        usize::MAX
                    } else {
                        track as usize
                    },
                };
                return Step::Park;
            }
            PROC_FRAME => {
                self.state.scene.text.frame = self.arg_int(program, 0).max(0) as u32;
                self.state.scene.reset_text();
            }
            PROC_TEXT => {
                let disp = self.arg_int(program, 0);
                let time = self.arg_int(program, 1).max(0) as u64;
                // `proc_text` case 2/3 with a seek applies the end state
                // immediately instead of animating (`text_frame_show`).
                let animated = matches!(disp, 2 | 3) && self.state.force_skip.is_none();
                self.state.scene.text.visible = matches!(disp, 1 | 3);
                if animated {
                    // Animated open/close: apply the end state and wait for the
                    // requested duration.
                    return self.wait_ms(if time > 0 { time } else { FRAME_MS });
                }
            }
            PROC_VALS => {
                let count = self.arg_count().clamp(0, TEXT_VAL_MAX as i32) as usize;
                self.state.scene.text.vals.clear();
                for index in 0..count {
                    let value = self.arg_int(program, index);
                    self.state.scene.text.vals.push(value);
                }
            }
            PROC_CLEAR => {
                let time = self.arg_int(program, 0).max(0) as u64;
                self.state.scene.reset_text();
                return self.wait_ms(if time > 0 { time } else { FRAME_MS });
            }
            PROC_GAP => {
                self.state.scene.text.dx = self.arg_int(program, 0);
                self.state.scene.text.dy = self.arg_int(program, 1);
            }
            PROC_MENU => {
                // `proc_menu(shuffle)`: `menu_task` hands the flag to
                // `adv_menu_task`, which shuffles the display order.
                let shuffle = self.arg_int(program, 0) != 0;
                if self.state.options.is_empty() {
                    warn!("script {}: proc_menu without options", program.name);
                }
                if self.state.menu_record_pos >= MENU_REC_MAX {
                    // The native clears the backlog and the record cursor when
                    // the menu history fills up.
                    self.state.scene.log.clear();
                    self.state.menu_record.clear();
                    self.state.menu_record_pos = 0;
                }
                // `switch(force_skip)` of `proc_menu`: a seek answers the menu
                // from the recorded history instead of parking.
                if let Some(target) = self.state.force_skip {
                    let rec_id = self.state.menu_record_pos as u32;
                    let replay = match target {
                        // FS_SEEK_MENU: `if(force_skip_id == 0){ break; }` —
                        // the next menu stops the seek. Otherwise replay until
                        // the recorded position, then stop there.
                        SeekTarget::Menu(id) if id == 0 || id == rec_id => None,
                        // Every other seek case falls through to the replay.
                        _ => Some(rec_id),
                    };
                    if let Some(rec_id) = replay {
                        if let Some(result) = self.replay_menu_choice(program, rec_id as usize) {
                            return result;
                        }
                    }
                    // The seek reached its menu: clear it and show this one.
                    self.state.force_skip = None;
                    info!("script {}: seek reached menu at record {rec_id}", program.name);
                }
                let items: Vec<MenuItem> = self
                    .state
                    .options
                    .iter()
                    .map(|(id, text, target, enabled)| MenuItem {
                        id: *id,
                        text: text.clone(),
                        target: *target,
                        enabled: *enabled,
                    })
                    .collect();
                // `rand()` is not reproducible, so the shuffle uses a seed from
                // the menu counter; identical runs pick the same order.
                let seed = self
                    .state
                    .menus_shown
                    .wrapping_mul(2_654_435_761)
                    ^ 0x5bf0_3635;
                self.state.menus_shown = self.state.menus_shown.wrapping_add(1);
                self.state.scene.menu.open(items, shuffle, seed);
                debug!(
                    "script {}: menu with {} options (shuffle={}) {:?}",
                    program.name,
                    self.state.scene.menu.items.len(),
                    shuffle,
                    self.state
                        .scene
                        .menu
                        .items
                        .iter()
                        .map(|item| (item.id, item.text.as_str(), item.target))
                        .collect::<Vec<_>>()
                );
                self.state.wait_state = WaitState::Choice;
                return Step::Park;
            }
            PROC_WAIT => {
                // `if(force_skip){ return true; }`: a seek skips every wait.
                if self.state.force_skip.is_some() {
                    return Step::Continue;
                }
                let time = self.arg_int(program, 0).max(0) as u64;
                if time == 0 {
                    if self.state.scene.auto_play != 0 {
                        return self.wait_ms(2000);
                    }
                    self.state.wait_for_click = true;
                    self.state.wait_state = WaitState::Click;
                    return Step::Park;
                }
                return self.wait_ms(time);
            }
            PROC_LSF_INIT => {
                let id = (self.arg_int(program, 0) % PARAM_MASK).max(0) as u32;
                if let Some(parts) = self.state.scene.cg.lsf_mut(id) {
                    *parts = [0; LSF_MAX];
                }
            }
            PROC_LSF_SET => {
                let id = (self.arg_int(program, 0) % PARAM_MASK).max(0) as u32;
                let count = self.arg_count().max(0);
                let params: Vec<i32> = (1..count)
                    .map(|index| self.arg_int(program, index as usize))
                    .collect();
                if let Some(parts) = self.state.scene.cg.lsf_mut(id) {
                    for param in params {
                        // The native packs part number and value into one word.
                        let index = param / 256;
                        let value = param % 256;
                        if (0..LSF_MAX as i32).contains(&index) {
                            parts[index as usize] = value as u8;
                        }
                    }
                }
            }
            PROC_LSF_GET => {
                let id = (self.arg_int(program, 0) % PARAM_MASK).max(0) as u32;
                let index = self.arg_int(program, 1);
                if (id as usize) < LSF_MAX && (0..LSF_MAX as i32).contains(&index) {
                    let value = self.state.scene.cg.lsf[id as usize][index as usize] as i32;
                    self.ret_int(value);
                }
            }
            PROC_LSF_BREAK => {
                let id = (self.arg_int(program, 0) % PARAM_MASK).max(0) as u32;
                let count = self.arg_count().max(0);
                let parts: Vec<i32> = (1..count)
                    .map(|index| self.arg_int(program, index as usize))
                    .collect();
                if id > 0 {
                    if let Some(table) = self.state.scene.cg.lsf_mut(id) {
                        for part in parts {
                            if (0..LSF_MAX as i32).contains(&part) {
                                let slot = &mut table[part as usize];
                                *slot = slot.saturating_add(1);
                            }
                        }
                    }
                }
                // The tearing animation is a presentation task; the parts break
                // as soon as it is queued.
                return self.wait_ms(FRAME_MS);
            }
            PROC_CG => {
                let flag = self.arg_int(program, 0);
                let pos = (flag >> 4) & 0x0f;
                let face = self.arg_int(program, 2);
                let variation = self.arg_int(program, 3);
                let reset = self.arg_int(program, 4);

                // Layer parameters survive the image switch: `proc_cg` reads
                // them before installing the new image and writes them back.
                let mut saved = [0i32; CV_MAX_PARAMS as usize];
                if reset != 0 {
                    let (x, y) = self.state.scene.cg.position(pos);
                    saved = [x, y, 100, 100, 0, 100];
                } else {
                    for index in 0..CV_MAX_PARAMS {
                        saved[index as usize] = self.state.scene.cg.get_param(pos, index);
                    }
                }

                let id = if self.arg_type(1) == 2 {
                    // Name form: the whole string first, then the part before
                    // `@` with the rest parsed into the LSF part states.
                    let name = self.arg_text(program, 1).unwrap_or_default();
                    let mut id = self.cg_id(&name).unwrap_or(0);
                    if id == 0 {
                        let (base, suffix) = match name.split_once('@') {
                            Some((base, suffix)) => (base, Some(suffix)),
                            None => (name.as_str(), None),
                        };
                        id = self.cg_id(base).unwrap_or(0);
                        if let (Some(info), Some(suffix)) = (self.cg_info(id), suffix) {
                            if info.character > 0 {
                                self.set_lsf_parts(info.character as u32, suffix);
                                self.clear_layers_for_character(info.character);
                            }
                        }
                    }
                    debug!("script {}: image {name:?} -> id {id}", program.name);
                    if id == 0 && self.reported_procs.insert(PROC_CG) {
                        warn!(
                            "script {}: proc_cg cannot resolve the image name {name:?}",
                            program.name
                        );
                    }
                    id
                } else {
                    self.arg_int(program, 1)
                };

                // Same-character auto-clear, unless multi-character mode is on.
                if self.state.scene.var(VAR_MULTI_CHAR) == 0 {
                    if let Some(info) = self.cg_info(id) {
                        if info.kind == CG_ST && info.character > 0 {
                            let mut target = None;
                            for layer in 0..LAYER_MAX {
                                let layer_id = self.state.scene.cg.layers[layer].id;
                                if layer_id == 0 {
                                    continue;
                                }
                                if let Some(other) = self.cg_info(layer_id) {
                                    if other.kind == CG_ST && other.character == info.character {
                                        target = Some(layer);
                                        break;
                                    }
                                }
                            }
                            if let Some(layer) = target {
                                self.set_adv_cg((layer as u8) << 4, 0, 0, 0);
                            }
                        }
                    }
                }

                // Ambient auto-play of `proc_cg` (VAR_AUTO_AMB).
                self.update_auto_ambient(pos, id);

                self.set_adv_cg(flag as u8, id, face, variation);
                for index in 0..CV_MAX_PARAMS {
                    self.state.scene.cg.set_param(pos, index, saved[index as usize]);
                }
            }
            PROC_CG_OPT => {
                let flag = self.arg_int(program, 0);
                let pos = (flag >> 4) & 0x0f;
                let count = ((self.arg_count() - 1) / 2).max(0);
                let pairs: Vec<(i32, i32)> = (0..count)
                    .map(|index| {
                        let base = 1 + index as usize * 2;
                        (
                            self.arg_int(program, base),
                            self.arg_int(program, base + 1),
                        )
                    })
                    .collect();
                for (index, value) in pairs {
                    let (index, relative) = if index & 0x80 != 0 {
                        (index & 0x7f, true)
                    } else {
                        (index, false)
                    };
                    if (0..CV_MAX_PARAMS).contains(&index) {
                        let value = if relative {
                            value + self.state.scene.cg.get_param(pos, index)
                        } else {
                            value
                        };
                        self.state.scene.cg.set_param(pos, index, value);
                    }
                }
            }
            PROC_CG_POS => {
                let flag = self.arg_int(program, 0);
                let x = self.arg_int(program, 1);
                let y = self.arg_int(program, 2);
                for layer in 0..LAYER_MAX as u32 {
                    if flag & (1 << layer) != 0 {
                        self.state.scene.cg.set_position(layer as i32, x, y);
                    }
                }
            }
            PROC_CG_SET => {
                let flag = self.arg_int(program, 0);
                let index = self.arg_int(program, 1);
                let value = self.arg_int(program, 2);
                let pos = (flag >> 4) & 0x0f;
                match index {
                    0 => {
                        let (_, y) = self.state.scene.cg.position(pos);
                        self.state.scene.cg.set_position(pos, value, y);
                    }
                    1 => {
                        let (x, _) = self.state.scene.cg.position(pos);
                        self.state.scene.cg.set_position(pos, x, value);
                    }
                    11 => {
                        let (x, _) = self.state.scene.cg.position(pos);
                        self.state.scene.cg.set_param(pos, CV_X, value + x);
                    }
                    12 => {
                        let (_, y) = self.state.scene.cg.position(pos);
                        self.state.scene.cg.set_param(pos, CV_Y, value + y);
                    }
                    _ => {
                        // 2..=10 map to CV_ID..CV_ALPHA.
                        let param = index - 5;
                        if (CV_ID..=CV_ALPHA).contains(&param) {
                            self.state.scene.cg.set_param(pos, param, value);
                        }
                    }
                }
            }
            PROC_CG_GET => {
                let flag = self.arg_int(program, 0);
                let index = self.arg_int(program, 1);
                let pos = (flag >> 4) & 0x0f;
                let value = match index {
                    0 => self.state.scene.cg.position(pos).0,
                    1 => self.state.scene.cg.position(pos).1,
                    11 => self.state.scene.cg.get_param(pos, CV_X) - self.state.scene.cg.position(pos).0,
                    12 => self.state.scene.cg.get_param(pos, CV_Y) - self.state.scene.cg.position(pos).1,
                    _ => {
                        let param = index - 5;
                        if (CV_ID..=CV_ALPHA).contains(&param) {
                            self.state.scene.cg.get_param(pos, param)
                        } else {
                            0
                        }
                    }
                };
                self.ret_int(value);
            }
            PROC_CG_EM => {
                let flag = self.arg_int(program, 0);
                let id = self.arg_int(program, 1);
                let spot = self.arg_int(program, 2);
                let dx = self.arg_int(program, 3);
                let dy = self.arg_int(program, 4);
                self.state.scene.cg.emotions.push((flag, id, spot, dx, dy));
            }
            PROC_CG_CLR => {
                let flag = self.arg_int(program, 0);
                for layer in 0..LAYER_MAX as u32 {
                    if flag & (1 << layer) != 0 {
                        self.state.scene.cg.init_layer(layer);
                    }
                }
            }
            PROC_CG_DISP => {
                let time = self.arg_int(program, 1).max(0) as u64;
                // The dissolve animation runs as a task; without a renderer the
                // requested duration is waited out.
                return self.wait_ms(if time > 0 { time } else { FRAME_MS });
            }
            PROC_PATH => {
                let flag = self.arg_int(program, 0);
                let time = self.arg_int(program, 1).max(0) as u32;
                let count = ((self.arg_count() - 2) / 2).max(0);
                let pairs: Vec<(i32, i32)> = (0..count)
                    .map(|index| {
                        let base = 2 + index as usize * 2;
                        (
                            self.arg_int(program, base),
                            self.arg_int(program, base + 1),
                        )
                    })
                    .collect();
                let mut key = PathKey {
                    time,
                    ..PathKey::default()
                };
                for (index, value) in pairs {
                    let (index, relative) = if index & 0x80 != 0 {
                        (index & 0x7f, true)
                    } else {
                        (index, false)
                    };
                    if (0..CV_MAX_PARAMS).contains(&index) {
                        key.def_flag |= 1 << index;
                        if relative {
                            key.rel_flag |= 1 << index;
                        }
                        key.param[index as usize] = value;
                    }
                }
                for layer in 0..LAYER_MAX as u32 {
                    if flag & (1 << layer) == 0 {
                        continue;
                    }
                    let Some(info) = self.state.scene.cg.layers.get_mut(layer as usize) else {
                        continue;
                    };
                    // Only layers that hold an image and have room animate.
                    if info.id == 0 || info.path.len() >= PATH_MAX {
                        continue;
                    }
                    info.path.push(key);
                }
            }
            PROC_TWEEN => {
                // Queue an `補間アニメ` preset on the requested layers. Rows with
                // an empty name continue the previous preset, matching the
                // native `do { ... } while` walk.
                let flag = self.arg_int(program, 0);
                let mut id = self.arg_int(program, 1);
                let count = self.tweens.as_ref().map(TweenTable::len).unwrap_or(0) as i32;
                while id > 0 && id < count {
                    let Some(entry) = self.tweens.as_ref().and_then(|table| table.get(id)).cloned()
                    else {
                        break;
                    };
                    for layer in 0..LAYER_MAX as u32 {
                        if flag & (1 << layer) == 0 {
                            continue;
                        }
                        let Some(info) = self.state.scene.cg.layers.get_mut(layer as usize) else {
                            continue;
                        };
                        if info.id == 0 || info.path.len() >= PATH_MAX {
                            continue;
                        }
                        let mut key = PathKey {
                            time: entry.time,
                            ..PathKey::default()
                        };
                        for index in 0..6 {
                            if entry.def_flag & (1 << index) != 0 {
                                key.def_flag |= 1 << index;
                                key.rel_flag |= entry.rel_flag & (1 << index);
                                key.param[index] = entry.param[index];
                            }
                        }
                        info.path.push(key);
                    }
                    id += 1;
                    let continued = self
                        .tweens
                        .as_ref()
                        .and_then(|table| table.get(id))
                        .map(|entry| entry.name.is_empty() && entry.def_flag != 0)
                        .unwrap_or(false);
                    if !continued {
                        break;
                    }
                }
            }
            PROC_TRANS => {
                // `proc_trans` of `proc_gfx.inc`: `init_trans_key` rebuilds
                // every layer's tracks from the current live parameters,
                // sets the live parameters to the final key values, clears
                // the path queue and starts `layer_trans_task`. The port
                // advances the tracks in `GraphicsState::tick_trans`, which
                // interpolates the live layer parameters and the renderer
                // samples them every frame.
                for layer in 0..LAYER_MAX {
                    let start = [
                        self.state.scene.cg.get_param(layer as i32, CV_X) as f32,
                        self.state.scene.cg.get_param(layer as i32, CV_Y) as f32,
                        self.state.scene.cg.get_param(layer as i32, CV_ZX) as f32,
                        self.state.scene.cg.get_param(layer as i32, CV_ZY) as f32,
                        self.state.scene.cg.get_param(layer as i32, CV_ROT) as f32,
                        self.state.scene.cg.get_param(layer as i32, CV_ALPHA) as f32,
                    ];
                    let mut values = start;
                    // `init_trans_key`: frame[0] is the value at t=0, every
                    // queued key with the parameter's bit adds one at the
                    // cumulative time.
                    let mut keys: Vec<Vec<(f32, f32)>> = (0..CV_MAX_PARAMS as usize)
                        .map(|index| vec![(0.0, start[index])])
                        .collect();
                    let mut elapsed = 0u64;
                    let mut defined_time = 0u64;
                    {
                        let path = &self.state.scene.cg.layers[layer].path;
                        for key in path {
                            elapsed += key.time as u64;
                            for index in 0..CV_MAX_PARAMS as usize {
                                if key.def_flag & (1 << index) == 0 {
                                    continue;
                                }
                                values[index] = if key.rel_flag & (1 << index) != 0 {
                                    values[index] + key.param[index] as f32
                                } else {
                                    key.param[index] as f32
                                };
                                keys[index].push((elapsed as f32 / 1000.0, values[index]));
                                defined_time = defined_time.max(elapsed);
                            }
                        }
                    }
                    // The live parameters end at the last keyframe at once;
                    // `layer_trans_task` writes the intermediate values back
                    // each frame while it runs.
                    for index in 0..CV_MAX_PARAMS {
                        self.state
                            .scene
                            .cg
                            .set_param(layer as i32, index, values[index as usize] as i32);
                    }
                    self.state.scene.cg.layers[layer].path.clear();
                    // Rebuild the slot for every layer, as `init_trans_key`
                    // does: a layer without queued keys stops any previous
                    // animation at its current live value.
                    self.state.scene.cg.trans[layer] = if defined_time > 0 {
                        log::debug!(
                            "scene: layer {layer} transition {defined_time} ms from queued keyframes"
                        );
                        Some(crate::scene::LayerTrans {
                            keys,
                            total_ms: defined_time.min(u32::MAX as u64) as u32,
                            elapsed_ms: 0,
                        })
                    } else {
                        None
                    };
                }
                if self.state.force_skip.is_some() {
                    // `if(force_skip){ return true; }`: no presentation task
                    // survives a force skip; only the final saved state stays.
                    self.state.scene.cg.trans.fill(None);
                    return Step::Continue;
                }
                // `layer_trans_task` deliberately does not pause its parent.
                // Returning false costs one interpreter frame, not the whole
                // animation; the task continues beside subsequent script.
                return Step::Park;
            }
            PROC_MOT_SET => {
                let flag = self.arg_int(program, 0);
                let pos = ((flag >> 4) & 0x0f) as u32;
                let index = self.arg_int(program, 1);
                let value = self.arg_int(program, 2);
                self.state.scene.cg.mot_vars.insert((pos, index), value);
            }
            PROC_MOT_GET => {
                let flag = self.arg_int(program, 0);
                let pos = ((flag >> 4) & 0x0f) as u32;
                let index = self.arg_int(program, 1);
                let value = self
                    .state
                    .scene
                    .cg
                    .mot_vars
                    .get(&(pos, index))
                    .copied()
                    .unwrap_or(0);
                self.ret_int(value);
                // `proc_mot_get` returns false: the caller is resumed by the
                // animation task. Without one, the wait is a single frame.
                return self.wait_ms(FRAME_MS);
            }
            PROC_QUAKE => {
                if self.state.force_skip.is_some() {
                    return Step::Continue;
                }
                let flag = self.arg_int(program, 0);
                let vx = self.arg_int(program, 1);
                let vy = self.arg_int(program, 2);
                let mut time = self.arg_int(program, 3).max(0) as u32;
                if time == 0 {
                    time = 1000;
                }
                // `proc_quake` starts `quake_task` and returns false (one
                // frame yield); the effect runs on its own clock.
                self.state.scene.cg.start_quake(flag, vx, vy, time);
                return self.wait_ms(FRAME_MS);
            }
            PROC_FLASH => {
                if self.state.force_skip.is_some() {
                    return Step::Continue;
                }
                let color = self.arg_int(program, 0) as u32;
                let count = self.arg_int(program, 1);
                if count < 0 {
                    return Step::Continue;
                }
                // `proc_flash` starts `flash_task` and returns false (one
                // frame yield).
                self.state.scene.cg.start_flash(color, count);
                return self.wait_ms(FRAME_MS);
            }
            PROC_FILTER => {
                let flag = self.arg_int(program, 0);
                let filter = self.arg_int(program, 1);
                for layer in 0..LAYER_MAX {
                    if flag & (1 << layer) != 0 {
                        self.state.scene.cg.layers[layer].filter = filter;
                    }
                }
            }
            PROC_EFFECT => {
                let id = self.arg_int(program, 0);
                let mut args = Vec::with_capacity(PTCL_ARG_MAX);
                for index in 0..PTCL_ARG_MAX {
                    args.push(self.arg_int(program, index + 1));
                }
                // The native negates the sort key to sort descending.
                args[PTCL_ARG_SORT] = -(args[PTCL_ARG_SORT] * 100);
                self.state.scene.cg.particle = Some((id, args));
                return self.wait_ms(FRAME_MS);
            }
            PROC_SYNC => {
                // `proc_sync`: pause the script until the selected flash /
                // quake / trans / dissolve tasks ended (`sync_task`). A seek
                // returns true and does not wait.
                if self.state.force_skip.is_some() {
                    return Step::Continue;
                }
                let mut flag = self.arg_int(program, 0);
                let cancel = self.arg_int(program, 1) != 0;
                flag &= !SYNC_CANCEL;
                if cancel {
                    flag |= SYNC_CANCEL;
                }
                self.state.wait_state = WaitState::Sync { flag, cancel };
                return Step::Park;
            }
            PROC_MOVIE => {
                // The native switches into the movie modes; playback itself is
                // a host mode, so the script parks until the mode returns.
                // A seek replays over the movie.
                if self.state.force_skip.is_some() {
                    return Step::Continue;
                }
                match self.arg_int(program, 0) {
                    0 => {
                        self.state.scene.mode_request = Some(ModeRequest::Opening);
                        self.state.wait_state = WaitState::Movie;
                        return Step::Park;
                    }
                    2 => {
                        self.state.scene.mode_request = Some(ModeRequest::Movie);
                        self.state.wait_state = WaitState::Movie;
                        return Step::Park;
                    }
                    // Any other id plays an in-script movie, which has no
                    // renderer here; wait a frame so the script keeps moving.
                    _ => return self.wait_ms(FRAME_MS),
                }
            }
            PROC_SET_PARAM => {
                // `proc_set_param` is compiled out in this engine build: the
                // recovered body only reads its three arguments.
            }
            PROC_GET_PARAM => {
                // Same for `proc_get_param`; the native `scr_ret_int` call is
                // commented out, so the return register keeps its old value.
            }
            PROC_OMAKE => {
                // `if(force_skip){ return true; }`
                if self.state.force_skip.is_some() {
                    return Step::Continue;
                }
                self.state.scene.mode_request = Some(ModeRequest::Omake);
                self.state.wait_state = WaitState::Movie;
                return Step::Park;
            }
            PROC_BGM_PLAY => {
                let id = self.arg_int(program, 0);
                let fade = self.arg_int(program, 1).max(0) as u32;
                let volume = kept_volume(self.arg_int(program, 2), self.state.scene.bgm.volume);
                let begin = self.arg_int(program, 3);
                let mut channel = Channel::playing(id, true, volume, begin);
                channel.fade_ms = fade;
                channel.file = self
                    .sounds
                    .as_ref()
                    .and_then(|sounds| sounds.bgm.file_for(id))
                    .map(str::to_string);
                channel.db_volume = self.sound_row_volume(sounds::SoundKind::Bgm, id);
                self.state.scene.bgm = channel;
                // `play_bgm_id` unlocks the gallery slot of a played track. The
                // native skips this in the music-gallery mode (`MODE_MUSIC`),
                // which this port does not model, so every play unlocks.
                if id > 0 {
                    if let Some(entry) = self.sounds.as_ref().and_then(|sounds| sounds.bgm.get(id)) {
                        if (1..1024).contains(&entry.order) {
                            self.state.open_bgm.insert(entry.order as u32);
                        }
                    }
                }
            }
            PROC_BGM_STOP => {
                let fade = self.arg_int(program, 0).max(0) as u32;
                self.state.scene.bgm.stop_with(fade);
            }
            PROC_BGM_VOL => {
                // `adv_bgm_volume`: the state volume changes at once, the
                // running track ramps over `fade_time`.
                let volume = clamp_volume(self.arg_int(program, 0));
                let fade = self.arg_int(program, 1).max(0) as u32;
                self.state.scene.bgm.volume = volume;
                self.state.scene.bgm.volume_fade_ms =
                    if self.state.force_skip.is_some() { 0 } else { fade };
            }
            PROC_BGM_FX => {
                let effect = self.arg_int(program, 0);
                self.state.scene.bgm_effect = effect;
            }
            PROC_AMB_PLAY => {
                let id = self.arg_int(program, 0);
                let fade = self.arg_int(program, 1).max(0) as u32;
                let volume = kept_volume(self.arg_int(program, 2), self.state.scene.amb.volume);
                let begin = self.arg_int(program, 3);
                let mut channel = Channel::playing(id, true, volume, begin);
                channel.fade_ms = fade;
                channel.file = self
                    .sounds
                    .as_ref()
                    .and_then(|sounds| sounds.amb.file_for(id))
                    .map(str::to_string);
                channel.db_volume = self.sound_row_volume(sounds::SoundKind::Amb, id);
                self.state.scene.amb = channel;
            }
            PROC_AMB_STOP => {
                let fade = self.arg_int(program, 0).max(0) as u32;
                self.state.scene.amb.stop_with(fade);
            }
            PROC_AMB_VOL => {
                let volume = clamp_volume(self.arg_int(program, 0));
                let fade = self.arg_int(program, 1).max(0) as u32;
                self.state.scene.amb.volume = volume;
                self.state.scene.amb.volume_fade_ms =
                    if self.state.force_skip.is_some() { 0 } else { fade };
            }
            PROC_AMB_FX => {
                let effect = self.arg_int(program, 0);
                self.state.scene.amb_effect = effect;
            }
            PROC_SE_PLAY => {
                let track = self.arg_int(program, 0) - 1;
                let id = self.arg_int(program, 1);
                let looped = self.arg_int(program, 2) != 0;
                let fade = self.arg_int(program, 3).max(0) as u32;
                let volume = kept_volume(self.arg_int(program, 4), self.track_volume(Bank::Se, track));
                let begin = self.arg_int(program, 5);
                let file = self
                    .sounds
                    .as_ref()
                    .and_then(|sounds| sounds.se.file_for(id))
                    .map(str::to_string);
                let db_volume = self.sound_row_volume(sounds::SoundKind::Se, id);
                self.start_channel(
                    Bank::Se, track, id, looped, volume as i32, begin, file, db_volume, None, fade,
                );
            }
            PROC_SE_STOP => {
                let track = self.arg_int(program, 0) - 1;
                let fade = self.arg_int(program, 1).max(0) as u32;
                self.stop_channel(Bank::Se, track, fade);
            }
            PROC_SE_WAIT => {
                // `adv_se_wait(track)`: a looping effect (`number != 0`) is
                // not waited for, and a seek skips every wait. The engine
                // releases the park when the backend slot goes idle, and a
                // decide press cuts the effect like the native task.
                if self.state.force_skip.is_some() {
                    return Step::Continue;
                }
                let track = self.arg_int(program, 0) - 1;
                let track = if track < 0 { usize::MAX } else { track as usize };
                if track == usize::MAX {
                    if self
                        .state
                        .scene
                        .se
                        .iter()
                        .all(|channel| channel.looped && channel.id != 0)
                    {
                        return self.wait_ms(FRAME_MS);
                    }
                } else if let Some(channel) = self.state.scene.se.get(track) {
                    if channel.looped && channel.id != 0 {
                        return self.wait_ms(FRAME_MS);
                    }
                }
                self.state.wait_state = WaitState::Se(track);
                return Step::Park;
            }
            PROC_SE_VOL => {
                let track = self.arg_int(program, 0) - 1;
                let volume = self.arg_int(program, 1);
                let fade = self.arg_int(program, 2).max(0) as u32;
                self.set_channel_volume(Bank::Se, track, volume, fade);
            }
            PROC_SE_FX => {
                let effect = self.arg_int(program, 0);
                *self.state.scene.bank_effect_mut(Bank::Se) = effect;
            }
            PROC_VOC_PLAY => {
                let track = self.arg_int(program, 0) - 1;
                let id = self.arg_int(program, 1);
                let fade = self.arg_int(program, 2).max(0) as u32;
                let volume = kept_volume(self.arg_int(program, 3), self.track_volume(Bank::Voc, track));
                let begin = self.arg_int(program, 4);
                // Voice files are named through `voc_dat[]`, not db_sounds:
                // `id / VOC_MASK` picks the row, the low 16 bits the sample
                // number. `proc_voc_play` also opens the speaker group.
                match self.voices.file_for(id) {
                    Some(voice) => {
                        if voice.group < 32 {
                            self.state.scene.open_names.insert(voice.group as u32);
                        }
                        self.start_channel(
                            Bank::Voc,
                            track,
                            id,
                            false,
                            volume as i32,
                            begin,
                            Some(voice.file),
                            sounds::SOUND_VOLUME_DEFAULT,
                            Some(voice.group),
                            fade,
                        );
                    }
                    // `play_voc_id` stops the track for an id that names no row
                    // or sample.
                    None => self.stop_channel(Bank::Voc, track, fade),
                }
            }
            PROC_VOC_STOP => {
                let track = self.arg_int(program, 0) - 1;
                let fade = self.arg_int(program, 1).max(0) as u32;
                self.stop_channel(Bank::Voc, track, fade);
            }
            PROC_VOC_WAIT => {
                // `adv_voc_wait(track)`: wait for an ordinary voice on the
                // track to finish (`voc[track].number == 0`). A looping voice
                // is the native exception. The engine releases the park when
                // the backend slot goes idle, and a click cuts the voice.
                if self.state.force_skip.is_some() {
                    return Step::Continue;
                }
                let track = self.arg_int(program, 0) - 1;
                let track = if track < 0 { usize::MAX } else { track as usize };
                if let Some(channel) = self.state.scene.voc.get(track) {
                    if channel.looped && channel.id != 0 {
                        // `save_temp->voc[track].number` is nonzero only for a
                        // looping voice. Ordinary line voices and `proc_voc_play`
                        // both store zero there and therefore wait.
                        return Step::Continue;
                    }
                }
                self.state.wait_state = WaitState::Voice(track);
                return Step::Park;
            }
            PROC_VOC_VOL => {
                let track = self.arg_int(program, 0) - 1;
                let volume = self.arg_int(program, 1);
                let fade = self.arg_int(program, 2).max(0) as u32;
                self.set_channel_volume(Bank::Voc, track, volume, fade);
            }
            PROC_VOC_FX => {
                let effect = self.arg_int(program, 0);
                *self.state.scene.bank_effect_mut(Bank::Voc) = effect;
            }
            PROC_BGV_PLAY => {
                let track = self.arg_int(program, 0) - 1;
                let id = self.arg_int(program, 1);
                let fade = self.arg_int(program, 2).max(0) as u32;
                let volume = kept_volume(self.arg_int(program, 3), self.track_volume(Bank::Bgv, track));
                let begin = self.arg_int(program, 4);
                // BGV shares `voc_dat[]` and `voc.bin` with the voice bank.
                match self.voices.file_for(id) {
                    Some(voice) => self.start_channel(
                        Bank::Bgv,
                        track,
                        id,
                        true,
                        volume as i32,
                        begin,
                        Some(voice.file),
                        SOUND_VOLUME_DEFAULT,
                        Some(voice.group),
                        fade,
                    ),
                    None => self.stop_channel(Bank::Bgv, track, fade),
                }
            }
            PROC_BGV_STOP => {
                let track = self.arg_int(program, 0) - 1;
                let fade = self.arg_int(program, 1).max(0) as u32;
                self.stop_channel(Bank::Bgv, track, fade);
            }
            PROC_BGV_VOL => {
                let track = self.arg_int(program, 0) - 1;
                let volume = self.arg_int(program, 1);
                let fade = self.arg_int(program, 2).max(0) as u32;
                self.set_channel_volume(Bank::Bgv, track, volume, fade);
            }
            PROC_BGV_FX => {
                let effect = self.arg_int(program, 0);
                *self.state.scene.bank_effect_mut(Bank::Bgv) = effect;
            }
            _ => {
                if self.reported_procs.insert(proc) {
                    warn!(
                        "script {}: native built-in {proc} ({}) is not implemented yet",
                        program.name,
                        crate::native_procs::proc_name(proc).unwrap_or("unknown")
                    );
                }
                self.state.wait_state = WaitState::NativeProc(proc);
                return Step::Park;
            }
        }
        Step::Continue
    }

    /// Report a built-in call that received unusable arguments.
    fn error(&mut self, program: &ScriptProgram, name: &str) {
        warn!("script {}: invalid arguments for {name}", program.name);
        self.state.halted = true;
    }

    /// Halt on an unrecoverable script error (the native machine exits).
    fn fault(&mut self) -> Step {
        debug!("script halted by a fault at instruction #{}", self.state.pc);
        self.state.halted = true;
        Step::Park
    }

    fn push(&mut self, value: Value) {
        if self.state.stack.len() < STACK_SIZE {
            self.state.stack.push(value);
        } else {
            warn!("script operand stack overflow");
            self.state.halted = true;
        }
    }

    fn pop(&mut self, _program: &ScriptProgram) -> Option<Value> {
        let value = self.state.stack.pop();
        if value.is_none() {
            warn!(
                "script operand stack underflow at instruction #{}",
                self.state.pc
            );
            self.state.halted = true;
        }
        value
    }
}

/// Script VM: loads `script.bin` and runs the ADV bytecode.
pub struct ScriptVM {
    programs: HashMap<String, ScriptProgram>,
    /// Script id -> file registry (`script_dat[]` of `db_scripts.bin`).
    scripts: ScriptTable,
    current_program: Option<String>,
    interpreter: Interpreter,
    archive_manager: ArchiveManager,
    // Engine system references (set after VM creation)
    render_engine: Option<std::sync::Arc<std::sync::Mutex<crate::render::RenderEngine>>>,
    audio_engine: Option<std::sync::Arc<std::sync::Mutex<crate::audio::AudioEngine>>>,
}

impl ScriptVM {
    /// Get the current wait state
    pub fn wait_state(&self) -> WaitState {
        self.interpreter.state().wait_state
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
        self.interpreter
            .play_frame_sound(track, name, volume, looped, fade_ms);
    }

    /// `stop_frame_sound` of `global.c`: fade out a frame sound track.
    pub fn stop_frame_sound(&mut self, track: usize, fade_ms: u32) {
        self.interpreter.stop_frame_sound(track, fade_ms);
    }

    /// `play_voc` for a `MOT` script.
    pub fn play_frame_voice(&mut self, id: i32, volume: i32) {
        self.interpreter.play_frame_voice(id, volume);
    }

    /// `stop_voc` for a `MOT` script.
    pub fn stop_frame_voice(&mut self) {
        self.interpreter.stop_frame_voice();
    }

    /// Read a member of a game archive (sprite sheets, fonts) for the host
    /// compositor.
    pub fn read_archive_member(&mut self, archive: &str, name: &str) -> Option<Vec<u8>> {
        self.archive_manager.get_file(archive, name)
    }

    /// Image sheet entry of a packed id (`get_cg_info`).
    pub fn image_info(&self, id: i32) -> Option<CgInfo> {
        self.interpreter.cg_info(id)
    }

    /// Display name of a speaker row (`name_dat[id].text`).
    pub fn name_text(&self, id: i32) -> Option<String> {
        self.interpreter.name_text(id)
    }

    /// Text color of a speaker row (`name_dat[id].color`, `0xRRGGBB`).
    pub fn name_color(&self, id: i32) -> Option<u32> {
        self.interpreter.name_color(id)
    }

    /// The speaker registry (`name_dat[]`), for the backlog's face files and
    /// voice groups.
    pub fn name_table(&self) -> &NameTable {
        self.interpreter.name_table()
    }

    /// `stop_voc(-1, 0)`: stop every voice track at once.
    pub fn stop_voc_all(&mut self) {
        self.interpreter.stop_voc_all()
    }

    /// `play_voc_id` for every track of one backlog record message
    /// (`voc_queue_task` case 1).
    pub fn play_voc_group(&mut self, ids: &[i32]) {
        self.interpreter.play_voc_group(ids)
    }

    /// Sound row named `name` (`get_bgm_index` / `get_se_index` and the sheet
    /// row they resolve to), for hosts that play a sound the engine code names
    /// directly instead of through the bytecode.
    pub fn sound_entry(
        &self,
        kind: crate::sounds::SoundKind,
        name: &str,
    ) -> Option<crate::sounds::SoundEntry> {
        self.interpreter.sound_entry(kind, name)
    }

    /// Registration name of an image to its packed id (`get_bg_index` and the
    /// other `get_*_index` helpers of the native image database).
    pub fn image_id(&self, name: &str) -> Option<i32> {
        self.interpreter.cg_id(name)
    }

    /// Member of `archive` whose file name is `file_name`, whatever its
    /// directory is (`bg.bin` keeps the images in numbered folders).
    pub fn resolve_member(&mut self, archive: &str, file_name: &str) -> Option<String> {
        let entries = self.archive_manager.get_archive(archive)?;
        let mut found = None;
        for entry in entries.entries() {
            let base = entry
                .name
                .rsplit_once('\\')
                .map(|(_, base)| base)
                .unwrap_or(entry.name.as_str());
            if base.eq_ignore_ascii_case(file_name) {
                found = Some(entry.name.clone());
                break;
            }
        }
        found
    }

    /// Get mutable reference to state (for internal use)
    pub fn state_mut(&mut self) -> &mut VMState {
        self.interpreter.state_mut()
    }

    /// Get the interpreter state.
    pub fn state(&self) -> &VMState {
        self.interpreter.state()
    }

    /// Set the render engine reference
    pub fn set_render_engine(
        &mut self,
        render_engine: std::sync::Arc<std::sync::Mutex<crate::render::RenderEngine>>,
    ) {
        self.render_engine = Some(render_engine);
    }

    /// Set the audio engine reference
    pub fn set_audio_engine(
        &mut self,
        audio_engine: std::sync::Arc<std::sync::Mutex<crate::audio::AudioEngine>>,
    ) {
        self.audio_engine = Some(audio_engine);
    }

    /// Create a new script VM
    pub async fn new(archive_manager: ArchiveManager) -> Result<Self> {
        let mut vm = Self {
            programs: HashMap::new(),
            scripts: ScriptTable::default(),
            current_program: None,
            interpreter: Interpreter::default(),
            archive_manager,
            render_engine: None,
            audio_engine: None,
        };

        vm.load_script_archive().await?;
        vm.load_script_table();
        vm.load_databases();

        Ok(vm)
    }

    /// Load every member of `script.bin`.
    async fn load_script_archive(&mut self) -> Result<()> {
        let names = match self.archive_manager.list_files("script.bin") {
            Some(names) => names,
            None => return Ok(()),
        };
        info!("Found {} members in script.bin", names.len());

        for name in &names {
            if name.is_empty() || name.ends_with('/') || name.ends_with('\\') {
                continue;
            }
            // The archive reader already undoes the `acp` LZW layer.
            let data = match self.archive_manager.get_file("script.bin", name) {
                Some(data) => data,
                None => continue,
            };
            match self.parse_script(name, &data) {
                Ok(program) => {
                    self.programs.insert(name.clone(), program);
                }
                Err(error) => warn!("cannot parse script {name}: {error:#}"),
            }
        }

        // An instruction pool references the messages of the `*.001` member
        // of the same scene; attach them so `push_mess` resolves locally.
        let code_names: Vec<String> = self
            .programs
            .values()
            .filter(|program| program.pool == PoolKind::Code)
            .map(|program| program.name.clone())
            .collect();
        for name in code_names {
            let sibling = match sibling_message_pool(&name) {
                Some(sibling) => sibling,
                None => continue,
            };
            let messages = match self.programs.get(&sibling) {
                Some(program) => program.messages.clone(),
                None => continue,
            };
            if let Some(program) = self.programs.get_mut(&name) {
                program.messages = messages;
            }
        }

        let code = self
            .programs
            .values()
            .filter(|program| program.pool == PoolKind::Code)
            .count();
        info!(
            "Loaded {} script members ({} instruction pools)",
            self.programs.len(),
            code
        );
        Ok(())
    }

    /// Read `db_scripts.bin` (the `script_dat[]` registry) from `data.bin`.
    fn load_script_table(&mut self) {
        let data = match self.archive_manager.get_file("data.bin", "db_scripts.bin") {
            Some(data) => data,
            None => {
                warn!("data.bin has no db_scripts.bin; script ids stay unresolved");
                return;
            }
        };
        match crate::database::Database::parse(&data)
            .and_then(|database| ScriptTable::from_database(&database))
        {
            Ok(table) => {
                info!("script registry: {} entries", table.len());
                self.scripts = table;
            }
            Err(error) => warn!("cannot read the script registry: {error:#}"),
        }
    }

    /// Load `db_graphics.bin` so image names resolve (`bg_dat[]` etc.).
    fn load_databases(&mut self) {
        self.load_image_registry();
        self.load_script_registry();
        self.load_sound_registry();
    }

    /// `db_graphics.bin`: image names, kinds and gallery metadata.
    fn load_image_registry(&mut self) {
        let Some(data) = self.archive_manager.get_file("data.bin", "db_graphics.bin") else {
            warn!("data.bin has no db_graphics.bin; image names stay unresolved");
            return;
        };
        match crate::database::Database::parse(&data)
            .and_then(|database| CgDatabase::parse(&database))
        {
            Ok(table) => {
                info!("image registry: {} entries", table.entry_count());
                self.interpreter.set_cg_database(table);
            }
            Err(error) => warn!("cannot read the image registry: {error:#}"),
        }
    }

    /// `db_scripts.bin`: the `var_dat[]` and `tween_dat[]` registries.
    fn load_script_registry(&mut self) {
        let Some(data) = self.archive_manager.get_file("data.bin", "db_scripts.bin") else {
            warn!("data.bin has no db_scripts.bin; variables and presets stay unresolved");
            return;
        };
        let database = match crate::database::Database::parse(&data) {
            Ok(database) => database,
            Err(error) => {
                warn!("cannot read db_scripts.bin: {error:#}");
                return;
            }
        };
        let vars = VarTable::parse(&database).unwrap_or_else(|error| {
            warn!("cannot read the variable registry: {error:#}");
            VarTable::default()
        });
        let tweens = TweenTable::parse(&database).unwrap_or_else(|error| {
            warn!("cannot read the animation presets: {error:#}");
            TweenTable::default()
        });
        let names = crate::names::NameTable::parse(&database).unwrap_or_else(|error| {
            warn!("cannot read the speaker registry: {error:#}");
            crate::names::NameTable::default()
        });
        let voices = VoiceTable::parse(&database).unwrap_or_else(|error| {
            warn!("cannot read the voice registry: {error:#}");
            VoiceTable::default()
        });
        info!(
            "script registry: {} variables, {} presets, {} speakers, {} voices",
            vars.len(),
            tweens.len(),
            names.len(),
            voices.len()
        );
        self.interpreter.set_names(names);
        self.interpreter.set_voices(voices);
        self.interpreter.set_script_data(vars, tweens);
    }

    /// `db_sounds.bin`: the `bgm_dat[]`, `amb_dat[]`, `se_dat[]` and
    /// `effect_dat[]` registries that turn built-in ids into asset stems.
    fn load_sound_registry(&mut self) {
        let Some(data) = self.archive_manager.get_file("data.bin", "db_sounds.bin") else {
            warn!("data.bin has no db_sounds.bin; sound ids stay unresolved");
            return;
        };
        let database = match crate::database::Database::parse(&data) {
            Ok(database) => database,
            Err(error) => {
                warn!("cannot read db_sounds.bin: {error:#}");
                return;
            }
        };
        match SoundRegistry::parse(&database) {
            Ok(sounds) => {
                info!(
                    "sound registry: {} BGM, {} ambient, {} SE, {} effects",
                    sounds.bgm.len(),
                    sounds.amb.len(),
                    sounds.se.len(),
                    sounds.effect.len()
                );
                self.interpreter.set_sound_data(sounds);
            }
            Err(error) => warn!("cannot read the sound registry: {error:#}"),
        }
    }

    /// Program name of a script id (`<file>.bin`).
    fn program_name_for(&self, id: u32) -> Option<String> {
        let file = self.scripts.file_for(id)?;
        let name = format!("{file}.bin");
        if self.programs.contains_key(&name) {
            Some(name)
        } else {
            None
        }
    }

    /// Install the host clock of `gettime()`.
    pub fn set_host_clock(&mut self, clock: HostClock) {
        self.interpreter.set_host_clock(clock);
    }

    /// Enter another script file at a byte offset (native `set_scr_env`).
    fn switch_script(&mut self, id: u32, pc: u32) -> bool {
        let name = match self.program_name_for(id) {
            Some(name) => name,
            None => {
                warn!(
                    "script {id} ({}) has no loaded program",
                    self.scripts.file_for(id).unwrap_or("unregistered")
                );
                self.interpreter.state_mut().halted = true;
                return false;
            }
        };
        let jumped = match self.programs.get(&name) {
            Some(program) => self.interpreter.jump_to_offset(program, pc),
            None => false,
        };
        if !jumped {
            return false;
        }
        {
            let state = self.interpreter.state_mut();
            state.script_id = id;
            state.line = 1;
            state.passed.insert(id);
        }
        debug!("script switch: id {id} -> {name} at offset {pc}");
        self.current_program = Some(name);
        true
    }

    /// `save_scene_info` of `lithium.c` at a `proc_call`: advance the ring
    /// cursor and snapshot the working state, with the pc at the instruction
    /// the new script re-enters at.
    fn record_scene_snapshot(&mut self) {
        let Some(program_name) = self.current_program.clone() else {
            return;
        };
        let Some(program) = self.programs.get(&program_name) else {
            return;
        };
        let pc_offset = match program.instructions.get(self.interpreter.state().pc) {
            Some(instruction) => instruction.offset,
            None => return,
        };
        // `save_temp->scene_id = (scene_id + 1) % SCEINFO_MAX;` happens
        // before the snapshot copies it (`save_scene_info`), so a record's
        // `scene` points at the slot that scene re-enters from.
        let scene_id = (self.interpreter.state().scene_id + 1)
            % SaveImage::SCENE_INFO_MAX as i32;
        self.interpreter.state_mut().scene_id = scene_id;
        let snapshot =
            crate::save_state::scene_info_from_state(self.interpreter.state(), pc_offset);
        let state = self.interpreter.state_mut();
        std::sync::Arc::make_mut(&mut state.scene_info).insert(scene_id as u32, snapshot);
        debug!(
            "script {program_name}: scene snapshot {scene_id} recorded at offset {pc_offset}"
        );
    }

    /// `init_save_data` of `lithium.c`: a fresh story records snapshot 0.
    pub fn init_scene_snapshots(&mut self) {
        let Some(program_name) = self.current_program.clone() else {
            return;
        };
        let Some(program) = self.programs.get(&program_name) else {
            return;
        };
        let pc_offset = match program.instructions.get(self.interpreter.state().pc) {
            Some(instruction) => instruction.offset,
            None => return,
        };
        let state = self.interpreter.state();
        let snapshot = crate::save_state::scene_info_from_state(state, pc_offset);
        let state = self.interpreter.state_mut();
        let ring = std::sync::Arc::make_mut(&mut state.scene_info);
        ring.clear();
        state.scene_id = 0;
        ring.insert(0, snapshot);
        debug!("script {program_name}: scene snapshot 0 recorded");
    }

    /// Shared body of the three seek entries: restore the snapshot, re-enter
    /// the script at its pc and arm the force-skip (`load_scene_info` +
    /// `set_scr_env` + `force_skip`).
    fn enter_snapshot(&mut self, slot: u32, skip: SeekTarget) -> bool {
        let Some(snapshot) = self.interpreter.state().scene_info.get(&slot).cloned() else {
            warn!("scene snapshot {slot} was never recorded; the seek is refused");
            return false;
        };
        let script_id = snapshot.scr_env.id;
        let pc_offset = snapshot.scr_env.pc;
        let name = match self.program_name_for(script_id) {
            Some(name) => name,
            None => {
                warn!(
                    "scene snapshot {slot} names script {script_id}, which the registry does not list"
                );
                return false;
            }
        };
        if !self
            .programs
            .get(&name)
            .map(|program| program.offset_index.contains_key(&pc_offset))
            .unwrap_or(false)
        {
            warn!(
                "scene snapshot {slot} pc offset {pc_offset} is not an instruction boundary of {name}"
            );
            return false;
        }
        // `load_scene_info(save_temp, index)` restores everything but the
        // program counter translation, which `switch_script` does.
        crate::save_state::apply_scene_info(&snapshot, self.interpreter.state_mut());
        if !self.switch_script(script_id, pc_offset) {
            return false;
        }
        self.interpreter.state_mut().force_skip = Some(skip);
        info!(
            "seek: scene snapshot {slot} restored, script {script_id} re-enters at offset {pc_offset}, target {skip:?}"
        );
        true
    }

    /// The backlog's replay button (`log_jump_task` + the ADV task's
    /// `log_jump` handling): restore the record's scene snapshot and fast
    /// forward the script until the record's message displays.
    ///
    /// `scene` is the snapshot ring slot the record carries
    /// (`save_temp->log[].scene`), `mess` the packed message id
    /// (`save_temp->log[].mess`).
    pub fn seek_to_message(&mut self, scene: u32, mess: u32) -> bool {
        self.enter_snapshot(scene, SeekTarget::Text(mess))
    }

    /// The control bar's `CB_PREV_MENU` (`text.inc`): rewind to the newest
    /// scene snapshot that predates the last recorded menu pick and replay
    /// the menus up to it.
    pub fn seek_prev_menu(&mut self) -> bool {
        let state = self.interpreter.state();
        let menu_rec_id = state.menu_record_pos as i32;
        let scene_id = state.scene_id;
        let mut target = None;
        for slot in (0..=scene_id).rev() {
            if let Some(snapshot) = state.scene_info.get(&(slot as u32)) {
                if snapshot.menu_rec_id < menu_rec_id {
                    target = Some((slot as u32, snapshot.menu_rec_id.max(1)));
                    break;
                }
            }
        }
        let Some((slot, force_skip_id)) = target else {
            warn!("seek: no scene snapshot predates the last menu pick");
            return false;
        };
        // `force_skip_id = save_temp->menu_rec_id - 1`: replay every menu
        // before the newest pick, then stop at it.
        self.enter_snapshot(slot, SeekTarget::Menu(force_skip_id as u32 - 1))
    }

    /// The control bar's `CB_NEXT_MENU` (`text.inc`): fast forward until the
    /// next menu and stop there for a new pick.
    pub fn seek_next_menu(&mut self) -> bool {
        let state = self.interpreter.state();
        if state.wait_state != WaitState::Click && state.wait_state != WaitState::Page {
            warn!("seek: the story is not parked on a message");
            return false;
        }
        self.interpreter.state_mut().force_skip = Some(SeekTarget::Menu(0));
        info!("seek: fast forwarding to the next menu");
        true
    }

    /// Parse a decompressed script member into its container parts.
    fn parse_script(&self, name: &str, data: &[u8]) -> Result<ScriptProgram> {
        let pool = script_pool::detect(data);
        let mut instructions = Vec::new();
        let mut text_table = Vec::new();
        let mut messages = Vec::new();
        match pool {
            PoolKind::Messages => messages = script_pool::parse_message_pool(data)?,
            PoolKind::Code => {
                let decoded = script_pool::parse_code_pool(data)?;
                instructions = decoded.instructions;
                text_table = decoded.text_table;
            }
            PoolKind::Unknown => {}
        }

        let mut offset_index = HashMap::with_capacity(instructions.len());
        for (index, instruction) in instructions.iter().enumerate() {
            offset_index.insert(instruction.offset, index);
        }

        Ok(ScriptProgram {
            name: name.to_string(),
            pool,
            instructions,
            text_table,
            messages,
            offset_index,
        })
    }

    /// Disassemble one script.
    pub fn disassemble(&self, name: &str) -> Result<String> {
        let program = self
            .programs
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("Script not found: {name}"))?;

        let mut output = String::new();
        output.push_str(&format!("=== Script: {} ===\n", name));
        output.push_str(&format!("container: {:?}\n", program.pool));

        match program.pool {
            PoolKind::Messages => {
                output.push_str(&format!("messages: {}\n", program.messages.len()));
                for (index, text) in program.messages.iter().enumerate() {
                    output.push_str(&format!("{index:04X}: {text}\n"));
                }
            }
            PoolKind::Code => {
                output.push_str(&format!(
                    "instructions: {}, messages: {}, text table: {}\n",
                    program.instructions.len(),
                    program.messages.len(),
                    program.text_table.len()
                ));
                for (index, instruction) in program.instructions.iter().enumerate() {
                    let mut line = format!(
                        "{:04X} {:06X}: {:<12}",
                        index,
                        instruction.offset,
                        instruction.opcode.mnemonic()
                    );
                    for param in &instruction.params {
                        line.push_str(&format!(" {param}"));
                    }
                    if let Some(note) = describe_operand(program, instruction) {
                        line.push_str(&format!("   ; {note}"));
                    }
                    output.push_str(line.trim_end());
                    output.push('\n');
                }
            }
            PoolKind::Unknown => {}
        }

        Ok(output)
    }

    /// Disassemble all loaded scripts
    pub fn disassemble_all(&self) -> Result<String> {
        let mut output = String::new();
        let mut names: Vec<&String> = self.programs.keys().collect();
        names.sort();
        for name in names {
            output.push_str(&self.disassemble(name)?);
            output.push('\n');
        }
        Ok(output)
    }

    /// Load the entry script (main game script)
    pub async fn load_entry_script(&mut self) -> Result<()> {
        // The native engine starts at script id 1 of `db_scripts.bin`.
        if let Some(name) = self.program_name_for(1) {
            self.start_program(&name);
            info!("Loaded entry script: {name} (id 1)");
            return Ok(());
        }

        // Scene flow scripts of the ADV layer, in boot order.
        let entry_names = [
            "z_flow_main.bin",      // Common main flow
            "z_flow_op.bin",        // Opening flow
            "main.bin",
            "start.bin",
            "init.bin",
            "game.bin",
            "scenario.bin",
            "a_prologue_01_01.bin", // Prologue scripts
        ];

        for name in entry_names {
            if self.programs.contains_key(name) {
                self.start_program(name);
                info!("Loaded entry script: {name}");
                return Ok(());
            }
        }

        // Fall back to the first instruction pool in archive order.
        if let Some(name) = self
            .programs
            .values()
            .find(|program| program.pool == PoolKind::Code)
            .map(|program| program.name.clone())
        {
            self.start_program(&name);
            info!("Loaded first available script: {name}");
            return Ok(());
        }

        anyhow::bail!("No script programs loaded")
    }

    /// Start executing a program from its first instruction.
    /// Load one script file by name (`a_prologue_05_10` or
    /// `a_prologue_05_10.bin`). Used by the headless diagnostics to jump
    /// straight at a scene instead of walking the whole flow.
    pub fn load_named_script(&mut self, name: &str) -> Result<()> {
        let stem = name.strip_suffix(".bin").unwrap_or(name);
        let file = format!("{stem}.bin");
        if !self.programs.contains_key(&file) {
            anyhow::bail!("script {file} is not loaded");
        }
        self.start_program(&file);
        info!("Loaded script: {file}");
        Ok(())
    }

    pub fn start_program(&mut self, name: &str) {
        self.interpreter.reset();
        let stem = name.strip_suffix(".bin").unwrap_or(name);
        let id = self.scripts.id_for_file(stem).unwrap_or(0);
        self.interpreter.state_mut().script_id = id;
        self.current_program = Some(name.to_string());
    }

    /// Script registry, when `db_scripts.bin` could be read.
    pub fn scripts(&self) -> &ScriptTable {
        &self.scripts
    }

    /// Raw text of a packed message id (`get_script_mess`:
    /// `script * SCR_LINE_MAX + line`).
    pub fn packed_message_text(&self, mess: u32) -> Option<String> {
        let script = mess / SCR_LINE_MAX;
        let line = (mess % SCR_LINE_MAX) as i32;
        let file = self.scripts.file_for(script)?;
        let program = self.programs.get(&format!("{file}.bin"))?;
        program.message(line).map(|text| text.to_string())
    }

    /// The save checkpoint of the running story (native `save_data`).
    pub fn checkpoint(&self) -> Option<&VMState> {
        self.interpreter.checkpoint()
    }

    /// `proc_auto_save` flag, cleared by the caller that writes the slot.
    pub fn take_auto_save_request(&mut self) -> bool {
        std::mem::take(&mut self.interpreter.state_mut().auto_save_request)
    }

    /// Build the native save image from the checkpoint (`save_game_data` of
    /// `global.c`). `play_time_seconds` is the accumulated play time.
    pub fn save_image(&self, play_time_seconds: u32) -> Result<crate::savefile::SaveImage> {
        let checkpoint = self
            .interpreter
            .checkpoint()
            .ok_or_else(|| anyhow::anyhow!("no script checkpoint to save"))?;
        let program_name = self
            .current_program
            .clone()
            .ok_or_else(|| anyhow::anyhow!("no script is running"))?;
        let program = self
            .programs
            .get(&program_name)
            .ok_or_else(|| anyhow::anyhow!("script {program_name} is not loaded"))?;
        // The image records the byte offset of the instruction the story
        // re-enters at (the native `SCR_ENV.pc`).
        let pc_offset = program
            .instructions
            .get(checkpoint.pc)
            .map(|instruction| instruction.offset)
            .ok_or_else(|| anyhow::anyhow!("checkpoint pc {} is out of range", checkpoint.pc))?;
        Ok(crate::save_state::save_image_from_state(
            checkpoint,
            pc_offset,
            play_time_seconds,
        ))
    }

    /// Re-enter the story from a save image (`load_game_data` + the ADV
    /// task's `load_game_state`): restore the state and point the interpreter
    /// at the recorded script and pc.
    pub fn restore_from_image(&mut self, image: &crate::savefile::SaveImage) -> Result<()> {
        let script_id = image.scr_env.id;
        let name = self
            .program_name_for(script_id)
            .ok_or_else(|| anyhow::anyhow!("save names script id {script_id}, which the registry does not list"))?;
        let pc_offset = image.scr_env.pc;
        if !self
            .programs
            .get(&name)
            .map(|program| program.offset_index.contains_key(&pc_offset))
            .unwrap_or(false)
        {
            anyhow::bail!("save pc offset {pc_offset} is not an instruction boundary of {name}");
        }

        // The message pool lookup the history restore re-expands bodies with.
        let programs = &self.programs;
        let scripts = &self.scripts;
        let messages = |mess: u32| -> Option<String> {
            let script = mess / SCR_LINE_MAX;
            let line = (mess % SCR_LINE_MAX) as i32;
            let file = scripts.file_for(script)?;
            let program = programs.get(&format!("{file}.bin"))?;
            program.message(line).map(|text| text.to_string())
        };

        let mut state = VMState::default();
        crate::save_state::apply_save_image(image, &mut state, &messages)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        // The registries the image does not carry are system data
        // (`SYSTEMDATA`), which survives a load in the native engine too.
        let live = self.interpreter.state();
        state.globals = live.globals.clone();
        state.game_clear = live.game_clear;
        state.open_credit = live.open_credit;
        state.open_bgm = live.open_bgm.clone();
        state.scene.unlocked_cgs = live.scene.unlocked_cgs.clone();
        state.scene.unlocked_scenes = live.scene.unlocked_scenes.clone();
        state.scene.open_names = live.scene.open_names.clone();

        *self.interpreter.state_mut() = state;
        if !self.switch_script(script_id, pc_offset) {
            anyhow::bail!("save names script id {script_id}, which cannot be entered");
        }
        // A subsequent save writes the same point the image recorded.
        let checkpoint = self.interpreter.state().clone();
        self.interpreter.set_checkpoint(checkpoint);
        info!(
            "script {}: restored at offset {pc_offset}",
            image.scr_env.id
        );
        Ok(())
    }

    /// Name of the program being executed.
    pub fn current_program(&self) -> Option<&str> {
        self.current_program.as_deref()
    }

    /// Update VM state (execute instructions)
    pub async fn update(&mut self) -> Result<()> {
        // The menu task fades its frames in while the script is parked on
        // `proc_menu`, so its clock runs on every frame. A pick made on the
        // way applies when `task->phase 3` finished fading the frames out.
        {
            let state = self.interpreter.state_mut();
            state.scene.menu.tick(FRAME_MS);
            // `layer_trans_task` advances the live layer interpolations.
            state.scene.cg.tick_trans(FRAME_MS as u32);
            // The notice and the place banner run on their own clocks; the
            // notice ends when its fade out finished.
            if let Some(notice) = state.scene.notice.as_mut() {
                notice.elapsed_ms = notice.elapsed_ms.saturating_add(FRAME_MS as u32);
            }
            if state
                .scene
                .notice
                .as_ref()
                .map(crate::scene::NoticeBanner::finished)
                .unwrap_or(false)
            {
                state.scene.notice = None;
            }
            if let Some(place) = state.scene.place.as_mut() {
                place.elapsed_ms = place.elapsed_ms.saturating_add(FRAME_MS as u32);
            }
            if state
                .scene
                .place
                .as_ref()
                .map(crate::scene::PlaceBanner::finished)
                .unwrap_or(false)
            {
                state.scene.place = None;
            }
        }
        if self.interpreter.state().wait_state == WaitState::Choice
            && self.interpreter.state().scene.menu.close_finished()
        {
            let name = self.current_program.clone();
            if let Some(name) = name {
                if let Some(program) = self.programs.get(&name) {
                    self.interpreter.finish_menu_close(program);
                }
            }
        }

        // The native loop runs `while(inst())`; bound the work per frame so a
        // long jump loop cannot stall the host, and allow a script to chain
        // into another script within the same frame.
        const MAX_STEPS_PER_FRAME: usize = 2000;
        const MAX_SWITCHES_PER_FRAME: usize = 32;

        // Timed waits count down in milliseconds; the frame that reaches zero
        // still only releases the script for the next one.
        let timer = self.interpreter.state().timer_ms;
        if timer > 0 {
            let state = self.interpreter.state_mut();
            state.timer_ms = timer.saturating_sub(FRAME_MS);
            if state.timer_ms == 0 && matches!(state.wait_state, WaitState::Time(_)) {
                state.wait_state = WaitState::None;
            }
            return Ok(());
        }

        for _ in 0..MAX_SWITCHES_PER_FRAME {
            let name = match &self.current_program {
                Some(name) => name.clone(),
                None => return Ok(()),
            };
            let outcome = match self.programs.get(&name) {
                Some(program) => self.interpreter.run(program, MAX_STEPS_PER_FRAME),
                None => return Ok(()),
            };
            match outcome {
                RunOutcome::Idle => return Ok(()),
                RunOutcome::Switch { id, pc } => {
                    if !self.switch_script(id, pc) {
                        self.interpreter.state_mut().pending_scene_snapshot = false;
                        return Ok(());
                    }
                    // `proc_call` records the scene snapshot of
                    // `lithium.c save_scene_info` once `set_scr_env` landed.
                    if self.interpreter.state_mut().take_pending_scene_snapshot() {
                        self.record_scene_snapshot();
                    }
                }
            }
        }
        Ok(())
    }

    // Input handlers
    pub fn handle_key_down(&mut self, key: KeyCode) {
        if self.interpreter.state().wait_state == WaitState::Choice {
            // `ev_adv_menu` walks the cursor with the arrows and selects with
            // the decide key.
            match key.0 {
                WinitKeyCode::ArrowUp | WinitKeyCode::ArrowLeft => {
                    self.interpreter.menu_move(-1);
                }
                WinitKeyCode::ArrowDown | WinitKeyCode::ArrowRight => {
                    self.interpreter.menu_move(1);
                }
                WinitKeyCode::Enter | WinitKeyCode::NumpadEnter | WinitKeyCode::Space => {
                    self.menu_confirm();
                }
                _ => {}
            }
            return;
        }
        self.interpreter.advance();
    }

    /// Clear a requested movie mode and release the script, which is what a
    /// host does once the movie it played has finished. Returns `true` when a
    /// movie was pending.
    pub fn finish_movie_mode(&mut self) -> bool {
        let state = self.interpreter.state_mut();
        if state.scene.mode_request.is_none() || state.wait_state != WaitState::Movie {
            return false;
        }
        state.scene.mode_request = None;
        state.wait_state = WaitState::None;
        true
    }

    /// Pick an entry of the awaiting choice menu, 0 being the top one.
    pub fn select_option(&mut self, index: usize) -> bool {
        let Some(name) = self.current_program.clone() else {
            return false;
        };
        let Some(program) = self.programs.get(&name) else {
            return false;
        };
        self.interpreter.select_option(program, index)
    }

    /// Move the open menu's cursor by `delta` rows.
    pub fn menu_move(&mut self, delta: isize) -> Option<usize> {
        self.interpreter.menu_move(delta)
    }

    /// Activate the hovered or cursor entry of the open menu.
    pub fn menu_confirm(&mut self) -> bool {
        let Some(name) = self.current_program.clone() else {
            return false;
        };
        let Some(program) = self.programs.get(&name) else {
            return false;
        };
        self.interpreter.menu_confirm(program)
    }

    /// Track the mouse over the open menu.
    pub fn menu_hover(&mut self, x: f32, y: f32) -> Option<usize> {
        self.interpreter.menu_hover(x, y)
    }

    /// Press and release the left button on the open menu.
    pub fn menu_click(&mut self, x: f32, y: f32) -> bool {
        let Some(name) = self.current_program.clone() else {
            return false;
        };
        let Some(program) = self.programs.get(&name) else {
            return false;
        };
        self.interpreter.menu_click(program, x, y)
    }

    pub fn handle_key_up(&mut self, _key: KeyCode) {}

    pub fn handle_mouse_move(&mut self, x: f32, y: f32) {
        self.interpreter.menu_hover(x, y);
    }

    pub fn handle_mouse_down(&mut self, _button: InputMouseButton, x: f32, y: f32) {
        if self.interpreter.state().wait_state == WaitState::Choice {
            // `EV_LB_DOWN` arms the entry and shows the pressed pattern; the
            // release decides whether the click counts.
            self.interpreter.state_mut().scene.menu.press(x, y);
            return;
        }
        self.interpreter.advance();
    }

    pub fn handle_mouse_up(&mut self, _button: InputMouseButton, x: f32, y: f32) {
        self.menu_click(x, y);
    }

    pub fn handle_touch_start(&mut self, _id: u64, x: f32, y: f32) {
        if self.interpreter.state().wait_state == WaitState::Choice {
            self.interpreter.state_mut().scene.menu.press(x, y);
            return;
        }
        self.interpreter.advance();
    }

    pub fn handle_touch_move(&mut self, _id: u64, x: f32, y: f32) {
        self.interpreter.menu_hover(x, y);
    }

    pub fn handle_touch_end(&mut self, _id: u64, x: f32, y: f32) {
        self.menu_click(x, y);
    }

    /// Check if the engine should exit
    pub fn should_exit(&self) -> bool {
        self.interpreter.state().halted
    }

    /// Prepare render commands for the render engine
    pub fn prepare_render_commands(&self) -> RenderCommands {
        RenderCommands {
            sprites: Vec::new(),
            backgrounds: Vec::new(),
            text: None,
            choices: Vec::new(),
            transitions: Vec::new(),
        }
    }
}

/// `*.bin` -> `*.001` sibling name of the same scene.
fn sibling_message_pool(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".bin")?;
    Some(format!("{stem}.001"))
}

fn ordering_to_int(ordering: std::cmp::Ordering) -> i32 {
    match ordering {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

/// Typed comparison of two stack values, matching `inst_cmp_*`.
fn compare_values(lhs: Value, rhs: Value, program: &ScriptProgram) -> i32 {
    match (lhs, rhs) {
        (Value::Int(lhs), Value::Float(rhs)) => ordering_to_int(
            (lhs as f32)
                .partial_cmp(&rhs)
                .unwrap_or(std::cmp::Ordering::Greater),
        ),
        (Value::Float(lhs), _) => ordering_to_int(
            lhs.partial_cmp(&rhs.to_float(program))
                .unwrap_or(std::cmp::Ordering::Greater),
        ),
        (Value::Text(_), _) | (Value::Mess(_), _) => {
            ordering_to_int(lhs.as_str(program).cmp(rhs.as_str(program)))
        }
        (Value::Int(lhs), _) => ordering_to_int(lhs.cmp(&rhs.to_int(program))),
    }
}

/// Arithmetic shared by `add`/`sub`/`mul`/`div`/`mod`, matching the native
/// int/float promotion rules. `None` reports a division by zero.
fn arith(opcode: Opcode, lhs: Value, rhs: Value, program: &ScriptProgram) -> Option<Value> {
    // An int left operand promotes to float when the right operand is a float;
    // a float left operand always produces a float.
    let promote = match lhs {
        Value::Float(_) => true,
        Value::Int(_) => matches!(rhs, Value::Float(_)),
        _ => false,
    };
    if promote {
        let lhs = lhs.to_float(program);
        let rhs = rhs.to_float(program);
        let value = match opcode {
            Opcode::Add => lhs + rhs,
            Opcode::Sub => lhs - rhs,
            Opcode::Mul => lhs * rhs,
            Opcode::Div => {
                if rhs == 0.0 {
                    return None;
                }
                lhs / rhs
            }
            _ => {
                if rhs == 0.0 {
                    return None;
                }
                lhs % rhs
            }
        };
        return Some(Value::Float(value));
    }

    let lhs = lhs.to_int(program);
    let rhs = rhs.to_int(program);
    let value = match opcode {
        Opcode::Add => lhs.wrapping_add(rhs),
        Opcode::Sub => lhs.wrapping_sub(rhs),
        Opcode::Mul => lhs.wrapping_mul(rhs),
        Opcode::Div => {
            if rhs == 0 {
                return None;
            }
            lhs.wrapping_div(rhs)
        }
        _ => {
            if rhs == 0 {
                return None;
            }
            lhs.wrapping_rem(rhs)
        }
    };
    Some(Value::Int(value))
}

/// Human readable note for an operand that indexes a pool.
fn describe_operand(program: &ScriptProgram, instruction: &Instruction) -> Option<String> {
    let param = *instruction.params.first()?;
    match instruction.opcode {
        Opcode::PushMess | Opcode::Text | Opcode::Option => program
            .message(param)
            .map(|text| format!("\"{}\"", truncate(text, 48))),
        Opcode::PushText => program
            .text_table
            .get(param.max(0) as usize)
            .map(|text| format!("\"{}\"", truncate(text, 48))),
        _ => None,
    }
}

fn truncate(text: &str, limit: usize) -> String {
    let mut out: String = text.chars().take(limit).collect();
    if text.chars().count() > limit {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a code pool byte stream from `(opcode, params)` pairs.
    fn code_bytes(instructions: &[(Opcode, &[i32])]) -> Vec<u8> {
        let mut code = Vec::new();
        for (opcode, params) in instructions {
            code.push(opcode.code());
            for param in *params {
                code.extend_from_slice(&param.to_le_bytes());
            }
        }
        code
    }

    fn program(code: &[u8], messages: &[&str]) -> ScriptProgram {
        let mut blob = Vec::new();
        blob.extend_from_slice(script_pool::CODE_MAGIC);
        blob.extend_from_slice(&(code.len() as u32).to_le_bytes());
        blob.extend_from_slice(&0u32.to_le_bytes());
        blob.extend_from_slice(&0u32.to_le_bytes());
        blob.extend_from_slice(&(messages.len() as u32).to_le_bytes());
        blob.extend_from_slice(code);

        let pool = script_pool::parse_code_pool(&blob).unwrap();
        let mut offset_index = HashMap::new();
        for (index, instruction) in pool.instructions.iter().enumerate() {
            offset_index.insert(instruction.offset, index);
        }
        ScriptProgram {
            name: "test.bin".to_string(),
            pool: PoolKind::Code,
            instructions: pool.instructions,
            text_table: pool.text_table,
            messages: messages.iter().map(|text| text.to_string()).collect(),
            offset_index,
        }
    }

    #[test]
    fn sibling_names_pair_bin_with_001() {
        assert_eq!(
            sibling_message_pool("a_prologue_01_01.bin"),
            Some("a_prologue_01_01.001".to_string())
        );
        assert_eq!(sibling_message_pool("a_prologue_01_01.001"), None);
    }

    #[test]
    fn arithmetic_runs_on_the_stack_machine() {
        // push_int 6; push_int 7; mul; push_mess 0
        let code = code_bytes(&[
            (Opcode::PushInt, &[6]),
            (Opcode::PushInt, &[7]),
            (Opcode::Mul, &[]),
            (Opcode::PushMess, &[0]),
        ]);
        let program = program(&code, &["42"]);
        let mut interpreter = Interpreter::default();
        interpreter.run(&program, 100);
        assert_eq!(
            interpreter.state().stack.to_vec(),
            vec![Value::Int(42), Value::Mess(0)]
        );
        assert!(interpreter.state().halted);
        assert_eq!(interpreter.state().wait_state, WaitState::Finished);
    }

    #[test]
    fn jmpz_skips_the_taken_branch() {
        // Offsets: push_int 0 at 0, jmpz at 5, push_int 1 at 10, push_int 99
        // at 15.
        let code = code_bytes(&[
            (Opcode::PushInt, &[0]),
            (Opcode::JumpIfZero, &[15]),
            (Opcode::PushInt, &[1]),
            (Opcode::PushInt, &[99]),
        ]);
        let program = program(&code, &[]);
        let mut interpreter = Interpreter::default();
        interpreter.run(&program, 100);
        // A zero condition jumps over the first branch value.
        assert_eq!(interpreter.state().stack.to_vec(), vec![Value::Int(99)]);
    }

    #[test]
    fn text_parks_the_interpreter_until_advanced() {
        let code = code_bytes(&[
            (Opcode::PushInt, &[1]),
            (Opcode::Text, &[0]),
            (Opcode::Page, &[]),
            (Opcode::Return, &[]),
        ]);
        let program = program(&code, &["hello"]);
        let mut interpreter = Interpreter::default();
        interpreter.run(&program, 100);
        assert_eq!(interpreter.state().wait_state, WaitState::Click);
        assert_eq!(interpreter.state().displayed, Some(0));

        interpreter.advance();
        assert_eq!(interpreter.state().wait_state, WaitState::None);
        interpreter.run(&program, 100);
        assert_eq!(interpreter.state().wait_state, WaitState::Page);
        interpreter.advance();
        // The stack is empty, so `ret` finishes the script.
        interpreter.run(&program, 100);
        assert!(interpreter.state().halted);
    }

    #[test]
    fn call_and_return_round_trip() {
        // 0: jmp 12; 5: push_int 5 (body); 10: pop_ret; 11: ret;
        // 12: call 5; 17: push_ret.
        let code = code_bytes(&[
            (Opcode::Jump, &[12]),
            (Opcode::PushInt, &[5]),
            (Opcode::PopRet, &[]),
            (Opcode::Return, &[]),
            (Opcode::Call, &[5]),
            (Opcode::PushRet, &[]),
        ]);
        let program = program(&code, &[]);
        let mut interpreter = Interpreter::default();
        interpreter.run(&program, 100);
        // The body moves its result through the return slot, so only the
        // pushed return value is left after the call.
        assert_eq!(interpreter.state().stack.to_vec(), vec![Value::Int(5)]);
        assert!(interpreter.state().halted);
    }

    #[test]
    fn int_comparison_with_float_promotes() {
        let program = program(&[], &[]);
        assert_eq!(compare_values(Value::Int(2), Value::Float(2.0), &program), 0);
        assert_eq!(compare_values(Value::Int(2), Value::Float(3.5), &program), -1);
    }

    #[test]
    fn message_values_compare_by_text() {
        let program = program(&[], &["abc", "abd"]);
        assert_eq!(compare_values(Value::Mess(0), Value::Mess(1), &program), -1);
        assert!(Value::Mess(0).to_bool(&program));
    }

    #[test]
    fn parse_c_int_matches_strtol_prefixes() {
        assert_eq!(parse_c_int("42abc"), Some(42));
        assert_eq!(parse_c_int("0x10"), Some(16));
        assert_eq!(parse_c_int("-7"), Some(-7));
        assert_eq!(parse_c_int(""), Some(0));
    }

    #[test]
    fn proc_menu_opens_the_menu_and_confirm_returns_the_entry() {
        // push_int 7; option(mess 0, target 0); proc_menu; ret
        let code = code_bytes(&[
            (Opcode::PushInt, &[7]),
            (Opcode::Option, &[0, 0]),
            (Opcode::Proc, &[PROC_MENU as i32]),
            (Opcode::Return, &[]),
        ]);
        let program = program(&code, &["first"]);
        let mut interpreter = Interpreter::default();
        interpreter.run(&program, 100);
        assert_eq!(interpreter.state().wait_state, WaitState::Choice);
        let menu = &interpreter.state().scene.menu;
        assert!(menu.open);
        assert_eq!(menu.items.len(), 1);
        assert_eq!(menu.items[0].text, "first");
        assert_eq!(menu.cursor, Some(0));

        assert!(interpreter.menu_confirm(&program));
        // The pick starts `task->phase 3`; the script stays parked until the
        // frames faded out.
        assert_eq!(interpreter.state().wait_state, WaitState::Choice);
        assert!(interpreter.state().scene.menu.is_closing());
        interpreter.state_mut().scene.menu.tick(300);
        assert!(interpreter.finish_menu_close(&program));
        assert_eq!(interpreter.state().wait_state, WaitState::None);
        assert!(!interpreter.state().scene.menu.open);
        assert_eq!(interpreter.state().scene.var(VAR_SELECT), 7);
        assert_eq!(interpreter.state().menu_record, vec![0]);
    }

    #[test]
    fn menu_cursor_selects_a_later_entry() {
        // push_int 3; option(0,0); push_int 5; option(1,0); proc_menu; ret
        let code = code_bytes(&[
            (Opcode::PushInt, &[3]),
            (Opcode::Option, &[0, 0]),
            (Opcode::PushInt, &[5]),
            (Opcode::Option, &[1, 0]),
            (Opcode::Proc, &[PROC_MENU as i32]),
            (Opcode::Return, &[]),
        ]);
        let program = program(&code, &["first", "second"]);
        let mut interpreter = Interpreter::default();
        interpreter.run(&program, 100);
        assert_eq!(interpreter.state().scene.menu.items.len(), 2);
        assert_eq!(interpreter.menu_move(1), Some(1));
        assert!(interpreter.menu_confirm(&program));
        interpreter.state_mut().scene.menu.tick(300);
        assert!(interpreter.finish_menu_close(&program));
        assert_eq!(interpreter.state().scene.var(VAR_SELECT), 5);
        assert_eq!(interpreter.state().menu_record, vec![1]);
    }

    #[test]
    fn option_entries_past_the_menu_limit_are_dropped() {
        let mut shapes: Vec<(Opcode, Vec<i32>)> = Vec::new();
        for index in 0..(ADV_MENU_MAX + 2) {
            shapes.push((Opcode::PushInt, vec![index as i32]));
            shapes.push((Opcode::Option, vec![0, 0]));
        }
        let borrowed: Vec<(Opcode, &[i32])> = shapes
            .iter()
            .map(|(opcode, params)| (*opcode, params.as_slice()))
            .collect();
        let code = code_bytes(&borrowed);
        let program = program(&code, &["entry"]);
        let mut interpreter = Interpreter::default();
        interpreter.run(&program, 100);
        assert_eq!(interpreter.state().options.len(), ADV_MENU_MAX);
    }

    #[test]
    fn division_by_zero_is_reported() {
        let program = program(&[], &[]);
        assert_eq!(arith(Opcode::Div, Value::Int(1), Value::Int(0), &program), None);
    }
    #[test]
    fn negative_local_offsets_read_call_arguments() {
        // main: f(42) with f() { enter 0; push_lvar -4; leave; ret }
        let code = code_bytes(&[
            (Opcode::PushInt, &[42]),
            (Opcode::PushInt, &[1]),
            (Opcode::Call, &[20]),
            (Opcode::PopN, &[2]),
            (Opcode::Enter, &[0]),
            (Opcode::PushLocal, &[-4]),
            (Opcode::Leave, &[]),
            (Opcode::Return, &[]),
        ]);
        let program = program(&code, &[]);
        let mut interpreter = Interpreter::default();
        interpreter.run(&program, 5);
        // The argument sits four slots below the frame base (`bp-4`).
        assert_eq!(interpreter.state().stack.last(), Some(&Value::Int(42)));
    }

    #[test]
    fn popped_slots_stay_available_for_leave() {
        let mut stack = OperandStack::default();
        stack.push(Value::Int(7));
        stack.push(Value::Int(8));
        assert_eq!(stack.pop(), Some(Value::Int(8)));
        // `leave` re-exposes the slot by assigning the pointer.
        stack.truncate(2);
        assert_eq!(stack.len(), 2);
        assert_eq!(stack.get(1), Some(&Value::Int(8)));
    }

    /// Run a parked interpreter until it parks again or finishes, clearing
    /// the click / page wait like the host's advance does.
    fn run_to_park(interpreter: &mut Interpreter, program: &ScriptProgram) {
        for _ in 0..100 {
            let outcome = interpreter.run(program, 100);
            let (halted, wait, timer) = {
                let state = interpreter.state();
                (state.halted, state.wait_state, state.timer_ms)
            };
            if halted || (outcome == RunOutcome::Idle && wait != WaitState::None) {
                return;
            }
            if matches!(wait, WaitState::Click | WaitState::Page) {
                interpreter.advance();
                continue;
            }
            if timer > 0 {
                let state = interpreter.state_mut();
                state.timer_ms = 0;
                if matches!(state.wait_state, WaitState::Time(_)) {
                    state.wait_state = WaitState::None;
                }
            }
        }
    }

    #[test]
    fn seek_to_message_skips_to_the_target_line() {
        // text 0; text 1; text 2 — the seek replays the first two silently
        // and parks on the third (`adv_inst_text` skip branch).
        let code = code_bytes(&[
            (Opcode::Text, &[0]),
            (Opcode::Text, &[1]),
            (Opcode::Text, &[2]),
        ]);
        let program = program(&code, &["one", "two", "three"]);
        let mut interpreter = Interpreter::default();
        let target = 0 * SCR_LINE_MAX + 2;
        interpreter.state_mut().force_skip = Some(SeekTarget::Text(target));
        run_to_park(&mut interpreter, &program);

        let state = interpreter.state();
        // The park is the target message.
        assert_eq!(state.displayed, Some(2));
        assert_eq!(state.wait_state, WaitState::Click);
        // The seek ended on the target line.
        assert_eq!(state.force_skip, None);
        // Every replayed line entered the history, the target last.
        assert_eq!(state.scene.log.len(), 3);
        assert_eq!(state.scene.log[0].mess, 0);
        assert_eq!(state.scene.log[1].mess, 1);
        assert_eq!(state.scene.log[2].mess, 2);
        assert_eq!(state.scene.log[2].body, "three");
        // The voices of the replayed lines did not start.
        assert!(state.scene.text.voc.is_empty());
    }

    #[test]
    fn seek_to_message_stops_the_seek_when_the_target_shows() {
        let code = code_bytes(&[(Opcode::Text, &[0]), (Opcode::Text, &[1])]);
        let program = program(&code, &["one", "two"]);
        let mut interpreter = Interpreter::default();
        let target = 0 * SCR_LINE_MAX + 0;
        interpreter.state_mut().force_skip = Some(SeekTarget::Text(target));
        run_to_park(&mut interpreter, &program);
        let state = interpreter.state();
        assert_eq!(state.displayed, Some(0));
        assert_eq!(state.force_skip, None);
        // The target line is displayed, not replayed.
        assert_eq!(state.scene.text.body, "one");
        assert_eq!(state.scene.log.len(), 1);
    }

    #[test]
    fn seek_to_menu_replays_the_recorded_pick() {
        // option(id 7, target 0) / option(id 9, target 0); proc_menu; text 0
        // (the target line after the menu).
        let code = code_bytes(&[
            (Opcode::PushInt, &[7]),
            (Opcode::Option, &[0, 0]),
            (Opcode::PushInt, &[9]),
            (Opcode::Option, &[1, 0]),
            (Opcode::Proc, &[PROC_MENU as i32]),
            (Opcode::Text, &[0]),
        ]);
        let program = program(&code, &["first", "second", "after"]);
        let mut interpreter = Interpreter::default();
        // A snapshot rewound the history to cursor 1: the first menu's pick
        // (slot 0) is behind the cursor, this menu's original pick (slot 1,
        // the second entry) is what the replay reads.
        interpreter.state_mut().menu_record = vec![0, 1];
        interpreter.state_mut().menu_record_pos = 1;
        let target = 0 * SCR_LINE_MAX + 0;
        interpreter.state_mut().force_skip = Some(SeekTarget::Text(target));
        run_to_park(&mut interpreter, &program);

        let state = interpreter.state();
        // The seek auto-picked the recorded entry and kept running to the
        // target message.
        assert_eq!(state.scene.var(VAR_SELECT), 9);
        assert_eq!(state.ret, Value::Int(9));
        assert_eq!(state.menu_record, vec![0, 1]);
        assert_eq!(state.menu_record_pos, 2);
        assert_eq!(state.displayed, Some(0));
        assert_eq!(state.force_skip, None);
    }

    #[test]
    fn seek_prev_menu_stops_at_the_recorded_menu() {
        // The same menu shape, but the seek wants the menu back: the port
        // arms `SeekTarget::Menu(rec_id)` and the pick re-runs it.
        let code = code_bytes(&[
            (Opcode::PushInt, &[7]),
            (Opcode::Option, &[0, 0]),
            (Opcode::PushInt, &[9]),
            (Opcode::Option, &[1, 0]),
            (Opcode::Proc, &[PROC_MENU as i32]),
            (Opcode::Return, &[]),
        ]);
        let program = program(&code, &["first", "second"]);
        let mut interpreter = Interpreter::default();
        // The rewind: cursor 1 of a two-pick history. `force_skip_id = 1`
        // matches the cursor at this menu, so it shows for a new pick.
        interpreter.state_mut().menu_record = vec![0, 1];
        interpreter.state_mut().menu_record_pos = 1;
        interpreter.state_mut().force_skip = Some(SeekTarget::Menu(1));
        interpreter.run(&program, 100);
        let state = interpreter.state();
        assert_eq!(state.wait_state, WaitState::Choice);
        assert_eq!(state.force_skip, None);
        // The history cursor rewound to the shown menu.
        assert_eq!(state.menu_record_pos, 1);
    }

    #[test]
    fn seek_next_menu_stops_at_the_next_menu() {
        let code = code_bytes(&[
            (Opcode::PushInt, &[7]),
            (Opcode::Option, &[0, 0]),
            (Opcode::Proc, &[PROC_MENU as i32]),
        ]);
        let program = program(&code, &["first"]);
        let mut interpreter = Interpreter::default();
        interpreter.state_mut().force_skip = Some(SeekTarget::Menu(0));
        interpreter.run(&program, 100);
        let state = interpreter.state();
        assert_eq!(state.wait_state, WaitState::Choice);
        assert_eq!(state.force_skip, None);
    }

    #[test]
    fn seek_skips_waits_pages_and_notices() {
        // text 0 (the seek target); proc_wait 1000; text 1; page; proc_notice
        let code = code_bytes(&[
            (Opcode::Text, &[0]),
            (Opcode::PushInt, &[1000]),
            (Opcode::PushInt, &[1]),
            (Opcode::Proc, &[PROC_WAIT as i32]),
            (Opcode::Text, &[1]),
            (Opcode::Page, &[]),
            (Opcode::PushInt, &[0]),
            (Opcode::PushInt, &[500]),
            (Opcode::PushInt, &[0]),
            (Opcode::PushInt, &[3]),
            (Opcode::Proc, &[PROC_NOTICE as i32]),
        ]);
        let program = program(&code, &["one", "two"]);
        let mut interpreter = Interpreter::default();
        let target = 0 * SCR_LINE_MAX + 1;
        interpreter.state_mut().force_skip = Some(SeekTarget::Text(target));
        run_to_park(&mut interpreter, &program);
        let state = interpreter.state();
        assert_eq!(state.displayed, Some(1));
        assert_eq!(state.force_skip, None);
        assert_eq!(state.wait_state, WaitState::Click);
        assert_eq!(state.timer_ms, 0);
    }

    #[test]
    fn backlog_records_carry_the_scene_cursor() {
        let code = code_bytes(&[(Opcode::Text, &[0])]);
        let program = program(&code, &["one"]);
        let mut interpreter = Interpreter::default();
        interpreter.state_mut().scene_id = 5;
        interpreter.run(&program, 100);
        // `save_temp->text.scene = save_temp->scene_id` ties the record to
        // the snapshot ring slot, not the script id.
        assert_eq!(interpreter.state().scene.log[0].scene, 5);
    }

    #[test]
    fn se_wait_parks_for_ordinary_effects_but_not_looping_ones() {
        // push_int 1 (track 1); push_int 1 (count); proc_se_wait
        let code = code_bytes(&[
            (Opcode::PushInt, &[1]),
            (Opcode::PushInt, &[1]),
            (Opcode::Proc, &[PROC_SE_WAIT as i32]),
            (Opcode::PushInt, &[0]),
        ]);
        let program = program(&code, &[]);
        let mut interpreter = Interpreter::default();
        interpreter.run(&program, 100);
        assert_eq!(interpreter.state().wait_state, WaitState::Se(0));

        // A looping effect carries a nonzero `number` in `save_temp->se` and
        // returns a single-frame wait instead of parking on the backend.
        let mut looping = Interpreter::default();
        looping
            .state_mut()
            .scene
            .se
            .resize(20, Default::default());
        looping.state_mut().scene.se[0].id = 44;
        looping.state_mut().scene.se[0].looped = true;
        looping.state_mut().scene.se[0].playing = true;
        looping.run(&program, 100);
        assert!(matches!(looping.state().wait_state, WaitState::Time(_)));
    }

    #[test]
    fn voc_wait_parks_for_ordinary_voices_but_not_looping_ones() {
        // push_int 1 (track 1); push_int 1 (count); proc_voc_wait
        let code = code_bytes(&[
            (Opcode::PushInt, &[1]),
            (Opcode::PushInt, &[1]),
            (Opcode::Proc, &[PROC_VOC_WAIT as i32]),
            (Opcode::PushInt, &[0]),
        ]);
        let program = program(&code, &[]);
        let mut interpreter = Interpreter::default();
        interpreter.run(&program, 100);
        // The channel has no script id, so the line voice waits for the
        // backend to finish it.
        assert_eq!(interpreter.state().wait_state, WaitState::Voice(0));

        // `proc_voc_play` is also non-looping, so its native `number` is zero
        // and the wait applies just as it does to a text voice.
        let mut ordinary = Interpreter::default();
        ordinary
            .state_mut()
            .scene
            .voc
            .resize(VOC_TRACKS, Default::default());
        ordinary.state_mut().scene.voc[0].id = 44;
        ordinary.state_mut().scene.voc[0].playing = true;
        ordinary.run(&program, 100);
        assert_eq!(ordinary.state().wait_state, WaitState::Voice(0));
        ordinary.advance();
        assert!(!ordinary.state().scene.voc[0].playing);

        let mut looping = Interpreter::default();
        looping
            .state_mut()
            .scene
            .voc
            .resize(VOC_TRACKS, Default::default());
        looping.state_mut().scene.voc[0].id = 44;
        looping.state_mut().scene.voc[0].looped = true;
        looping.run(&program, 100);
        // Only a looping voice has a nonzero native `number` and skips the wait.
        assert_ne!(looping.state().wait_state, WaitState::Voice(0));
    }

    #[test]
    fn vt_watches_the_asked_track_until_the_position() {
        // push_int 800 (time); push_int 2 (track 2); push_int 2; proc_vt
        let code = code_bytes(&[
            (Opcode::PushInt, &[2]),
            (Opcode::PushInt, &[800]),
            (Opcode::PushInt, &[2]),
            (Opcode::Proc, &[PROC_VT as i32]),
            (Opcode::PushInt, &[0]),
        ]);
        let program = program(&code, &[]);
        let mut interpreter = Interpreter::default();
        interpreter.run(&program, 100);
        assert_eq!(
            interpreter.state().wait_state,
            WaitState::VoicePos {
                time_ms: 800,
                track: 1
            }
        );
        // A decide press raises the `snd_setpos` request for the engine.
        interpreter.advance();
        assert_eq!(interpreter.state().wait_state, WaitState::None);
        assert_eq!(
            interpreter.state_mut().take_voice_seek_request(),
            Some((800, 1))
        );
    }

    #[test]
    fn volume_procs_record_their_fade_and_seek_skips_it() {
        // push_int 70; push_int 1; proc_bgm_vol
        // The arguments sit below the count: fade, volume, count.
        let code = code_bytes(&[
            (Opcode::PushInt, &[200]),
            (Opcode::PushInt, &[70]),
            (Opcode::PushInt, &[2]),
            (Opcode::Proc, &[PROC_BGM_VOL as i32]),
            (Opcode::PushInt, &[0]),
        ]);
        let program = program(&code, &[]);
        let mut interpreter = Interpreter::default();
        interpreter.run(&program, 100);
        assert_eq!(interpreter.state().scene.bgm.volume, 70);
        assert_eq!(interpreter.state().scene.bgm.volume_fade_ms, 200);

        // `adv_bgm_volume`: `if(force_skip){ return; }` collapses the fade.
        let mut interpreter = Interpreter::default();
        interpreter.state_mut().force_skip = Some(SeekTarget::Text(1));
        interpreter.run(&program, 100);
        assert_eq!(interpreter.state().scene.bgm.volume, 70);
        assert_eq!(interpreter.state().scene.bgm.volume_fade_ms, 0);
    }

    /// `proc_path` + `proc_trans` drive a live per-frame interpolation:
    /// the layer parameters and the renderer follow the elapsed time.
    #[test]
    fn proc_path_interpolates_per_frame_after_proc_trans() {
        let mut interpreter = Interpreter::default();
        let layer = &mut interpreter.state_mut().scene.cg.layers[1];
        layer.id = 7;
        layer.x = 100;
        layer.y = 200;
        layer.zoom_x = 100;
        layer.zoom_y = 100;
        layer.alpha = 100;

        // proc_path(flag=1<<1, time=1000, CV_X=500, 0x81=CV_Y relative +100);
        // proc_trans()
        let code = code_bytes(&[
            (Opcode::PushInt, &[100]), // arg5: relative CV_Y value
            (Opcode::PushInt, &[129]), // arg4: CV_Y relative
            (Opcode::PushInt, &[500]), // arg3: CV_X value
            (Opcode::PushInt, &[0]),   // arg2: CV_X
            (Opcode::PushInt, &[1000]), // arg1: time
            (Opcode::PushInt, &[2]),   // arg0: layer 1 flag
            (Opcode::PushInt, &[6]),   // argument count
            (Opcode::Proc, &[PROC_PATH as i32]),
            (Opcode::PushInt, &[0]),
            (Opcode::Proc, &[PROC_TRANS as i32]),
            (Opcode::Return, &[]),
        ]);
        let program = program(&code, &[]);
        interpreter.run(&program, 100);
        // `proc_trans` parks only the current frame: no timed wait state and
        // the layer is at its end value while the track starts at the origin.
        assert_eq!(interpreter.state().wait_state, WaitState::None);
        assert_eq!(interpreter.state().scene.cg.layers[1].x, 500);
        assert_eq!(interpreter.state().scene.cg.layers[1].y, 300);
        assert!(interpreter.state().scene.cg.trans[1].is_some());
        let start = interpreter.state().scene.cg.resolved_layer(1);
        assert_eq!((start.x, start.y), (100, 200));

        interpreter.state_mut().scene.cg.tick_trans(250);
        let quarter = interpreter.state().scene.cg.resolved_layer(1);
        assert_eq!((quarter.x, quarter.y), (200, 225));
        assert_eq!(
            (
                interpreter.state().scene.cg.layers[1].x,
                interpreter.state().scene.cg.layers[1].y
            ),
            (200, 225)
        );
        interpreter.state_mut().scene.cg.tick_trans(250);
        let half = interpreter.state().scene.cg.resolved_layer(1);
        assert_eq!((half.x, half.y), (300, 250));
        interpreter.state_mut().scene.cg.tick_trans(500);
        let end = interpreter.state().scene.cg.resolved_layer(1);
        assert_eq!((end.x, end.y), (500, 300));
        assert!(interpreter.state().scene.cg.trans[1].is_none());
    }

    /// `proc_tween` queues a preset plus its nameless continuation rows and
    /// `proc_trans` interpolates both steps over elapsed time.
    #[test]
    fn proc_tween_interpolates_continuation_rows() {
        use crate::vars::{TweenEntry, TweenTable};
        let mut interpreter = Interpreter::default();
        let tweens = TweenTable::from_entries(vec![
            TweenEntry::default(),
            TweenEntry {
                name: "FADE_IN".to_string(),
                time: 500,
                param: [0, 0, 0, 0, 0, 100],
                rel_flag: 0,
                def_flag: 1 << 5,
            },
            TweenEntry {
                name: String::new(),
                time: 500,
                param: [800, 0, 0, 0, 0, 0],
                rel_flag: 0,
                def_flag: 1 << 0,
            },
        ]);
        interpreter.set_script_data(crate::vars::VarTable::default(), tweens);
        let layer = &mut interpreter.state_mut().scene.cg.layers[2];
        layer.id = 9;
        layer.x = 100;
        layer.alpha = 50;

        // proc_tween(flag=1<<2, id=1); proc_trans()
        let code = code_bytes(&[
            (Opcode::PushInt, &[1]),
            (Opcode::PushInt, &[4]),
            (Opcode::PushInt, &[2]),
            (Opcode::Proc, &[PROC_TWEEN as i32]),
            (Opcode::PushInt, &[0]),
            (Opcode::Proc, &[PROC_TRANS as i32]),
            (Opcode::Return, &[]),
        ]);
        let program = program(&code, &[]);
        interpreter.run(&program, 100);
        assert_eq!(interpreter.state().scene.cg.layers[2].x, 800);
        assert_eq!(interpreter.state().scene.cg.layers[2].alpha, 100);

        interpreter.state_mut().scene.cg.tick_trans(250);
        let early = interpreter.state().scene.cg.resolved_layer(2);
        // X runs linearly from t=0 to its key at t=1 s; alpha reaches its
        // first key at 0.5 s.
        assert_eq!((early.x, early.alpha), (275, 75));
        interpreter.state_mut().scene.cg.tick_trans(250);
        let mid = interpreter.state().scene.cg.resolved_layer(2);
        assert_eq!((mid.x, mid.alpha), (450, 100));
        interpreter.state_mut().scene.cg.tick_trans(500);
        let end = interpreter.state().scene.cg.resolved_layer(2);
        assert_eq!((end.x, end.alpha), (800, 100));
        assert!(interpreter.state().scene.cg.trans[2].is_none());
    }

    /// `play_frame_sound` / `stop_frame_sound`: a `MOT` frame sound lives on
    /// the SE bank (`Bank::Se`), above the script's own tracks.
    #[test]
    fn frame_sounds_use_the_se_bank_tracks() {
        let mut interpreter = Interpreter::default();
        interpreter.play_frame_sound(23, "eff018", 100, false, 0);
        let channel = &interpreter.state().scene.se[23];
        assert!(channel.playing);
        assert_eq!(channel.file.as_deref(), Some("eff018"));
        assert_eq!(channel.volume, 100);
        interpreter.stop_frame_sound(23, 250);
        let channel = &interpreter.state().scene.se[23];
        assert!(!channel.playing);
        assert_eq!(channel.stop_fade_ms, 250);
    }
}
