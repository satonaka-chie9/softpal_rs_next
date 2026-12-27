//! Native built-in table of the ADV layer.
//!
//! `adv/adv.c` registers the built-ins with `set_proc()` in a fixed order and
//! an `inst_proc` operand indexes that array, so the registration order below
//! *is* the operand encoding. Transcribed from the engine sources recovered
//! from `haison.bin`.

/// Built-in names in registration order (operand value = index).
pub const PROC_NAMES: &[&str] = &[
    "proc_end", "proc_call", "proc_argv", "proc_argc",
    "proc_typeof", "proc_int", "proc_float", "proc_abs",
    "proc_rand", "proc_min", "proc_max", "proc_rgb",
    "proc_rgba", "proc_refer", "proc_credit", "proc_log_new",
    "proc_log_out", "proc_title", "proc_auto_save", "proc_set_pass",
    "proc_is_pass", "proc_set_flag", "proc_get_flag", "proc_event",
    "proc_scene", "proc_open_name", "proc_notice", "proc_place",
    "proc_autoplay", "proc_face", "proc_cv", "proc_vt",
    "proc_frame", "proc_text", "proc_vals", "proc_clear",
    "proc_gap", "proc_menu", "proc_wait", "proc_lsf_init",
    "proc_lsf_set", "proc_lsf_get", "proc_lsf_break", "proc_cg",
    "proc_cg_opt", "proc_cg_pos", "proc_cg_set", "proc_cg_get",
    "proc_cg_em", "proc_cg_clr", "proc_cg_disp", "proc_path",
    "proc_tween", "proc_trans", "proc_mot_set", "proc_mot_get",
    "proc_quake", "proc_flash", "proc_filter", "proc_effect",
    "proc_sync", "proc_movie", "proc_bgm_play", "proc_bgm_stop",
    "proc_bgm_vol", "proc_bgm_fx", "proc_amb_play", "proc_amb_stop",
    "proc_amb_vol", "proc_amb_fx", "proc_se_play", "proc_se_stop",
    "proc_se_wait", "proc_se_vol", "proc_se_fx", "proc_voc_play",
    "proc_voc_stop", "proc_voc_wait", "proc_voc_vol", "proc_voc_fx",
    "proc_bgv_play", "proc_bgv_stop", "proc_bgv_vol", "proc_bgv_fx",
    "proc_set_param", "proc_get_param", "proc_omake",
];

/// Name of a built-in operand, or `None` when the index is out of range.
pub fn proc_name(index: u32) -> Option<&'static str> {
    PROC_NAMES.get(index as usize).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_follows_the_native_register_order() {
        assert_eq!(PROC_NAMES.len(), 87);
        assert_eq!(proc_name(0), Some("proc_end"));
        assert_eq!(proc_name(1), Some("proc_call"));
        assert_eq!(proc_name(86), Some("proc_omake"));
        assert_eq!(proc_name(87), None);
    }

    #[test]
    fn every_entry_is_unique() {
        let mut names = PROC_NAMES.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), PROC_NAMES.len());
    }
}
