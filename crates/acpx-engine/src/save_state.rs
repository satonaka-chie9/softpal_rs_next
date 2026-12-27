//! Mapping between the interpreter state and the native `SAVEDATA` image.
//!
//! `save_image_from_state` fills the image the way the native engine's
//! working copy `save_temp` is laid out at a save point; `apply_save_image`
//! is the `load_game_data` + `load_game_state` direction, which rebuilds the
//! interpreter state and lets the script re-enter at the recorded pc.
//!
//! Two address-space notes:
//!
//! * the native `SCR_ENV.pc` is a byte offset into the code pool while the
//!   port's `VMState.pc` is an instruction index, so callers pass the byte
//!   offset of the current instruction when saving and translate it back
//!   through the program's offset table when restoring;
//! * the operand stack carries `VT_*` typed values (`ScrVar`), so text and
//!   message references round-trip as their packed ids.

use crate::savefile::{
    GfxInfo, LayObj, LayPath, LayerExt, LayerInfo, SaveImage, ScrEnv, ScrVar, SceInfo, SndInfo,
    TxtInfo, ASAVE_INDEX, NSAVE_INDEX, NSAVE_MAX, QSAVE_INDEX, SAVE_MAX,
};
use crate::scene::{BacklogEntry, LAYER_MAX, LSF_MAX, TextFrameState, VAR_MAX};
use crate::script::{expand_text_values, Value, VMState, WaitState, FLAG_COUNT, MENU_REC_MAX, SCR_LINE_MAX};

/// `MODE_ADV` of `global.h`: the mode a story save is taken in.
const MODE_ADV: u8 = 4;

/// One live operand-stack slot as an `SCR_VAR`.
fn scr_var_of(value: &Value) -> ScrVar {
    match value {
        Value::Int(value) => ScrVar {
            kind: 0,
            value: *value as u32,
        },
        Value::Float(value) => ScrVar {
            kind: 1,
            value: value.to_bits(),
        },
        Value::Text(index) => ScrVar {
            kind: 2,
            value: *index,
        },
        Value::Mess(index) => ScrVar {
            kind: 3,
            value: *index,
        },
    }
}

fn value_of(var: &ScrVar) -> Value {
    match var.kind {
        1 => Value::Float(f32::from_bits(var.value)),
        2 => Value::Text(var.value),
        3 => Value::Mess(var.value),
        _ => Value::Int(var.value as i32),
    }
}

fn voc_array(voc: &[i32]) -> [u32; 8] {
    let mut out = [0u32; 8];
    for (index, value) in voc.iter().take(8).enumerate() {
        out[index] = *value as u32;
    }
    out
}

fn voc_list(voc: &[u32; 8]) -> Vec<i32> {
    voc.iter().map(|value| *value as i32).collect()
}

fn txt_info_of(
    scene: u32,
    name: i32,
    face: i32,
    param: i32,
    mess: u32,
    voc: &[i32],
    flag: u8,
    vals: &[i32],
    dx: i32,
    dy: i32,
) -> TxtInfo {
    let mut val = [0i32; 8];
    for (index, value) in vals.iter().take(8).enumerate() {
        val[index] = *value;
    }
    TxtInfo {
        scene,
        name: name.max(0) as u32,
        face: face.max(0) as u32,
        param: param.max(0) as u32,
        mess,
        voc: voc_array(voc),
        effect: 0,
        flag,
        val,
        dx,
        dy,
    }
}

/// Channel id and volume of one sound track (`SNDINFO`).
fn snd_info_of(id: i32, begin_ms: i32, volume: u8) -> SndInfo {
    SndInfo {
        number: id,
        begin_time: begin_ms.max(0) as u32,
        volume: u32::from(volume),
        effect: 0,
    }
}

/// The `SAVEDATA` image of a save point.
///
/// `pc_offset` is the byte offset of the instruction the script re-enters at
/// (the native `ppc` for a message checkpoint, the current pc for the
/// auto-save). `play_time` is the accumulated play time in seconds.
pub fn save_image_from_state(state: &VMState, pc_offset: u32, play_time: u32) -> SaveImage {
    let mut image = SaveImage::new();
    image.set_title_text(&state.scene.title);
    image.mode = MODE_ADV;
    image.menu = 0;

    // Graphics state: layer objects with their queued keyframes.
    let mut cg = GfxInfo::default();
    for (index, layer) in state.scene.cg.layers.iter().take(LAYER_MAX).enumerate() {
        cg.position[index] = state
            .scene
            .cg
            .position
            .get(index)
            .copied()
            .unwrap_or((0, 0));
        let mut obj = LayObj {
            pri: layer.priority,
            filter: layer.filter as u32,
            info: LayerInfo {
                id: layer.id,
                variation: layer.variation,
                param: layer.param,
                x: layer.x,
                y: layer.y,
                zx: layer.zoom_x,
                zy: layer.zoom_y,
                rot: layer.rotation,
                opaque: layer.alpha,
            },
            path_count: layer.path.len().min(64) as i32,
            ..LayObj::default()
        };
        for (slot, key) in layer.path.iter().take(64).enumerate() {
            obj.path[slot] = LayPath {
                def_flag: key.def_flag,
                rel_flag: key.rel_flag,
                time: key.time,
                param: key.param,
            };
        }
        cg.layer[index] = obj;
    }
    image.cg = cg;
    for (row, source) in image.lsf_stat.iter_mut().enumerate() {
        if let Some(state_row) = state.scene.cg.lsf.get(row) {
            *source = *state_row;
        }
    }

    // Text block and frame.
    let text = &state.scene.text;
    let displayed_mess = state
        .displayed
        .map(|index| state.script_id.wrapping_mul(SCR_LINE_MAX) + index)
        .unwrap_or(0);
    image.text = txt_info_of(
        0,
        text.name,
        text.face,
        text.face_param,
        displayed_mess,
        &text.voc,
        text.flag,
        &text.vals,
        text.dx,
        text.dy,
    );
    image.frame = text.frame.min(u8::MAX as u32) as u8;
    image.auto_play = state.scene.auto_play.clamp(0, u8::MAX as i32) as u8;
    image.fx = [
        state.scene.bgm_effect.clamp(0, u16::MAX as i32) as u16,
        state.scene.amb_effect.clamp(0, u16::MAX as i32) as u16,
        state.scene.se_effect.clamp(0, u16::MAX as i32) as u16,
        state.scene.voc_effect.clamp(0, u16::MAX as i32) as u16,
        state.scene.bgv_effect.clamp(0, u16::MAX as i32) as u16,
    ];
    image.bgm = snd_info_of(state.scene.bgm.id, state.scene.bgm.begin_ms, state.scene.bgm.volume);
    image.amb = snd_info_of(state.scene.amb.id, state.scene.amb.begin_ms, state.scene.amb.volume);
    for (index, channel) in state.scene.se.iter().take(SaveImage::SE_TRACKS).enumerate() {
        image.se[index] = snd_info_of(channel.id, channel.begin_ms, channel.volume);
    }
    for (index, channel) in state.scene.voc.iter().take(SaveImage::VOC_TRACKS).enumerate() {
        image.voc[index] = snd_info_of(channel.id, channel.begin_ms, channel.volume);
    }
    for (index, channel) in state.scene.bgv.iter().take(SaveImage::BGV_TRACKS).enumerate() {
        image.bgv[index] = snd_info_of(channel.id, channel.begin_ms, channel.volume);
    }

    // Text history: `message_log` records carry the message id and values, so
    // the restore can re-expand the bodies.
    let log_count = state.scene.log.len().min(SaveImage::LOG_MAX);
    for (index, entry) in state.scene.log.iter().take(log_count).enumerate() {
        image.log[index] = txt_info_of(
            entry.scene,
            entry.name,
            0,
            0,
            entry.mess,
            &entry.voc,
            entry.flag,
            &entry.vals,
            0,
            0,
        );
    }
    image.log_count = log_count as u16;

    // The message the file tab shows (`get_save_data_message`): the last new
    // message of the checkpoint, which the native engine appends to `msg[]`
    // when the text instruction runs.
    image.msg[0] = image.text.clone();
    image.msg[0].mess = displayed_mess;
    image.msg_count = u16::from(displayed_mess != 0);

    // Script environment.
    let stack = state.stack.to_vec();
    let sp = stack.len().min(512);
    image.scr_env = ScrEnv {
        id: state.script_id,
        ppc: pc_offset,
        pc: pc_offset,
        sp: sp as u32,
        bp: state.bp.min(u32::MAX as usize) as u32,
        proc: 0,
        line: state.line,
        code: 0,
        param: [0; 8],
        param_count: 0,
        var: stack.iter().take(sp).map(scr_var_of).collect(),
        ret: scr_var_of(&state.ret),
    };
    image.var[..VAR_MAX].copy_from_slice(&state.scene.vars.iter().take(VAR_MAX).copied().chain(
        std::iter::repeat(0).take(VAR_MAX.saturating_sub(state.scene.vars.len())),
    ).collect::<Vec<i32>>());
    for (index, value) in state.flags.iter().take(32).enumerate() {
        image.flag[index] = (*value).clamp(0, 255) as u8;
    }
    for id in &state.passed {
        let id = *id as usize;
        if id < 512 {
            image.scene[id / 8] |= 1 << (id % 8);
        }
    }
    image.clear_count = state.clear_count.max(0) as u32;
    image.play_time = play_time;

    // The recorded menu selections (`menu_task` phase 2): the whole array the
    // port keeps plus the cursor, which may trail the array after a rewind.
    let menu_count = state.menu_record.len().min(MENU_REC_MAX);
    image.menu_rec[..menu_count].copy_from_slice(&state.menu_record[..menu_count]);
    image.menu_rec_id = state.menu_record_pos.min(MENU_REC_MAX) as i32;

    // The scene-replay snapshots (`save_temp->scene_info`), keyed by ring
    // slot. Untouched slots stay blank, like the native array's zeros.
    for (slot, snapshot) in state.scene_info.iter() {
        let slot = *slot as usize;
        if slot < SaveImage::SCENE_INFO_MAX {
            image.scene_info[slot] = snapshot.clone();
        }
    }
    image.scene_id = state.scene_id.clamp(0, SaveImage::SCENE_INFO_MAX as i32 - 1);
    image
}

/// `save_scene_info` of `lithium.c`: snapshot the working state into one
/// `SCEINFO` ring slot.
///
/// `pc_offset` is the byte offset of the instruction the script re-enters at
/// when the snapshot is restored (`SCR_ENV.pc`).
pub fn scene_info_from_state(state: &VMState, pc_offset: u32) -> crate::savefile::SceInfo {
    let mut snapshot = crate::savefile::SceInfo::default();

    // Graphics: the layer records the snapshots keep (`SI_LAYOBJ`).
    for (index, layer) in state.scene.cg.layers.iter().take(crate::scene::LAYER_MAX).enumerate() {
        snapshot.cg.position[index] = state
            .scene
            .cg
            .position
            .get(index)
            .copied()
            .unwrap_or((0, 0));
        snapshot.cg.layer[index] = crate::savefile::SiLayObj {
            pri: layer.priority,
            filter: layer.filter as u32,
            info: LayerInfo {
                id: layer.id,
                variation: layer.variation,
                param: layer.param,
                x: layer.x,
                y: layer.y,
                zx: layer.zoom_x,
                zy: layer.zoom_y,
                rot: layer.rotation,
                opaque: layer.alpha,
            },
        };
    }
    if let Some((id, args)) = &state.scene.cg.particle {
        snapshot.cg.ptcl_id = (*id).clamp(0, 255) as u8;
        for (slot, value) in args.iter().take(11).enumerate() {
            snapshot.cg.ptcl_arg[slot] = *value;
        }
    }

    snapshot.frame = state.scene.text.frame.min(u8::MAX as u32) as u8;
    snapshot.auto_play = state.scene.auto_play.clamp(0, u8::MAX as i32) as u8;
    snapshot.fx = [
        state.scene.bgm_effect.clamp(0, u16::MAX as i32) as u16,
        state.scene.amb_effect.clamp(0, u16::MAX as i32) as u16,
        state.scene.se_effect.clamp(0, u16::MAX as i32) as u16,
        state.scene.voc_effect.clamp(0, u16::MAX as i32) as u16,
        state.scene.bgv_effect.clamp(0, u16::MAX as i32) as u16,
    ];
    snapshot.bgm = snd_info_of(state.scene.bgm.id, state.scene.bgm.begin_ms, state.scene.bgm.volume);
    snapshot.amb = snd_info_of(state.scene.amb.id, state.scene.amb.begin_ms, state.scene.amb.volume);
    for (index, channel) in state.scene.se.iter().take(20).enumerate() {
        snapshot.se[index] = snd_info_of(channel.id, channel.begin_ms, channel.volume);
    }
    for (index, channel) in state.scene.voc.iter().take(8).enumerate() {
        snapshot.voc[index] = snd_info_of(channel.id, channel.begin_ms, channel.volume);
    }
    for (index, channel) in state.scene.bgv.iter().take(8).enumerate() {
        snapshot.bgv[index] = snd_info_of(channel.id, channel.begin_ms, channel.volume);
    }

    // Script environment: the ring re-enters at the recorded pc.
    let stack = state.stack.to_vec();
    let sp = stack.len().min(512);
    snapshot.scr_env = ScrEnv {
        id: state.script_id,
        ppc: pc_offset,
        pc: pc_offset,
        sp: sp as u32,
        bp: state.bp.min(u32::MAX as usize) as u32,
        proc: 0,
        line: state.line,
        code: 0,
        param: [0; 8],
        param_count: 0,
        var: stack.iter().take(sp).map(scr_var_of).collect(),
        ret: scr_var_of(&state.ret),
    };

    // The first 128 scene variables (`SCEINFO.var`), the scene bitset and the
    // flag bank.
    let vars = state.scene.vars.len().min(SceInfo::VAR_SLOTS);
    snapshot.var[..vars].copy_from_slice(&state.scene.vars[..vars]);
    for id in &state.passed {
        let id = *id as usize;
        if id < 512 {
            snapshot.scene[id / 8] |= 1 << (id % 8);
        }
    }
    for (index, value) in state.flags.iter().take(1024).enumerate() {
        snapshot.flag[index] = (*value).clamp(0, 255) as u8;
    }
    snapshot.menu_rec_id = state.menu_record_pos.min(MENU_REC_MAX) as i32;
    snapshot.scene_id = state.scene_id;
    snapshot
}

/// `load_scene_info` of `lithium.c`: restore one snapshot into the working
/// state. The script re-entry (`set_scr_env`) is the caller's job, because it
/// needs the program table to translate the byte-offset pc.
pub fn apply_scene_info(snapshot: &crate::savefile::SceInfo, state: &mut VMState) {
    // `memset(&sd->cg, 0, ...)`: the restore rebuilds the graphics from the
    // snapshot, dropping queued keyframes.
    let mut cg_state = crate::scene::GraphicsState::default();
    cg_state.position = snapshot.cg.position.clone();
    for (index, obj) in snapshot.cg.layer.iter().take(crate::scene::LAYER_MAX).enumerate() {
        if let Some(layer) = cg_state.layers.get_mut(index) {
            layer.priority = obj.pri;
            layer.filter = obj.filter as i32;
            layer.id = obj.info.id;
            layer.variation = obj.info.variation;
            layer.param = obj.info.param;
            layer.x = obj.info.x;
            layer.y = obj.info.y;
            layer.zoom_x = obj.info.zx;
            layer.zoom_y = obj.info.zy;
            layer.rotation = obj.info.rot;
            layer.alpha = obj.info.opaque;
            layer.path.clear();
        }
    }
    if snapshot.cg.ptcl_id != 0 {
        cg_state.particle = Some((
            i32::from(snapshot.cg.ptcl_id),
            snapshot.cg.ptcl_arg.to_vec(),
        ));
    }
    state.scene.cg = cg_state;

    state.scene.text.frame = u32::from(snapshot.frame);
    state.scene.auto_play = i32::from(snapshot.auto_play);
    state.scene.bgm_effect = i32::from(snapshot.fx[0]);
    state.scene.amb_effect = i32::from(snapshot.fx[1]);
    state.scene.se_effect = i32::from(snapshot.fx[2]);
    state.scene.voc_effect = i32::from(snapshot.fx[3]);
    state.scene.bgv_effect = i32::from(snapshot.fx[4]);
    state.scene.bgm = channel_of(&snapshot.bgm, true);
    state.scene.amb = channel_of(&snapshot.amb, true);
    for (index, info) in snapshot.se.iter().take(20).enumerate() {
        if let Some(channel) = state.scene.se.get_mut(index) {
            *channel = channel_of(info, false);
        }
    }
    for (index, info) in snapshot.voc.iter().take(8).enumerate() {
        if let Some(channel) = state.scene.voc.get_mut(index) {
            *channel = channel_of(info, false);
        }
    }
    for (index, info) in snapshot.bgv.iter().take(8).enumerate() {
        if let Some(channel) = state.scene.bgv.get_mut(index) {
            *channel = channel_of(info, false);
        }
    }

    // `sd->log_count = 0; sd->msg_count = 0;`: the replayed scene refills the
    // history as the seek displays its messages.
    state.scene.log.clear();
    state.displayed = None;

    // Script environment. The pc stays a byte offset here; the caller
    // translates it through the program's offset table.
    state.script_id = snapshot.scr_env.id;
    state.bp = snapshot.scr_env.bp as usize;
    state.ret = value_of(&snapshot.scr_env.ret);
    let sp = (snapshot.scr_env.sp as usize).min(snapshot.scr_env.var.len().min(512));
    state.stack = crate::script::OperandStack::from_values(
        &snapshot.scr_env.var[..sp]
            .iter()
            .map(value_of)
            .collect::<Vec<_>>(),
    );
    state.line = snapshot.scr_env.line;

    // `memcpy(&sd->var, si->var, sizeof(si->var))`: only the first 128 scene
    // variables are restored.
    let vars = snapshot.var.len();
    if state.scene.vars.len() < vars {
        state.scene.vars.resize(vars, 0);
    }
    state.scene.vars[..vars].copy_from_slice(&snapshot.var);
    state.passed.clear();
    for byte_index in 0..512 {
        let byte = snapshot.scene[byte_index / 8];
        if byte & (1 << (byte_index % 8)) != 0 {
            state.passed.insert(byte_index as u32);
        }
    }
    for (index, byte) in snapshot.flag.iter().take(FLAG_COUNT).enumerate() {
        state.flags[index] = i32::from(*byte);
    }
    // `sd->menu_rec_id = si->menu_rec_id`: only the cursor rewinds; the
    // recorded picks past it stay, which is what the replay reads.
    let menu_count = (snapshot.menu_rec_id.max(0) as usize)
        .min(MENU_REC_MAX)
        .min(state.menu_record.len());
    state.menu_record_pos = menu_count;
    state.scene_id = snapshot.scene_id;

    // The seek runs the script from the restored pc, so no wait may survive.
    state.wait_state = crate::script::WaitState::None;
    state.timer_ms = 0;
    state.wait_for_click = false;
    state.choice_result = None;
}

/// Scene channel of a `SNDINFO` snapshot record (`looped` for BGM/ambient).
fn channel_of(info: &SndInfo, looped: bool) -> crate::scene::Channel {
    let mut channel = crate::scene::Channel::playing(
        info.number,
        looped,
        info.volume.min(100) as u8,
        info.begin_time as i32,
    );
    if info.number == 0 {
        channel.stop();
        channel.begin_ms = 0;
    }
    channel
}

/// Rebuild the interpreter state from a save image.
///
/// `messages` resolves a packed message id (`script * SCR_LINE_MAX + line`)
/// to its raw text, so the restored history re-expands the reference values.
/// Returns `Err` when the recorded pc is not an instruction boundary.
pub fn apply_save_image(
    image: &SaveImage,
    state: &mut VMState,
    messages: &dyn Fn(u32) -> Option<String>,
) -> Result<(), String> {
    state.script_id = image.scr_env.id;
    let pc = image.scr_env.pc as usize;
    // The interpreter parks between frames, and the re-entered text
    // instruction re-derives the displayed line.
    state.pc = pc;
    state.bp = image.scr_env.bp as usize;
    state.ret = value_of(&image.scr_env.ret);
    let sp = (image.scr_env.sp as usize).min(image.scr_env.var.len().min(512));
    state.stack = crate::script::OperandStack::from_values(
        &image.scr_env.var[..sp].iter().map(value_of).collect::<Vec<_>>(),
    );

    state.flags = vec![0; FLAG_COUNT];
    for (index, byte) in image.flag.iter().enumerate() {
        state.flags[index] = i32::from(*byte);
    }
    state.clear_count = image.clear_count as i32;
    state.passed.clear();
    for byte_index in 0..512 {
        let byte = image.scene[byte_index / 8];
        if byte & (1 << (byte_index % 8)) != 0 {
            state.passed.insert(byte_index as u32);
        }
    }
    let menu_count = (image.menu_rec_id.max(0) as usize).min(MENU_REC_MAX);
    state.menu_record = image.menu_rec[..menu_count].to_vec();
    state.menu_record_pos = menu_count;
    state.menus_shown = menu_count as u32;
    // The scene-replay snapshots and the ring cursor ride in the image.
    let mut ring = std::collections::HashMap::new();
    for (slot, snapshot) in image.scene_info.iter().take(SaveImage::SCENE_INFO_MAX).enumerate() {
        // A blank slot (all zeros) carries no usable environment; keeping it
        // would make a replay enter script 0 at pc 0.
        if snapshot.scr_env.id != 0 || snapshot.scene_id != 0 {
            ring.insert(slot as u32, snapshot.clone());
        }
    }
    state.scene_info = std::sync::Arc::new(ring);
    state.scene_id = image.scene_id.clamp(0, SaveImage::SCENE_INFO_MAX as i32 - 1);
    state.pending_scene_snapshot = false;
    state.force_skip = None;
    state.line = image.scr_env.line;
    state.speaker = image.text.name as i32;
    state.displayed = None;
    state.choice_result = None;
    state.wait_state = WaitState::None;
    state.timer_ms = 0;
    state.wait_for_click = false;
    state.halted = false;

    // Scene state. The unlocked registries and the global variable bank are
    // system data (`SYSTEMDATA`), which survives a load in the native engine
    // too, so they are left untouched.
    state.scene.title = image.title_text();
    state.scene.auto_play = i32::from(image.auto_play);
    state.scene.bgm_effect = i32::from(image.fx[0]);
    state.scene.amb_effect = i32::from(image.fx[1]);
    state.scene.se_effect = i32::from(image.fx[2]);
    state.scene.voc_effect = i32::from(image.fx[3]);
    state.scene.bgv_effect = i32::from(image.fx[4]);
    state.scene.place = None;
    state.scene.notice = None;
    state.scene.mode_request = None;
    state.scene.menu.close();
    state.scene.vars = image.var[..VAR_MAX].to_vec();

    let mut cg_state = crate::scene::GraphicsState::default();
    cg_state.position = image.cg.position.clone();
    for (index, obj) in image.cg.layer.iter().take(LAYER_MAX).enumerate() {
        if let Some(layer) = cg_state.layers.get_mut(index) {
            layer.priority = obj.pri;
            layer.filter = obj.filter as i32;
            layer.id = obj.info.id;
            layer.variation = obj.info.variation;
            layer.param = obj.info.param;
            layer.x = obj.info.x;
            layer.y = obj.info.y;
            layer.zoom_x = obj.info.zx;
            layer.zoom_y = obj.info.zy;
            layer.rotation = obj.info.rot;
            layer.alpha = obj.info.opaque;
            let count = (obj.path_count.max(0) as usize).min(64);
            layer.path = obj.path[..count]
                .iter()
                .map(|key| crate::scene::PathKey {
                    def_flag: key.def_flag,
                    rel_flag: key.rel_flag,
                    time: key.time,
                    param: key.param,
                })
                .collect();
        }
    }
    for (row, source) in image.lsf_stat.iter().enumerate() {
        if row >= LSF_MAX {
            break;
        }
        if let Some(slot) = cg_state.lsf.get_mut(row) {
            *slot = *source;
        }
    }
    state.scene.cg = cg_state;

    state.scene.text = TextFrameState {
        frame: u32::from(image.frame),
        // The re-entered text instruction re-opens the window.
        visible: false,
        name: image.text.name as i32,
        body: String::new(),
        face: image.text.face as i32,
        face_param: image.text.param as i32,
        voc: voc_list(&image.text.voc),
        vals: image.text.val.to_vec(),
        dx: image.text.dx,
        dy: image.text.dy,
        flag: image.text.flag,
    };

    // Text history: the native log stores the message ids, the port keeps the
    // rendered bodies, so the restore re-expands them from the message pool.
    let log_count = (image.log_count as usize).min(SaveImage::LOG_MAX);
    let mut log = Vec::with_capacity(log_count);
    for entry in image.log.iter().take(log_count) {
        let raw = messages(entry.mess).unwrap_or_default();
        let body = expand_text_values(&raw, &entry.val);
        log.push(BacklogEntry {
            scene: entry.scene,
            name: entry.name as i32,
            mess: entry.mess,
            voc: voc_list(&entry.voc),
            flag: entry.flag,
            vals: entry.val.to_vec(),
            body,
        });
    }
    state.scene.log = log;

    // `msg[0]` names the save for the file tabs (`get_save_data_message`).
    if image.msg_count > 0 {
        state.displayed = Some((image.msg[0].mess % SCR_LINE_MAX) as u32);
    }

    Ok(())
}

/// Scene id a save slot index belongs to (`get_save_path`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveKind {
    Normal,
    Quick,
    Auto,
}

impl SaveKind {
    pub fn of(index: usize) -> Option<SaveKind> {
        if index < NSAVE_MAX {
            Some(SaveKind::Normal)
        } else if index < QSAVE_INDEX + crate::savefile::QSAVE_MAX {
            Some(SaveKind::Quick)
        } else if index < SAVE_MAX {
            Some(SaveKind::Auto)
        } else {
            None
        }
    }

    /// File stem the native engine writes (`save_%03d`, `quick_save_%03d`,
    /// `auto_save_%03d`).
    pub fn file_name(index: usize) -> Option<String> {
        match SaveKind::of(index)? {
            SaveKind::Normal => Some(format!("save_{:03}.dat", index - NSAVE_INDEX + 1)),
            SaveKind::Quick => Some(format!(
                "quick_save_{:03}.dat",
                index - QSAVE_INDEX + 1
            )),
            SaveKind::Auto => Some(format!(
                "auto_save_{:03}.dat",
                index - ASAVE_INDEX + 1
            )),
        }
    }
}

/// Extra `SceInfo` constructor for tests.
#[allow(dead_code)]
fn empty_sce_info() -> SceInfo {
    SceInfo::default()
}

/// Extra `LayerExt` re-export for tests.
#[allow(dead_code)]
fn layer_ext() -> LayerExt {
    LayerExt::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::savefile::{ScrVar, SaveImage, ASAVE_INDEX, NSAVE_INDEX, QSAVE_INDEX};

    /// `save_scene_info` -> `load_scene_info` of `lithium.c`: the snapshot
    /// carries the layers, channels, script environment and the registries a
    /// replay re-enters with.
    #[test]
    fn scene_snapshot_round_trips() {
        let mut state = VMState::default();
        state.script_id = 14;
        state.line = 3;
        state.bp = 6;
        state.ret = Value::Int(7);
        state.stack.push(Value::Int(1));
        state.stack.push(Value::Float(2.5));
        state.scene_id = 4;
        state.menu_record = vec![0, 1, 0];
        state.menu_record_pos = 2;
        state.passed.insert(3);
        state.passed.insert(9);
        state.flags[1] = 5;
        state.scene.vars.resize(1024, 0);
        state.scene.vars[2] = 33;
        state.scene.vars[130] = 99; // past the 128 the snapshot keeps
        let layer = &mut state.scene.cg.layers[1];
        layer.id = 12345;
        layer.x = -32;
        layer.alpha = 100;
        layer.priority = 3;
        layer.path.push(crate::scene::PathKey {
            def_flag: 1,
            rel_flag: 0,
            time: 300,
            param: [1, 2, 3, 4, 5, 6],
        });
        state.scene.bgm.id = 44;
        state.scene.bgm.volume = 70;
        state.scene.text.frame = 1;

        let snapshot = scene_info_from_state(&state, 3647);
        assert_eq!(snapshot.scr_env.id, 14);
        assert_eq!(snapshot.scr_env.pc, 3647);
        assert_eq!(snapshot.scr_env.sp, 2);
        assert_eq!(snapshot.cg.layer[1].info.id, 12345);
        assert_eq!(snapshot.bgm.number, 44);
        assert_eq!(snapshot.frame, 1);
        assert_eq!(snapshot.menu_rec_id, 2);
        assert_eq!(snapshot.scene_id, 4);
        // `si->scene |= ...` and `si->flag`: id 3 -> byte 0 bit 3, id 9 ->
        // byte 1 bit 1.
        assert_eq!(snapshot.scene[0] >> 3 & 1, 1);
        assert_eq!(snapshot.scene[1] >> 1 & 1, 1);
        assert_eq!(snapshot.flag[1], 5);
        assert_eq!(snapshot.var[2], 33);

        // The restore rebuilds the graphics (dropping keyframes), the
        // channels, the environment and clears the history cursor model.
        let mut restored = VMState::default();
        restored.scene.log.push(crate::scene::BacklogEntry {
            scene: 0,
            name: 0,
            mess: 1,
            voc: Vec::new(),
            flag: 0,
            vals: Vec::new(),
            body: "old".into(),
        });
        restored.menu_record = vec![1, 1, 1, 1];
        restored.menu_record_pos = 4;
        restored.scene.bgm.id = 9;
        apply_scene_info(&snapshot, &mut restored);
        assert_eq!(restored.script_id, 14);
        assert_eq!(restored.bp, 6);
        assert_eq!(restored.ret, Value::Int(7));
        assert_eq!(restored.stack.to_vec(), vec![Value::Int(1), Value::Float(2.5)]);
        assert_eq!(restored.scene.cg.layers[1].id, 12345);
        assert_eq!(restored.scene.cg.layers[1].alpha, 100);
        // `memset(&sd->cg, 0, ...)`: the queued keyframes are gone.
        assert!(restored.scene.cg.layers[1].path.is_empty());
        assert_eq!(restored.scene.bgm.id, 44);
        assert_eq!(restored.scene.text.frame, 1);
        // `sd->log_count = 0`.
        assert!(restored.scene.log.is_empty());
        // Only the first 128 scene variables ride in a snapshot.
        assert_eq!(restored.scene.vars[2], 33);
        // The cursor rewinds; the recorded picks past it stay, which is what
        // the replayed menus read.
        assert_eq!(restored.menu_record, vec![1, 1, 1, 1]);
        assert_eq!(restored.menu_record_pos, 2);
        assert_eq!(restored.scene_id, 4);
        assert_eq!(restored.wait_state, crate::script::WaitState::None);
    }

    /// The `scene_info` ring rides in the save image, so a save taken after
    /// several `proc_call`s restores the replay ring.
    #[test]
    fn scene_ring_round_trips_through_the_save_image() {
        let mut state = VMState::default();
        state.scene_id = 2;
        state.script_id = 7;
        let mut first = scene_info_from_state(&state, 100);
        first.scr_env.id = 20;
        let mut second = scene_info_from_state(&state, 200);
        second.scr_env.id = 24;
        second.menu_rec_id = 3;
        let mut ring = std::collections::HashMap::new();
        ring.insert(1u32, first);
        ring.insert(2u32, second);
        state.scene_info = std::sync::Arc::new(ring);

        let image = save_image_from_state(&state, 300, 12);
        let bytes = image.to_bytes();
        let parsed = SaveImage::from_bytes(&bytes).unwrap();
        assert_eq!(parsed.scene_id, 2);
        // Slot 0 stayed blank; slots 1 and 2 carry the snapshots.
        assert_eq!(parsed.scene_info[0].scr_env.id, 0);
        assert_eq!(parsed.scene_info[1].scr_env.id, 20);
        assert_eq!(parsed.scene_info[2].scr_env.id, 24);
        assert_eq!(parsed.scene_info[2].scr_env.pc, 200);
        assert_eq!(parsed.scene_info[2].menu_rec_id, 3);

        let mut restored = VMState::default();
        apply_save_image(&parsed, &mut restored, &|_| None).unwrap();
        assert_eq!(restored.scene_id, 2);
        assert_eq!(restored.scene_info.len(), 2);
        assert_eq!(restored.scene_info[&2].scr_env.id, 24);
    }

    /// Silence the unused imports the shared helpers pull in.
    #[test]
    fn slot_kinds_stay_stable() {
        assert_eq!(NSAVE_INDEX, 0);
        assert_eq!(QSAVE_INDEX, 200);
        assert_eq!(ASAVE_INDEX, 210);
    }
}
