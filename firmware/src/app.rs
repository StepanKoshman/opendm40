//! Application: all instruments run all the time (DMM, scope, generator);
//! only the view changes. Swipe left/right cycles the views, MENU opens the
//! menu, the bottom row holds the per-view buttons.
//!
//! Side keys (touch controller key codes 0..3, stock events 0x10 << code):
//!   0 MENU: menu.  1 RUN: DMM HOLD / scope run-stop; in the DMM views held
//!   for RUN_LONG_MS = AutoHold on/off (FR-01).
//!   2 AUTO: DMM range (V / A / ohm, on release: in autorange fix the
//!   current range, then each press the next higher manual range, wrapping;
//!   held for RUN_LONG_MS: back to the default autorange, AUTO+ on V; other
//!   functions: auto range at key-down) / scope auto-set.  3 MF: DMM range
//!   page (Hold & Limits page where the function has no range page).
//! Power key PD6: double click = touch / key lock, click while locked = DMM
//! sub-mode cycle, hold 1.5 s = power off (see tick()).

use crate::num::F32Ops;
use crate::clock::Clock;
use crate::dmm::{self, Button, Dmm, Reading};
use crate::gen::{self, Gen, Wave};
use crate::gesture::{self, Gesture};
use crate::meter::{Meter, Smooth};
use crate::mmio::{modify32, w32};
use crate::power::Power;
use crate::scope::{self, Scope};
use crate::ui::{self, View};

/// The stock-replica scope page (interaction, drag path, AUTO-set).
#[path = "scope_page.rs"]
mod scope_page;
/// Power meter: entry dialog, page taps, settings, SCPI (dmm::pw).
#[path = "app_power.rs"]
mod app_power;
/// The DMM wave view (scope page, source DMM: the AD2 stream).
#[path = "app_wave.rs"]
mod app_wave;
#[path = "app_press.rs"]
mod app_press;
#[path = "app_pages.rs"]
mod app_pages;
#[path = "app_rec.rs"]
mod app_rec;
#[path = "app_keypad.rs"]
mod app_keypad;
#[path = "app_persist.rs"]
mod app_persist;
#[path = "app_input.rs"]
mod app_input;
#[path = "app_alert.rs"]
mod app_alert;
#[path = "app_scpi.rs"]
mod app_scpi;
/// The DMM as CH2 of the MCX scope page (the AD2 stream alongside).
#[path = "app_ch2.rs"]
mod app_ch2;
/// Inrush current: open / arm / close / results / save (region C) and the
/// part that runs while the AD2 stream does (region B).
#[path = "app_inrush.rs"]
mod app_inrush;
#[path = "app_inrush_live.rs"]
mod app_inrush_live;
/// The protocol decoder view (region B: it runs while the scope streams).
#[path = "app_decode.rs"]
mod app_decode;
#[cfg(feature = "dec-log")]
#[path = "app_log.rs"]
mod app_log;
#[cfg(not(feature = "dec-log"))]
#[path = "app_log_off.rs"]
mod app_log;

pub use app_wave::WaveReq;

const TIM13_CCR1: u32 = 0x4000_1C34;
/// Offered stock options: dim 5/10/30 min/never, shutdown 10/30/60 min/never.
const DIM_MS: [u64; 4] = [300_000, 600_000, 1_800_000, 0];
const OFF_MS: [u64; 4] = [600_000, 1_800_000, 3_600_000, 0];
const DIM_TXT: [&str; 4] = ["5 min", "10 min", "30 min", "Never"];
const OFF_TXT: [&str; 4] = ["10 min", "30 min", "1 hour", "Never"];
/// Wake gate (stock FUN_08020248, stock/re/stock-ui-notes/interaction.md D.3):
/// after an idle dim the first touch / side key only restores the backlight,
/// and input is ignored for this long from it. opendm40 also drops the rest of
/// that waking touch or key press (its release would otherwise still tap):
/// the gate ends at the first touch-down / key-down after the window.
const WAKE_GATE_MS: u64 = 500;
const START: [View; 4] = [View::Dmm, View::Scope, View::Gen, View::Menu];
/// UF-28: the idle power-off is announced OFF_WARN_MS before (then every
/// OFF_WARN_STEP_MS): a toast and a beep at no less than ALERT_VOL %, so it
/// is heard also with the key & alert volume at 0 %.
const OFF_WARN_MS: u64 = 30_000;
const OFF_WARN_STEP_MS: u64 = 10_000;
const ALERT_VOL: u8 = 50;
/// A screenshot waits this long after a full repaint (`App::repaint_at`):
/// the DMM reading / chart / statistics come with the next reading (SLOW
/// 2.5/s; after a host LOG:STAT session the DMM restarts first), the status
/// bar and the scope trace with the next passes / frame. Device 2026-10-23:
/// a shot requested during a host session ran right after the repaint at
/// LOG:STAT OFF and held the bare page (S027: no reading, no chart).
const SHOT_SETTLE_MS: u64 = 1000;
/// A deferred toast's text, bytes (`App::toast_defer`; the toast box holds
/// ~30 characters of ASCII26).
const TOAST_LATER_MAX: usize = 48;
const TIM14: u32 = 0x4000_2000;
const BUZZER_ARR: u32 = 11200;
/// The danger alarm's low tone (danger.rs; doc 4.10): 200 MHz / 5 / 14000 =
/// 2.86 kHz, a major third under the stock 3.57 kHz.
const BUZZER_ARR_LO: u32 = 14000;
/// RUN held this long in a DMM view toggles AutoHold (the short press keeps
/// toggling HOLD at key-down, so HOLD has no added latency; the long press
/// then undoes that HOLD).
const RUN_LONG_MS: u64 = 1000;
/// The combined view's function band closes this long after the last tap.
const BAND_MS: u64 = 4000;
/// DMM page trend chart: two taps on the plot within this time are a double
/// tap (bargraph <-> history row).
const CHART_DOUBLE_MS: u64 = 400;
/// The beeper indicator stays this long after the beeper's condition last
/// held (`App::beep_ind`): its shortest on-time, and a contact that
/// chatters faster reads as one indication.
const BEEP_HOLD_MS: u64 = 150;
/// Combined view: the scope band paints at most one frame per this many ms
/// (25 fps; `App::sp_throttled`).
const COMBO_FRAME_MS: u64 = 40;
/// `App::sp_paint_pass`: a measurement cell in the same pass only after a
/// paint shorter than this (cycles, 4 ms).
const CELLS_AFTER_PAINT_CYC: u32 = crate::clock::HCLK_HZ / 250;
/// Scope drags kept for DBG:GEST?.
const GEST_N: usize = 32;

/// "Jack alerts" setting value (Settings > Alerts) of an alert mask.
fn alert_mask_name(b: &mut [u8; 16], m: u8) -> &str {
    use crate::sentinel::{M_AJACK, M_JACK};
    let m = m & M_JACK;
    match m {
        M_JACK => "ON",
        M_AJACK => "A-JACK only",
        0 => "OFF",
        _ => {
            let t = b"Mask ";
            b[..5].copy_from_slice(t);
            b[5] = b'0' + (m & 7);
            core::str::from_utf8(&b[..6]).unwrap_or("")
        }
    }
}

/// The USB volume (in force, asked for) read-only (vwrite.rs, decision
/// 2026-10-22 #6); a build without `vdisk` serves the writable SPI disk.
fn usb_ro() -> (bool, bool) {
    #[cfg(feature = "vdisk")]
    return (crate::vwrite::read_only(), crate::vwrite::read_only_pending());
    #[cfg(not(feature = "vdisk"))]
    return (false, false);
}

/// Menu-like pages (not instrument views): no view swipe, MENU steps back.
/// The FR-05 rate after `r` for every rate control (the DMM page chip, a tap
/// on the value, Settings > Multimeter "DMM rate"): resolution order FAST -> MED -> SLOW
/// -> FAST, from the stock's own behaviour (FAST: its 10/s moving reading,
/// 60000 counts, no extra digit) to the most digits. The chip and Settings
/// used to go FAST -> SLOW -> MED (the enum order; device check 540e056).
#[inline(never)] // size
fn next_rate(r: dmm::Rate) -> dmm::Rate {
    use dmm::Rate;
    match r {
        Rate::Fast => Rate::Medium,
        Rate::Medium => Rate::Slow,
        Rate::Slow => Rate::Fast,
    }
}

fn is_page(v: View) -> bool {
    matches!(
        v,
        View::Menu
            | View::Settings
            | View::Range
            | View::Keypad
            | View::Device
            | View::Limits
            | View::Record
            | View::Gallery
            | View::Firmware
            | View::Tcor
            | View::Inrush
            | View::Decode
            | View::GenMod
    )
}

/// Settings > Device "Versions": the list (fwlist.rs) with a valid overlay,
/// else the overlay's state (ovl.rs).
fn ovl_text() -> &'static str {
    match crate::ovl::state() {
        1 => crate::cold_str!("List >"),
        2 => crate::cold_str!("List > (overlay new)"),
        3 => crate::cold_str!("missing: full file"),
        4 => crate::cold_str!("other version"),
        5 => crate::cold_str!("flash error"),
        _ => crate::cold_str!("--"),
    }
}

/// Keypad targets of the temperature page (after the generator 0..2 / 5
/// and the limits 3 / 4).
const KP_T_OFFS: u8 = 6;
const KP_NTC_R25: u8 = 7;
const KP_NTC_BETA: u8 = 8;
/// The generator's modulation page (View::GenMod): modulation frequency,
/// AM depth, FM deviation.
const KP_MOD_F: u8 = 9;
const KP_AM_D: u8 = 10;
const KP_FM_DEV: u8 = 11;
/// The temperature correction page's keypad: slot KP_TCOR + i (dmm::TC_N:
/// T0; tcorpage.rs).
const KP_TCOR: u8 = 40;

/// "10.000" -> "10", "4.700" -> "4.7" (keypad prefill).
// The Record page's interval list: csvlog's indices, then "Fast".
const _: () = assert!(crate::csvlog::ON_CHANGE as usize == 4 && ui::REC_FAST == 5 && ui::REC_CHANGES.len() == crate::csvlog::CHANGES.len());

/// persist W_REC bits 8..9 <-> csvlog::CHANGES index: 0 (an older record)
/// stands for the default 1 % (index 1), 1 for 0.1 %, 2 for 5 %.
fn swap01(c: u8) -> u8 {
    if c < 2 { c ^ 1 } else { c }
}

fn trim_zeros(s: &str) -> &str {
    if !s.as_bytes().contains(&b'.') {
        return s;
    }
    s.trim_end_matches('0').trim_end_matches('.')
}

/// Unit text of the keypad (TEXT22): one glyph for deg C / deg F, micro as
/// "u" as everywhere else on the screen.
fn kp_unit_text(u: &'static str) -> &'static str {
    match u {
        "\u{b0}C" => "\u{2103}",
        "\u{b0}F" => "\u{2109}",
        "\u{b5}A" => "uA",
        "\u{b5}F" => "uF",
        u => u,
    }
}

pub struct App {
    pub dmm: Dmm,
    pub meter: Meter,
    pub scope: Scope,
    pub gen: Gen,
    pub view: View,
    back_view: View,
    dmm_view: ui::DmmView,
    pub bt_on: bool,
    backlight: u8,
    beep_on: bool,
    /// Stock settings (gui_v2_6.h section 2): dim / shutdown index into
    /// IDLE_MS, volume 0..100 %, start page, combined view for the menu row.
    dim_idx: usize,
    off_idx: usize,
    volume: u8,
    start_page: usize,
    /// Settings > Power "Mode Remember" (stock Other Settings, default OFF):
    /// a power-on continues the multimeter as it was (`restore`).
    mode_remember: bool,
    combo: View,
    /// Last touch / side key: the idle dim and the idle shutdown.
    last_input: u64,
    /// Last host activity (`note_host_activity`): the idle shutdown only.
    last_host: u64,
    /// DBG:IDLE <ms>: the shutdown time in ms instead of the Shutdown setting
    /// (0 = the setting). RAM only, for tests (emu/idletest.py).
    off_test_ms: u32,
    /// A slider (temperature offset) owns the current touch.
    /// Temperature page key drawn pressed (ui::temp_key), if any.
    tp_pressed: Option<u8>,
    /// A new NTC user R25 / Beta while that sensor is active: re-enter it
    /// (kp_apply has no clock).
    ntc_reenter: bool,
    /// Settings > Other "USB disk" as drawn (in force, asked for): a bus reset
    /// that applies the mode repaints the page.
    usb_ro_drawn: (bool, bool),
    /// Idle power-off warnings given since the last input (UF-28).
    off_warned: u64,
    dimmed: bool,
    /// Wake gate: start (the input that undimmed) and whether that touch /
    /// key press is still in progress, see WAKE_GATE_MS.
    wake_gate: Option<(u64, bool)>,
    pd6_since: Option<u64>,
    /// PD6 events are taken only after the key was seen released once (the
    /// stock key state starts at 4 = wait for release, FUN_0800b7e0/b87c), so
    /// the press that powered the unit on is not a click.
    pd6_armed: bool,
    /// Held >= 1.5 s: backlight off, beep, power off on release (FUN_080207e6).
    pd6_off: bool,
    /// Debounce: raw level, time it last changed, accepted level.
    pd6_raw: (bool, u64, bool),
    /// WAV:POINts (0 SCReen, u32::MAX MAXimum, else n) and WAV:FORMat WORD
    /// (scope_wav.rs; RAM only, as the other host settings).
    pub wav_points: u32,
    pub wav_word: bool,
    /// Debug: max duration (us) of scope poll / measurements / draw.
    pub prof: [u32; 3],
    persist_next: u64,
    /// Keypad target (0 frequency, 1 Vpp, 2 duty, 3 / 4 upper / lower DMM
    /// limit, 5 generator offset) and the typed text.
    kp_target: u8,
    kp_buf: [u8; 8],
    kp_n: usize,
    kp_mult: u8,
    /// Generator keypad: the text is the prefilled current value, selected
    /// (the first digit / '.' / backspace replaces it all).
    kp_sel: bool,
    /// The text was edited since the keypad opened (OK on an untouched
    /// prefill keeps the setting as it is, no re-rounding).
    kp_edit: bool,
    /// Keypad key drawn pressed since its touch-down (ui-review #11).
    kp_pressed: Option<u8>,
    /// Menu tile / list-page row or stepper key / generator box drawn
    /// pressed since its touch-down, on that view (ui-review #11).
    pressed: Option<(View, ui::RowPress)>,
    /// The item drawn pressed now (app_press.rs `press_flush`).
    press_shown: Option<(View, ui::RowPress)>,
    /// Touch-down time of `pressed`.
    press_t: u64,
    cur: ui::Cursors,
    /// Analog rail policy: false = Auto (default, stock-like: the rails the
    /// shown view needs, see update_rails), true = both rails always on.
    rails_both: bool,
    /// Host requests (SCPI / logger) that need a rail, kept until the next
    /// instrument view is shown.
    host_dmm: bool,
    /// A logger session owns the HY3131 (main.rs `busy`, set every pass):
    /// the DMM rail stays on whatever view is shown (fastlogtest --ui-nav:
    /// the Oscilloscope tile during a disk session dropped it, 0 rows).
    pub logger_busy: bool,
    /// A USB host has the meter configured (main.rs, every pass): "USB" in
    /// the status bar.
    pub usb_host: bool,
    host_scope: bool,
    /// Anti-drop: re-assert the latching V/A relay periodically (stock
    /// setting; the relay can flip on a mechanical shock).
    anti_drop: bool,
    relay_next: u64,
    /// Scope measurement items: stock ids, `scope_meas::CH2` set for the
    /// DMM channel's.
    meas_sel: [u8; crate::scope_meas::MAX_SEL],
    meas_n: usize,
    pub meas_res: crate::scope_meas::Results,
    /// The DMM channel's results (CH2), by stock id as `meas_res`.
    pub meas_res2: crate::scope_meas::Results,
    /// MF > Measure: the channel the next picked item measures (true: CH2).
    meas_src2: bool,
    roll: bool,
    /// Stock-replica scope page state (scope_page.rs), incl. AUTO-set.
    sp: scope_page::Sp,
    /// The wave view's next stream request for main.rs (app_wave.rs), and
    /// the DMM autorange to restore on exit (v_auto / a_auto code).
    wave_req: Option<WaveReq>,
    wave_auto: Option<u8>,
    /// A view change out of the live wave view, held until main.rs has
    /// stopped the stream (`show`, app_wave.rs `wave_exit_done`).
    wave_exit_to: Option<View>,
    /// The DMM CH2 on the MCX scope page (app_ch2.rs).
    ch2: app_ch2::Ch2,
    pub locked: bool,
    /// PD6 click timer (stock DMM key widget timer +0x48, 500 ms one-shot):
    /// a second release before it expires toggles the lock; on expiry the
    /// click cycles the DMM sub-mode while locked.
    pd6_click: Option<u64>,
    hist: [(f32, u8, &'static str); 5],
    hist_n: usize,
    hist_new: usize,
    /// The HV lightning as drawn (ui::hv_warning: 0 none, 1 stock, 2 small).
    hv_shown: u8,
    /// The beeper indicator (`beep_ind`): the last time the beeper's
    /// condition held, and the indicator as last drawn on the readout.
    beep_seen: u64,
    beep_drawn: u8,
    /// HOLD state (Meter::hold_state) | limit verdict << 8 as last painted
    /// to the DMM status label / limit badge; a mismatch means the label (and
    /// the frozen value) need a repaint. Compared in tick() so a toggle from
    /// the side key, a BT command or a limit change from SCPI repaint without
    /// a full static redraw (no framebuffer).
    hold_shown: u32,
    /// Time of the last tick (ms), for the reading path (AutoHold windows).
    now: u64,
    /// The second the temperature correction page last showed.
    status_sec_tcor: u64,
    /// RUN key went down at this time in a DMM view, or AUTO in a function
    /// with ranges (`run_key` 1 / 2), not released yet (long press = AutoHold
    /// toggle / default autorange, see RUN_LONG_MS).
    run_down: Option<u64>,
    run_key: u8,
    /// Limits keypad: the display unit the typed value is in.
    kp_unit: &'static str,
    /// Last limit-fail beep (rate limit for a reading that hovers at a limit).
    fail_beep_at: u64,
    /// Wrong-connection alert (sentinel.rs): the assertion last toasted,
    /// the start of the power meter's current-limit beep pattern (None:
    /// silent) and whether the pattern has the buzzer on.
    alert_seq: u32,
    alert_beep_t0: Option<u64>,
    alert_buzz: bool,
    /// Danger alarm (danger.rs, doc 4.10): the event state, the setting
    /// (danger::LOUD / VOLUME / OFF, persisted), the latest reading's
    /// dangerous alert (A-JACK, A-PROT with current flowing) and since when
    /// the readings are above the 10 A rating.
    alarm: crate::danger::Alarm,
    pub alarm_mode: u8,
    /// Settings > Alerts "Continuity beep": Always (true, the default) or
    /// with the volume (`ui::S_CONT`).
    cont_always: bool,
    danger_rd: bool,
    i10_since: Option<u64>,
    /// A fuse check was running at the last tick (`fuse_tick`).
    fuse_busy: bool,
    /// Hash of the temperature page's info line on screen (`temp_info_tick`).
    temp_info_h: u32,
    pub meas: [f32; 4],
    beep_until: u64,
    pub last_raw: Option<Reading>,
    /// Drawn instead of the meter's shown reading (dimmed, `Reading::prov`):
    /// the new function's placeholder after a switch, or a value a DMM gate
    /// still holds (`provisional`). Cleared by the next settled reading.
    prov: Option<Reading>,
    /// AUTO coupling: the mode (DC / AC part) the static view was drawn
    /// with (the bargraph's polarity; the V / A button shows the AUTO mark); 255 = not
    /// AUTO. A reading of the other part redraws it (`reading`).
    auto_drawn: u8,
    redraw: bool,
    meas_next: u64,
    pub power: Power,
    status_next: u64,
    /// Strip chart: one point per `chart_rate` x 10 ms (ui::TREND_RATES:
    /// 1/2/4/8/16 = 160/320/640 ms/div, 1.28/2.56 s/div).
    chart: [f32; ui::CHART_W as usize],
    chart_n: usize,
    chart_rate: u8,
    /// The time of the last tap on the trend chart's plot, for a double tap
    /// (`CHART_DOUBLE_MS`); 0 = none.
    chart_tap: u64,
    chart_next: u64,
    chart_unit: &'static str,
    chart_dec: u8,
    chart_dirty: bool,
    chart_cache: ui::ChartCache,
    /// Power-off confirm / toast over the view (dialog.rs); while set, the
    /// full redraw stays pending and nothing else draws.
    overlay: Option<crate::dialog::Overlay>,
    /// A toast that came while a confirm was up (`toast_defer`): its text
    /// (`toast_later_n` bytes, 0 = none) and colour, shown when the confirm
    /// has gone. The latest one wins.
    toast_later: [u8; TOAST_LATER_MAX],
    toast_later_n: u8,
    toast_later_ok: bool,
    /// A scope popup's tap is being handled: its toast waits for the popup
    /// repaint that ends the tap (`toast_later`), else the popup is drawn
    /// over it.
    toast_hold: bool,
    /// 3-finger swipe seen: take the screenshot in tick() once the view is
    /// drawn.
    shot_req: bool,
    /// Time of the last full repaint (`draw_static`): a requested shot waits
    /// SHOT_SETTLE_MS after it, so that the parts drawn by later passes (the
    /// DMM chart / statistics / status bar, the scope trace) are on the panel
    /// (device 2026-10-23: a shot deferred by a fast-log session was read
    /// right after `draw_static`, with no chart and half a status bar).
    repaint_at: u64,
    /// Combined view: the DMM function band is open until this time (0 =
    /// closed).
    band_until: u64,
    /// Meter strip: 0 / 1 (>= 30 V, HV badge) / 2 (>= 100 V) from the live
    /// value, and the REL / verdict badge alternation phase.
    hv_level: u8,
    /// Power meter: what the "I ranging" texts / the settings status line
    /// last drew (text keys, 0 = nothing; app_power.rs).
    pw_rng_key: u32,
    pw_status_key: u32,
    /// The W button's coupling as last drawn, `pw_btn_glyph`.
    pw_btn_coup: u8,
    /// Power meter coupling as last seen by `pw_tick` (255: not in the
    /// power meter) and the pending page after a change (0 none, 1 to
    /// draw, 2 drawn; app_power.rs).
    pw_coup_seen: u8,
    pw_pending: u8,
    /// Power Settings help line topic (ui::pw::HELP_*): the last tapped of
    /// the coupling row / "At load".
    pw_help: u8,
    strip_alt: bool,
    /// The last scope drags (target code, axis 0 H / 1 V, travel px, ms) for
    /// DBG:GEST?, oldest first once full (scope_page.rs).
    gest_log: [(u8, u8, i16, u16); GEST_N],
    gest_n: usize,
    /// Settings section shown (ui::SET_TABS).
    set_tab: u8,
    /// CSV recording (csvlog.rs): the function it records (a function
    /// change ends it), and whether REC is drawn in the status block.
    rec_func: u8,
    rec_shown: bool,
    /// The REC dot's blink phase last drawn (scope_ui::rec_blink).
    rec_dim_shown: bool,
    /// Record page: free bytes on the disk as scanned on page entry
    /// (csvlog::free_bytes; Err = busy / no disk), for the estimate.
    rec_free: Result<u32, crate::csvlog::GErr>,
    /// Where MENU / Back on the Record page return to: the page it was
    /// opened from (the range page's Record button, or Hold & Limits).
    rec_back: View,
    /// Record page interval "Fast" (the fast logger, fastlog.rs; volatile:
    /// not persisted) and the session request for main.rs, which owns the
    /// logger (`take_fast_req`).
    pub rec_fast: bool,
    fast_req: Option<FastReq>,
}

/// A fast-logger request from the Record page (main.rs `take_fast_req`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FastReq {
    /// Start a session of this many seconds (0 = until stopped / full).
    Start(u32),
    Stop,
    /// Save the inrush capture (app_inrush.rs: a session fed from the trace).
    Inrush,
}

fn backlight(pct: u8) {
    unsafe { w32(TIM13_CCR1, pct.min(100) as u32) };
}

/// Eight upper-case hex digits into `buf` (stock's "%.8X"), or "--" when the
/// boot-data word is erased flash.
fn fmt_sn(buf: &mut [u8; 8], sn: u32) -> &str {
    if sn == u32::MAX {
        return "--";
    }
    for (i, b) in buf.iter_mut().enumerate() {
        let d = (sn >> (28 - 4 * i)) as u8 & 0xF;
        *b = if d < 10 { b'0' + d } else { b'A' + d - 10 };
    }
    core::str::from_utf8(buf).unwrap_or("--")
}

/// "V<maj>.<min>" ("V<maj>" without a minor) into `buf`, or "--" when the
/// boot-data byte is erased flash (0xFF) so the Device page never shows a bogus
/// V255.x.
fn fmt_ver(buf: &mut [u8; 16], maj: u8, min: Option<u8>) -> &str {
    if maj == 0xFF {
        return "--";
    }
    // Decimal u8, no leading zeros (at most 3 digits each, "V255.255" fits).
    fn dec(buf: &mut [u8; 16], mut n: usize, v: u8) -> usize {
        for d in [100u8, 10, 1] {
            if v >= d || d == 1 {
                buf[n] = b'0' + v / d % 10;
                n += 1;
            }
        }
        n
    }
    buf[0] = b'V';
    let mut n = dec(buf, 1, maj);
    if let Some(min) = min {
        buf[n] = b'.';
        n = dec(buf, n + 1, min);
    }
    core::str::from_utf8(&buf[..n]).unwrap_or("")
}

fn buzzer_init() {
    unsafe {
        modify32(0x4002_3840, 0, 1 << 8); // TIM14 clock
        // PA7: AF9 (TIM14_CH1).
        modify32(0x4002_0000 + 0x20, 0xF << 28, 9 << 28);
        modify32(0x4002_0000, 3 << 14, 2 << 14);
        w32(TIM14 + 0x28, 4);
        w32(TIM14 + 0x2C, BUZZER_ARR - 1);
        w32(TIM14 + 0x18, (6 << 4) | (1 << 3));
        w32(TIM14 + 0x34, 0);
        w32(TIM14 + 0x20, 1);
        w32(TIM14 + 0x14, 1);
        w32(TIM14, 1 | (1 << 7));
    }
}

/// Buzzer duty (fraction of the period) at `vol` 0..100 % (stock: duty =
/// min(v/3, 0.99) * 0.5; 100 % = 0.495, the loudest the stock drives).
#[inline(never)] // size
fn buzz_k(vol: u8) -> f32 {
    // `mute` (test builds): every beep and alarm at duty 0.
    if cfg!(feature = "mute") {
        return 0.0;
    }
    let v = vol as f32 / 100.0;
    (if v < 0.9 { v / 3.0 } else { v.fmin(0.99) }) * 0.5
}

/// Buzzer on/off at `vol` 0..100 %.
fn buzzer(on: bool, vol: u8) {
    let duty = if on { (BUZZER_ARR as f32 * buzz_k(vol)) as u32 } else { 0 };
    unsafe { w32(TIM14 + 0x34, duty) };
}

/// The danger alarm's tone (danger::tone_at: 0 off, 1 high, 2 low) at `vol`
/// (100 = Loud). Re-asserted every pass, written only when the registers
/// differ (so the emulator's write log holds the edges): a key / tap beep
/// in between cannot leave the alarm muted or at its own duty. ARR and
/// CCR1 are preloaded (CR1 ARPE, CCMR1 OC1PE: `buzzer_init`), so a tone
/// change lands whole at the next period. Tone 0 also restores the stock
/// pitch (the end of the alarm: every other beep is at BUZZER_ARR).
fn buzzer_tone(tone: u8, vol: u8) {
    let arr = if tone == 2 { BUZZER_ARR_LO } else { BUZZER_ARR };
    let ccr = if tone == 0 { 0 } else { (arr as f32 * buzz_k(vol)) as u32 };
    unsafe {
        if crate::mmio::r32(TIM14 + 0x2C) != arr - 1 {
            w32(TIM14 + 0x2C, arr - 1);
        }
        if crate::mmio::r32(TIM14 + 0x34) != ccr {
            w32(TIM14 + 0x34, ccr);
        }
    }
}

/// Finish the on-device disk writers before the power goes (power-off, the
/// reset path in main.rs): the CSV recording is stopped and committed, a
/// screenshot finished (or stopped between two slices). Never cut their FAT
/// / directory writes. A csvlog commit does not start while a screenshot
/// runs, and a screenshot waits for a commit in flight: commit what can be
/// committed, finish the screenshot, then the last commit.
pub fn finish_disk_writes(now: u64) {
    // An update-file upload holds the disk (the others wait for it): drop it
    // first, nothing of it is linked yet (upload.rs).
    crate::upload::abort();
    // A fast-logger session (fastlog.rs): its last pages, the size, the
    // trim (the logger stops with the power; the ring's rest is dropped).
    crate::fastlog::finish_blocking(5000);
    crate::csvlog::finish_blocking(now);
    crate::screenshot::finish_blocking(8000);
    crate::csvlog::finish_blocking(now);
    // An idle-time erase of a free sector (screenshot.rs `prep_finish`).
    crate::screenshot::prep_finish();
}

impl App {
    /// Before a reset (main.rs `reset_at`: DBG:RESET, DBG:UPDATE, an
    /// install from the disk): backlight, generator output and scope
    /// acquisition off, then 20 ms for the supply to settle. A reset releases
    /// the power-hold pins (PE2 / PC4) until the ROM drives them again; a
    /// DBG:UPDATE right after a scope Save CSV sometimes ended in a power
    /// loss there (device 2026-11-01: POR + BOR at the next power-on, the
    /// loader never ran; why the load matters is inferred).
    pub fn quiesce_for_reset(&mut self, clk: &mut Clock) {
        backlight(0);
        let mut g = self.gen.s;
        g.on = false;
        self.gen.apply(g);
        self.scope.stop_hw();
        clk.delay_ms(20);
    }
}

/// Power off as the stock: both analog rails / power hold low. The callers
/// save the settings to the backup SRAM first (App::persist_now); the copy
/// in the settings file is brought up to date here (setfile.rs), after the
/// other disk writers finished.
fn power_off() -> ! {
    finish_disk_writes(0);
    crate::setfile::flush();
    unsafe {
        w32(0x4002_1000 + 0x18, 1 << (2 + 16)); // PE2 = 0
        w32(0x4002_0800 + 0x18, 1 << (4 + 16)); // PC4 = 0
    }
    crate::wdt::powered_off()
}

/// Stored DMM function code -> the function to start in (1 = DC V for
/// anything unknown). v2 stored the HY3131 mode (0..15, no AC+DC then); v3
/// stores `Dmm::func()`: 0..15, 16 / 17 = V / A AC+DC. Both number 0..15 the
/// same way. The mV modes (2, 3) restart as AC / DC V: AUTO steps down to mV
/// again by itself, AUTO+ stays on V (UF-21). The AUTO coupling (19 / 20,
/// dmm::FUNC_*_AUTO) restarts in AUTO: the setting is the function code, in
/// the same byte, so no layout change (an older opendm40 build loads it as DC
/// V). V and A keep no coupling of their own beyond this: a tap on V / A
/// from another function starts in DC, as the stock.
fn restore_func(version: u32, code: u8) -> u8 {
    let max = if version >= 3 { 17 } else { 15 };
    match code {
        // The power meter restarts as itself (owner 2026-10-22: a full
        // function); `pw_enter` resets the energy integrator.
        dmm::pw::FUNC => dmm::pw::FUNC,
        dmm::FUNC_V_AUTO | dmm::FUNC_A_AUTO => code,
        2 | 3 => code - 2,
        c if c <= max => c,
        _ => 1,
    }
}

impl App {
    pub fn new(clk: &mut Clock) -> Self {
        scope_page::sp_init();
        app_decode::init();
        let mut dmm = Dmm::new();
        crate::ident::set_model(dmm.model(), Dmm::model_raw());
        dmm.select(clk, 1);
        buzzer_init();
        App {
            dmm,
            meter: Meter::new(),
            scope: Scope::new(),
            gen: Gen::new(),
            view: View::Dmm,
            back_view: View::Dmm,
            dmm_view: ui::DmmView::new(),
            bt_on: true,
            backlight: 55,
            beep_on: true,
            dim_idx: 0,
            off_idx: 1,
            volume: 50,
            start_page: 0,
            mode_remember: false,
            combo: View::DmmScope,
            last_input: 0,
            last_host: 0,
            off_test_ms: 0,
            dimmed: false,
            wake_gate: None,
            pd6_since: None,
            wav_points: 0,
            wav_word: false,
            prof: [0; 3],
            persist_next: 0,
            kp_target: 0,
            kp_buf: [0; 8],
            kp_n: 0,
            kp_mult: b'H',
            kp_sel: false,
            kp_edit: false,
            kp_pressed: None,
            pressed: None,
            press_shown: None,
            press_t: 0,
            cur: ui::Cursors { x_on: false, y_on: false, x: [100, 300], y: [70, 210] },
            rails_both: false,
            host_dmm: false,
            usb_host: false,
            logger_busy: false,
            host_scope: false,
            anti_drop: true,
            relay_next: 0,
            meas_sel: [0, 10, 9, 11, 0],
            meas_n: 4,
            meas_res: crate::scope_meas::Results::NONE,
            meas_res2: crate::scope_meas::Results::NONE,
            meas_src2: false,
            roll: true,
            sp: scope_page::Sp::new(),
            wave_req: None,
            wave_auto: None,
            wave_exit_to: None,
            ch2: app_ch2::Ch2::NEW,
            locked: false,
            pd6_click: None,
            hist: [(0.0, 0, ""); 5],
            hist_n: 0,
            hist_new: 0,
            hv_shown: 0,
            beep_seen: 0,
            beep_drawn: 0,
            hold_shown: 0,
            status_sec_tcor: 0,
            now: 0,
            run_down: None,
            run_key: 1,
            kp_unit: "",
            fail_beep_at: 0,
            alert_seq: 0,
            alert_beep_t0: None,
            alert_buzz: false,
            alarm: crate::danger::Alarm::NEW,
            alarm_mode: crate::danger::LOUD,
            cont_always: true,
            danger_rd: false,
            i10_since: None,
            fuse_busy: false,
            temp_info_h: 0,
            meas: [0.0; 4],
            pd6_armed: false,
            pd6_off: false,
            pd6_raw: (false, 0, false),
            beep_until: 0,
            off_warned: 0,
            usb_ro_drawn: (true, true),
            tp_pressed: None,
            ntc_reenter: false,
            last_raw: None,
            prov: None,
            auto_drawn: 255,
            redraw: true,
            meas_next: 0,
            power: Power::new(),
            status_next: 0,
            chart: [0.0; ui::CHART_W as usize],
            chart_n: 0,
            chart_rate: ui::TREND_DEFAULT,
            chart_tap: 0,
            chart_next: 0,
            chart_unit: "",
            chart_dec: 0,
            chart_dirty: false,
            chart_cache: ui::ChartCache::new(),
            overlay: None,
            toast_later: [0; TOAST_LATER_MAX],
            toast_later_n: 0,
            toast_later_ok: false,
            toast_hold: false,
            shot_req: false,
            repaint_at: 0,
            band_until: 0,
            hv_level: 0,
            pw_rng_key: 0,
            pw_status_key: 0,
            pw_btn_coup: 0,
            pw_coup_seen: 255,
            pw_pending: 0,
            pw_help: 0,
            strip_alt: false,
            gest_log: [(0, 0, 0, 0); GEST_N],
            gest_n: 0,
            set_tab: 0,
            rec_func: 255,
            rec_shown: false,
            rec_dim_shown: false,
            rec_free: Err(crate::csvlog::GErr::NoDisk),
            rec_back: View::Limits,
            rec_fast: false,
            fast_req: None,
        }
    }

    /// The start-up after `new`: the kept settings, the generator, the first
    /// page. On its own: `new` builds the App straight into its static, and
    /// its temporaries are off the stack here.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
    pub fn boot(&mut self, clk: &mut Clock) {
        let a = self;
        crate::persist::init();
        // The backup SRAM record, or the newer / only copy in the settings
        // file on the SPI disk (setfile.rs; after a power-off the backup
        // SRAM holds none). A power-off starts a new measurement (owner
        // 2026-10-25): DC V and the measurement settings at their defaults;
        // only a reset (the backup SRAM) continues them, or Mode Remember ON
        // (restore).
        if let Some(rec) = crate::setfile::pick(crate::persist::load()) {
            let from_bkp = crate::setfile::info().0 == crate::setfile::From::Bkp;
            // (The third crash in a row: the measurement at its defaults, in
            // case its settings are what crashes.)
            a.restore(&rec, from_bkp && crate::persist::same_session() && crate::boot::crashes() < 3, clk);
        }
        backlight(a.backlight);
        let g = a.gen.s;
        a.gen.apply(gen::Settings { on: false, ..g });
        a.view = START[a.start_page];
        a.back_view = View::Dmm;
        let v = a.view;
        a.show(v, clk);
        if a.sp_on() {
            a.sp_enter(clk.now_ms());
        }
        // After a crash: say so (shown with the first page, `toast_later`).
        let t = match crate::boot::info().map(|i| i.reason) {
            Some(crate::boot::Reason::Fault) => crate::cold_str!("Restarted: fault, see Device info"),
            Some(crate::boot::Reason::Hang) => crate::cold_str!("Restarted: hung, see Device info"),
            Some(crate::boot::Reason::WdtRetry) => crate::cold_str!("Restarted: the firmware hung"),
            _ => "",
        };
        a.toast_later[..t.len()].copy_from_slice(t.as_bytes());
        a.toast_later_n = t.len() as u8;
    }

    fn beep(&mut self, now: u64, ms: u64) {
        if self.beep_on {
            buzzer(true, self.volume);
            self.beep_until = now + ms;
        }
    }

    #[inline(never)] // not inlined into its many callers (region B)
    fn show(&mut self, v: View, clk: &mut Clock) {
        if v != self.view && self.view == View::Scope && self.scope.wave_on() && crate::hy3131::streaming() {
            // Leaving the live wave view: the stream stops first (main.rs,
            // WaveReq::Stop, then `wave_exit_done` shows `v`). Until then
            // the view stays, so no page code (the menu's pressed feedback,
            // region C) runs while the stream ISR owns the bus (device
            // 92fb8fa: 1 late / overrun at 38400 at a MENU exit).
            self.wave_req = Some(WaveReq::Stop);
            self.wave_exit_to = Some(v);
            return;
        }
        if v != self.view {
            self.band_until = 0;
            self.sp_leave(clk.now_ms());
            if self.view == View::Scope && self.scope.wave_on() {
                // Leaving the wave view: MCX again, the DMM resumes; the
                // rails follow `v` below.
                self.wave_close(clk, false);
            }
            if self.view == View::Inrush {
                // Leaving the inrush page: the capture stops, the A
                // function's settings come back (app_inrush.rs).
                self.inrush_close(clk);
            }
            if self.view == View::Decode {
                // Leaving the decoder's frame log: it ends, the scope gets
                // its record buffer back (app_log.rs).
                self.log_close();
            }
            if matches!(v, View::Scope | View::DmmScope) {
                self.sp_enter(clk.now_ms());
            }
        }
        if is_page(v) && !is_page(self.view) {
            self.back_view = self.view;
        }
        if matches!(v, View::Dmm | View::DmmScope | View::Scope | View::Gen) {
            self.host_dmm = false;
            self.host_scope = false;
        }
        self.view = v;
        crate::fault::view(v as u8);
        self.update_rails(clk);
        self.redraw = true;
    }

    /// Analog rails (scope.rs rails(): DMM side PE2, scope / generator side
    /// PC4). Auto policy, stock-like per view: DMM view -> DMM rail, scope /
    /// generator views -> scope rail, DMM+Scope -> both; menu pages keep what
    /// is on. Also on while needed elsewhere: DMM rail while a BT phone is
    /// linked (it polls DMM readings) or a host DMM request (SCPI MEAS / READ,
    /// LOG:STATe ON) is pending; scope rail while the generator output is on
    /// or after a host scope / generator command. "Both always" keeps both on.
    /// With its rail off the scope is paused (Scope::poll returns nothing) and
    /// the DMM is suspended (Dmm::poll returns nothing): the screen, FETCh?
    /// and BT keep the last reading taken while the rail was on. When the DMM
    /// rail comes back its row is rewritten dmm::RAIL_SETTLE_MS later (any
    /// view, any reason: a page, a BT link, a host query).
    fn update_rails(&mut self, clk: &mut Clock) {
        let (mut d, mut s) = match self.view {
            View::Dmm => (true, false),
            View::DmmScope => (true, true),
            // The limits keypad is a DMM page: keep the rails as they are.
            View::Keypad if self.kp_dmm() => (self.scope.dmm_rail(), self.scope.powered()),
            // The wave view: the DMM side only (the MCX acquisition is idle).
            View::Scope if self.scope.wave_on() => (true, false),
            // The inrush page: the DMM side (the AD2 stream, then the DMM).
            View::Inrush => (true, false),
            // The decoder's frame log: the scope input; the DMM as it was.
            View::Decode => (self.scope.dmm_rail(), true),
            View::Scope | View::Gen | View::GenMod | View::Keypad => (false, true),
            _ => (self.scope.dmm_rail(), self.scope.powered()),
        };
        // A CSV recording (csvlog.rs) keeps the DMM measuring in every view.
        // So does the power meter (energy, the shunt state): every view.
        d |= self.host_dmm || self.logger_busy || (self.bt_on && self.power.bt_connected()) || crate::csvlog::active() || self.dmm.pw.on;
        // The DMM CH2 on the scope page streams from the DMM side.
        d |= self.ch2_want().is_some();
        s |= self.host_scope || self.gen.s.on;
        if self.rails_both {
            (d, s) = (true, true);
        }
        self.scope.rails(d, s, clk);
        let off = !self.scope.dmm_rail();
        self.dmm.set_suspended(clk, off);
    }

    /// SYST:RAIL: true = both always, false = Auto.
    pub fn set_rails_both(&mut self, both: bool, clk: &mut Clock) {
        self.rails_both = both;
        self.update_rails(clk);
    }

    /// The accuracy label's context (doc dmm-accuracy.md): None with
    /// Settings > Multimeter "Accuracy" OFF or REL in force (the manual specifies a
    /// reading, not a difference of two).
    pub(crate) fn acc_ctx(&self) -> Option<ui::Acc> {
        (self.dmm_view.acc_on && !self.meter.rel_active()).then(|| ui::Acc { model: self.dmm.model(), tc: self.dmm.t_sensor() == 0 })
    }

    /// The display unit for limits of the current function: the live
    /// reading's (if it is this function), else the base unit.
    fn lim_unit(&self) -> &'static str {
        let f = self.dmm.func_shown();
        match self.last_raw {
            // Power: the unit of P (the readout may show Wh / VAh).
            Some(r) if crate::meter::func_of(&r) == f => match r.power {
                Some(pv) => dmm::pw::reading_vals(&dmm::pw::PowerVals { main: dmm::pw::MAIN_P, ..pv }).0.unit,
                None => r.main.unit,
            },
            _ => match crate::meter::lim_slot(f) {
                crate::meter::LIM_POWER => "W",
                0 | 1 | 5 => "V",
                2 | 3 => "A",
                4 => "\u{3a9}",
                6 => "nF",
                7 => "Hz",
                _ => self.dmm.t_disp(0.0).1,
            },
        }
    }

    /// The host is talking to us (a USBTMC message, a Bluetooth SCPI line or
    /// phone-app frame, a USB disk READ / WRITE): counts as activity for the
    /// idle shutdown, so a host-driven session (SCPI polling, a firmware
    /// upload, a log or file being read out) never powers the unit off under
    /// the host. The idle dim still runs on touches and keys alone, and host
    /// activity does not undim: nobody is necessarily looking at the screen,
    /// and a dimmed backlight costs the session nothing.
    #[inline(never)] // size
    pub fn note_host_activity(&mut self, now: u64) {
        self.last_host = self.last_host.max(now);
    }

    /// The idle shutdown time in ms (0 = never): the Shutdown setting, or
    /// DBG:IDLE's test value.
    fn off_ms(&self) -> u64 {
        if self.off_test_ms != 0 {
            self.off_test_ms as u64
        } else {
            OFF_MS[self.off_idx]
        }
    }

    /// DBG:IDLE <ms> (0 = back to the Shutdown setting; `set`) and DBG:IDLE?
    /// -> <ms since the last touch / key>,<ms since the last input or host
    /// activity>,<shutdown ms, 0 = never> into `out` (emu/idletest.py).
    #[inline(never)] // its frame stays out of main.rs `run`
    pub fn dbg_idle(&mut self, set: Option<u32>, now: u64, out: &mut crate::scpi::Scpi) {
        if let Some(ms) = set {
            self.off_test_ms = ms;
            return;
        }
        let since = |t: u64| now.saturating_sub(t).min(u32::MAX as u64) as u32;
        out.len = 0;
        for (i, v) in [since(self.last_input), since(self.last_input.max(self.last_host)), self.off_ms() as u32].iter().enumerate() {
            if i > 0 {
                out.put_bytes(b",");
            }
            out.put_u32(*v);
        }
    }

    /// Repaint the whole view on the next drawing tick (main.rs: after the
    /// data-logger panel, dialog::log_panel).
    #[inline(never)] // size
    pub fn invalidate(&mut self) {
        self.redraw = true;
    }

    /// The full repaint of the view (`tick` when `redraw` is set).
    #[inline(never)] // its draw frames stay out of the callers' frames (run's)
    fn repaint(&mut self, now: u64) {
        self.redraw = false;
        // The full repaint drew any pressed item released.
        self.pressed = None;
        self.press_shown = None;
        self.scope_invalidate();
        self.chart_cache.invalidate();
        if !self.repaint_strips() {
            // The page's background fills wait for the widgets (lcd.rs
            // "deferred fills"); main.rs flushes after the tick.
            crate::lcd::defer_start();
            self.draw_static();
        }
        // What the tick draws after the page (status, chart, reading):
        // a batch as above.
        crate::lcd::defer_start();
        self.repaint_at = now;
        self.status_next = 0;
        self.chart_dirty = true;
        // draw_static() repaints the DMM reading (shown value + HOLD/RUN
        // label) from the meter, so the label now matches.
        self.hold_shown = self.shown_state();
    }

    /// The page drawn in strips (lcd.rs "strip rendering"): each pixel
    /// reaches the panel once, top to bottom, in its final colour. Only
    /// the pages whose drawing is the same on every pass (a full-screen
    /// fill first, then widgets from the app state; their caches are reset
    /// by the draw itself); false: not such a page, or the buffer is busy
    /// (a disk job holds diskbuf::ARENA): the caller draws directly.
    #[inline(never)]
    fn repaint_strips(&mut self) -> bool {
        let ok = match self.view {
            View::Menu | View::Settings | View::Gen | View::Scope => true,
            View::Range => self.dmm.hy_mode() != 15 && !self.dmm.pw.on,
            _ => false,
        };
        if !ok {
            return false;
        }
        let scope = self.view == View::Scope;
        if scope {
            self.draw_state();
            // The graph rows once (rendering the frame costs more than
            // drawing it), the drawing per strip.
            self.sp.uncover = 0;
            self.sp_prepare();
        }
        let Some(buf) = crate::diskbuf::strip_take() else {
            if scope {
                crate::lcd::defer_start();
                crate::scope_ui::invalidate();
                self.sp_draw_widgets();
                return true;
            }
            return false;
        };
        crate::lcd::strips(buf, || {
            if scope {
                crate::scope_ui::invalidate();
                self.sp_draw_widgets();
            } else {
                self.draw_static();
            }
        });
        if !crate::diskbuf::strip_give() {
            // A disk user took the buffer meanwhile: draw it again.
            crate::lcd::defer_start();
            self.draw_static();
        }
        true
    }

    /// Periodic work. `can_draw` is false before USB enumerated, while a
    /// screenshot is being read and for the whole of a data-logger session.
    /// Only drawing (and the 10 ms blocking relay re-assert) is skipped then:
    /// battery poll, settings save, the PD6 power key and the idle timers keep
    /// running. A no-draw period is host activity (a screenshot or a log
    /// session), so it holds off the idle shutdown: a log that runs
    /// longer than the shutdown time cannot power the unit off the moment it
    /// stops, with unread records in the ring.
    // Not inlined into main.rs `run`: its frame would add to the worst
    // stack path (it was inlined once DmmView::reading got a second caller).
    #[inline(never)]
    pub fn tick(&mut self, clk: &mut Clock, can_draw: bool) {
        let now = clk.now_ms();
        self.now = now;
        // UF-17: one bounded slice of a screenshot in flight (screenshot.rs).
        crate::screenshot::poll();
        if self.beep_until != 0 && now >= self.beep_until {
            buzzer(false, self.volume);
            self.beep_until = 0;
        }
        self.alert_beep(now);
        // The continuity / diode beeper (HY3131 CMP pin) has no loudness:
        // its own level, or off at volume 0 % unless "Continuity beep" is
        // Always (Dmm::poll applies a change).
        crate::hy3131::set_beeper(self.volume > 0 || self.cont_always);
        if !can_draw {
            self.note_host_activity(now);
        }
        self.power.poll(now);
        // Battery empty (power.rs BAT_CUT, two reads = 4 s): off before a
        // brown-out (device 2026-12-19: one looped through resets).
        if self.power.low_n >= 2 {
            self.bat_off();
        }
        // The external NTC (power.rs, every 2 s; NaN without it).
        self.dmm.set_ntc(self.power.ntc_t, now);
        self.gen.watch();
        // The DMM readout's temperature indicator (ui::bar_temp): the external NTC
        // while connected (live in every function, owner 2026-12-12), else
        // the HY3131 sensor (grey when this function does not read it or 5
        // min without a new value).
        let tc = self.dmm.tc_temp(now);
        // The tap that turns it off (`bar_t`, kept over a restart) is for
        // the chip's sensor, whose reads pause the readings: the NTC's
        // temperature shows always (owner 2026-12-12; 2026-12-22: gone
        // from the bar while TCOR:NTC? and the Temp correction page had it).
        let chip = self.dmm.ntc(now).is_none();
        let grey = chip && (!self.dmm.temp_live() || tc.is_some_and(|t| t.1 > 300_000));
        ui::set_bar_temp(tc.map_or(f32::NAN, |t| t.0), self.dmm.temp_f(), grey, chip && !self.dmm.bar_t);
        ui::set_sensor_i(self.dmm.t_excitation().map_or(f32::NAN, |e| e.2));
        self.persist(now);
        self.update_rails(clk);
        // Only with the DMM rail on (the relay is on the DMM side; a 10 ms
        // blocking call every 30 s on the scope page otherwise).
        if can_draw && self.anti_drop && self.scope.dmm_rail() && now >= self.relay_next {
            self.relay_next = now + 30_000;
            if self.relay_next > 30_000 {
                self.dmm.reassert_relay(clk);
            }
        }
        if self.band_until != 0 && now >= self.band_until && can_draw && self.overlay.is_none() {
            self.band_close();
        }
        // Idle dim / shutdown (stock defaults 5 min / 30 min) and the power
        // key PD6 (hold 1.5 s -> off). The dim counts touches and keys, the
        // shutdown host activity too (`note_host_activity`). On USB power
        // (PB10 or a configured host, autooff.rs) the shutdown timer does not
        // run, in any view: it counts afresh from the unplug (owner,
        // 2026-10-30).
        if crate::autooff::usb_power(self.power.pins(), self.usb_host) {
            self.note_host_activity(now);
        }
        let dim_idle = now.saturating_sub(self.last_input);
        let idle = crate::autooff::idle_ms(now, self.last_input, self.last_host);
        self.pw_tick(now);
        if DIM_MS[self.dim_idx] != 0 && dim_idle > DIM_MS[self.dim_idx] && !self.dimmed {
            self.dimmed = true;
            backlight(5);
        }
        if crate::autooff::off_due(idle, self.off_ms(), self.off_held()) {
            self.persist_now();
            power_off();
        }
        // Not while a screenshot reads the panel (its toast would land in the
        // rows not read yet; screenshot.rs "Frozen image").
        if !crate::screenshot::frozen() {
            self.off_warn(now, idle);
        }
        // RUN held in a DMM view: AutoHold on/off. The key-down already
        // toggled HOLD; set_ahold releases it again. AUTO held: the default
        // autorange.
        if self.run_down.is_some_and(|t| now.saturating_sub(t) >= RUN_LONG_MS) {
            self.run_down = None;
            if self.run_key == 2 {
                self.auto_key_end(clk, true);
            } else {
                let on = !self.meter.ahold;
                self.meter.set_ahold(on);
                self.dmm_view.invalidate();
                self.beep(now, if on { 200 } else { 60 });
                self.redraw |= self.view == View::Limits;
            }
        }
        // Power key PD6, as the stock (pressed = 1, pull-down; boot.rs
        // PD6_PRESSED_HIGH): press = activity (backlight back, FUN_08020248);
        // hold 1.5 s = backlight off + beep, power off on release
        // (FUN_080208c4 timer 0x5dc -> FUN_080207e6); release = click
        // (FUN_0803e53a): a second release within 500 ms toggles the touch /
        // key lock, a single click (500 ms timer expired, FUN_0803e000) cycles
        // the DMM sub-mode only while locked (touch is off then). The stock
        // handles the click only on the DMM screen; opendm40 toggles the lock in
        // every view and cycles the DMM sub-mode only in Dmm / DmmScope.
        // Debounce: a level counts after 20 ms stable (stock: 2 consecutive
        // 1 ms samples in the TIM7 ISR).
        let raw = unsafe { core::ptr::read_volatile(0x4002_0C10 as *const u32) } & (1 << 6) != 0;
        if raw != self.pd6_raw.0 {
            self.pd6_raw = (raw, now, self.pd6_raw.2);
        } else if now - self.pd6_raw.1 >= 20 {
            self.pd6_raw.2 = raw;
        }
        let pd6 = self.pd6_raw.2;
        if !pd6 {
            self.pd6_armed = true;
        }
        match (pd6 && self.pd6_armed, self.pd6_since) {
            (true, None) => {
                self.pd6_since = Some(now);
                self.last_input = now;
                // The power key silences the danger alarm too (doc 4.10).
                self.alarm.silence();
                if self.dimmed {
                    self.dimmed = false;
                    backlight(self.backlight);
                }
            }
            (true, Some(t)) if now - t > 1500 && !self.pd6_off => {
                self.pd6_off = true;
                backlight(0);
                self.beep(now, 100);
            }
            (false, Some(_)) => {
                self.pd6_since = None;
                if self.pd6_off {
                    self.persist_now();
                    power_off();
                }
                if self.pd6_click.take().is_some() {
                    self.locked = !self.locked;
                    self.status_next = 0;
                    self.beep(now, 150);
                } else {
                    self.pd6_click = Some(now + 500);
                }
            }
            _ => {}
        }
        if self.pd6_click.is_some_and(|t| now >= t) {
            self.pd6_click = None;
            if self.locked && matches!(self.view, View::Dmm | View::DmmScope) {
                let b = self.dmm.button();
                self.dmm.press(clk, b);
                self.func_changed();
                self.beep(now, 150);
            }
        }
        // A firmware file arrived on the USB disk (vwrite.rs): ask, unless
        // another confirm is up (then at its end), a screenshot is reading
        // the panel (then after it) or the data-logger panel is up (then
        // after the session: the confirm's box is taller than the panel and
        // nothing repaints the view under it during a session).
        #[cfg(feature = "vdisk")]
        if !crate::screenshot::frozen() && !crate::dialog::log_panel_shown() && !matches!(self.overlay, Some(o) if !matches!(o, crate::dialog::Overlay::Toast { .. })) {
            match crate::vwrite::take_dialog() {
                Some(true) => {
                    self.last_input = now;
                    self.sp_end_hold(now);
                    self.overlay = Some(crate::dialog::Overlay::FwInstall { until: now + crate::dialog::FW_MS });
                    self.redraw = true;
                    crate::dialog::fw_install(crate::ovl::ok());
                    self.beep(now, 150);
                }
                Some(false) => self.toast(now, crate::dialog::FW_BAD, false),
                None => {}
            }
        }
        if self.view == View::Settings && self.set_tab == ui::TAB_OTHER && self.usb_ro_drawn != usb_ro() {
            self.redraw = true;
        }
        self.fuse_tick(clk, now);
        self.pw_entry_tick(now, can_draw);
        if self.overlay.is_some_and(|o| now >= o.until()) {
            #[cfg(feature = "vdisk")]
            if matches!(self.overlay, Some(crate::dialog::Overlay::FwInstall { .. })) {
                crate::vwrite::answer(false);
            }
            if matches!(self.overlay, Some(crate::dialog::Overlay::FuseCheck { stage: 1, .. })) {
                self.dmm.fuse_cancel(clk);
                self.func_changed();
            }
            self.overlay = None; // power-off confirm auto-cancel / toast end
            self.redraw = true;
            // A toast over the data-logger panel: the panel again.
            crate::dialog::toast_gone();
        }
        self.prov_follow();
        if !can_draw || self.overlay.is_some() {
            return;
        }
        // ---- drawing only below this point.
        if self.redraw {
            self.repaint(now);
        }
        // Pressed feedback (app_press.rs): only while it changes.
        if self.pressed != self.press_shown && !crate::hy3131::streaming() {
            self.press_flush(now);
        }
        if self.sp.uncover != 0 {
            self.sp_uncover();
        }
        // A toast that came while a confirm was up, over the page again.
        if self.toast_later_n != 0 {
            self.toast_later_show(now);
            return;
        }
        if self.shot_req && now >= self.repaint_at + SHOT_SETTLE_MS {
            self.shot_req = false;
            self.screenshot(now);
            return;
        }
        if let Some(shot) = crate::screenshot::take_result() {
            self.shot_toast(now, shot);
            return;
        }
        if let Some(st) = crate::csvlog::take_result() {
            self.rec_toast(now, st);
            return;
        }
        if crate::csvlog::active() != self.rec_shown {
            self.rec_shown = !self.rec_shown;
            self.status_next = 0;
        }
        // Gallery (FR-16): one bounded disk / drawing slice per pass.
        // The temperature correction page: its temperature each second.
        if self.view == View::Tcor && now / 1000 != self.status_sec_tcor {
            self.status_sec_tcor = now / 1000;
            crate::tcorpage::top(&self.dmm, now);
        }
        if self.view == View::Gallery {
            crate::gallery::get().poll();
            // A scope record loaded as REF (the viewer's REF): the scope
            // with it (scope_ref.rs, in the GEN trace's place).
            if let Some(n) = crate::gallery::take_ref() {
                self.gallery_ref(n, clk);
            }
            return;
        }
        // The inrush page: its state line / button (app_inrush_live.rs).
        if self.view == View::Inrush {
            self.inrush_tick(now);
            return;
        }
        // The decoder's frame log: changed rows and counters (app_log.rs).
        if self.view == View::Decode {
            self.log_tick(now);
            return;
        }
        // HOLD toggled (side key, or a BT HOLD command in bt::serve which we do
        // not drive here)? The reading loop skips drawing while held
        // (meter.update returns None), so repaint the frozen value and the
        // HOLD/RUN label now instead of waiting for a reading that never comes.
        if self.hold_shown != self.shown_state() {
            self.hold_shown = self.shown_state();
            self.draw_reading();
        }
        if now >= self.status_next {
            self.status_next = now + 1000;
            let st = self.status(now);
            // The 1 s alternation phase: REL / limit verdict in the strip
            // badge, A-JACK / LIVE? with HOLD in the DMM status slot and
            // the strip badge (ui::slot_alert).
            self.strip_alt = !self.strip_alt;
            match self.view {
                View::Dmm => {
                    ui::status_right(&st);
                    if ui::alert_alternates(self.meter.hold_state(), self.live_alert()) {
                        self.draw_reading();
                    }
                }
                View::Gen => ui::gen_status(&st),
                View::Keypad if !self.kp_dmm() && self.kp_back() == View::Gen => ui::gen_status(&st),
                View::DmmScope => self.draw_reading(),
                View::Range if self.temp_page_on() => self.temp_info_tick(false),
                _ => {}
            }
        }
        // The REC dot's blink (1 s phases): the dot's box alone.
        let dim = crate::scope_ui::rec_blink(now);
        if self.rec_shown && dim != self.rec_dim_shown {
            self.rec_dim_shown = dim;
            let st = self.status(now);
            match self.view {
                View::Dmm => ui::status_rec_blink(&st, false),
                View::Gen => ui::status_rec_blink(&st, true),
                View::Keypad if !self.kp_dmm() && self.kp_back() == View::Gen => ui::status_rec_blink(&st, true),
                _ => {}
            }
        }
        // Strip chart point. Gated with the drawing: while logging the DMM
        // poll is suspended, so the reading is stale and would fill the
        // chart with a flat line. The live value: the chart keeps running
        // while AutoHold freezes the readout (not in a manual HOLD).
        if now >= self.chart_next {
            self.chart_next = now + self.chart_rate as u64 * 10;
            if let Some(r) = self.meter.live().copied() {
                // An empty chart takes the unit / digits of the reading
                // even while it reads OL: the axis labels name the
                // function shown, not the previous one (device check
                // 92fb8fa: cap "0.050MOhm", diode "MOhm", temperature "Hz").
                // A range change to another unit starts the chart over in
                // the new unit, also when the new range reads OL (#93: 3.3 V
                // on 6 V -> 600 mV kept the V trace and labels). Not under
                // HOLD: the readout keeps the held unit too.
                let unit_new = r.main.unit != self.chart_unit && !self.meter.hold;
                if unit_new || (self.chart_n == 0 && (r.main.unit != self.chart_unit || r.main.dec != self.chart_dec)) {
                    self.chart_unit = r.main.unit;
                    self.chart_dec = r.main.dec;
                    self.chart_n = 0;
                    self.chart_dirty = true;
                }
                if !self.meter.hold && !r.main.ol {
                    self.chart_dec = r.main.dec;
                    let n = self.chart.len();
                    if self.chart_n == n {
                        self.chart.copy_within(1.., 0);
                        self.chart[n - 1] = r.main.v;
                    } else {
                        self.chart[self.chart_n] = r.main.v;
                        self.chart_n += 1;
                    }
                    self.chart_dirty = true;
                }
            }
        }
        // Redraw the chart for every new point (stock: 10/20/40 ms per point).
        if self.chart_dirty && self.view == View::Dmm {
            self.chart_dirty = false;
            let st = self.meter.stats_disp();
            let side = ui::Side {
                max: st.map(|s| s.1),
                avg: st.map(|s| s.2),
                min: st.map(|s| s.0),
                sd: st.map(|s| s.3),
                rel: self.meter.rel_value(),
                secs: self.meter.stats.secs(now),
                rec: self.meter.stats.rec,
            };
            let rc = ui::RateChip { rate: self.dmm.rate() as u8, period_ms: self.dmm.reading_period_ms(), applies: self.dmm.rate_applies() };
            // DBG:PROF? "d.chart" (one trend point: columns + labels + side).
            crate::prof::enter(crate::prof::DCHART);
            let pv = self.meter.live().and_then(|r| r.power).filter(|_| self.dmm.pw.on);
            // The power meter never shows the DMM column (MAX / AVG / REL /
            // MIN), also not before its first reading ("I ranging...", #96).
            self.chart_cache.wave = self.wave_avail();
            ui::chart(&mut self.chart_cache, &self.chart[..self.chart_n], self.chart_dec, self.chart_rate, if self.dmm.pw.on { None } else { Some(&side) }, self.chart_unit, rc);
            if let Some(pv) = pv {
                ui::pw::side(&mut self.dmm_view.pwc, &pv);
            }
            crate::prof::exit(crate::prof::DCHART);
        }
    }

    /// What the DMM status label and limit badge show (see `hold_shown`),
    /// with the live alert (an alert that appears under HOLD shows at once).
    fn shown_state(&self) -> u32 {
        self.meter.hold_state() as u32 | (self.meter.verdict() as u32) << 8 | (self.live_alert() as u32) << 16
    }

    /// The wrong-connection alert of the live reading (sentinel.rs
    /// evaluates the hardware also while HOLD freezes the readout).
    fn live_alert(&self) -> crate::sentinel::Alert {
        self.meter.live().map_or(crate::sentinel::Alert::None, |r| r.alert)
    }

    /// The reading to draw: the shown (possibly frozen) one, with the live
    /// alert while HOLD / AutoHold hold it (decision 2026-10-22 #5: A-JACK
    /// / LIVE? alternate with HOLD in the status slot and the strip badge).
    /// A provisional reading / the placeholder (`prov`) instead, unless a
    /// HOLD / AutoHold capture freezes the readout or REL is on (the
    /// provisional value is not REL-corrected). A HOLD armed before the
    /// first settled reading (Meter::set_hold) shows `prov` with the HOLD
    /// label until that reading comes.
    pub(crate) fn shown_reading(&self) -> Option<Reading> {
        let hs = self.meter.hold_state();
        let free = matches!(hs, 0 | 2) || (hs == 1 && self.meter.shown().is_none());
        if let Some(p) = self.prov.filter(|_| free && !self.meter.rel_active()) {
            return Some(p);
        }
        let mut r = self.meter.shown().copied()?;
        if self.meter.hold_state() != 0 {
            r.alert = self.live_alert();
        }
        Some(r)
    }

    /// Make sure the DMM side is powered (SCPI / BT measurement requests).
    pub fn dmm_power(&mut self, clk: &mut Clock) {
        self.host_dmm = true;
        self.update_rails(clk);
    }

    /// X2-1 (s), Xf (Hz), Y2-1 (V) from the cursor positions (stock
    /// formulas); for CH2 the same times and Y2-1 at the CH2 V/div (its
    /// trace's scale: 0 V on the centre row, `ch2_rows`).
    fn cursor_values(&mut self) {
        let sc = &self.scope.s;
        let t_px = scope::SDIV[sc.tb] / crate::scope_ui::DIV_W as f32;
        let dx = (self.cur.x[1] as f32 - self.cur.x[0] as f32) * t_px;
        let x2_1 = if self.cur.x_on { dx.abs() } else { f32::NAN };
        let xf = if self.cur.x_on && dx.abs() > 0.0 { 1.0 / dx.abs() } else { f32::NAN };
        let rows = -(self.cur.y[1] - self.cur.y[0]) as f32 * 4.0 / 141.0;
        self.meas_res.v[7] = x2_1;
        self.meas_res.v[8] = xf;
        self.meas_res.v[17] = if self.cur.y_on { rows * self.scope.vdiv() } else { f32::NAN };
        let c2 = self.ch2.on && self.ch2.vdiv > 0.0 && !self.scope.wave_on();
        self.meas_res2.v[7] = if c2 { x2_1 } else { f32::NAN };
        self.meas_res2.v[8] = if c2 { xf } else { f32::NAN };
        self.meas_res2.v[17] = if c2 && self.cur.y_on { rows * self.ch2.vdiv } else { f32::NAN };
    }

    fn cursors_from_selection(&mut self) {
        let sel = &self.meas_sel[..self.meas_n];
        let has = |id: u8| sel.iter().any(|&s| crate::scope_meas::item(s) == id);
        self.cur.x_on = has(7) || has(8);
        self.cur.y_on = has(17);
        self.scope_invalidate();
    }

    /// Resistor Settings "Null" (owner 2026-12-18: three cells for three
    /// lead pairs). A tap: the next cell, 1 -> 2 -> 3 -> off -> 1. A long
    /// press (`store`): the reading now (the shorted leads, 0 ..
    /// dmm::OHM_NULL_MAX ohm, settled, without the null) into the active
    /// cell (off: cell 1, made active). Independent of REL; kept in the
    /// settings.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")] // region C: a tap on the Range page
    fn ohm_null_tap(&mut self, now: u64, store: bool) {
        let (cells, sel) = self.dmm.null_cells();
        let mut t = crate::scope_ui::Txt::new(crate::cold_str!("Null "));
        if !store {
            let s = (sel + 1) % 4;
            self.dmm.null_pick(s);
            if s == 0 {
                t.push(crate::cold_str!("off"));
            } else {
                t.push(["1", "2", "3"][s as usize - 1]);
                if cells[s as usize - 1] > 0.0 {
                    t.push(crate::cold_str!(": "));
                    let mut b = [0u8; 16];
                    t.push(crate::dmm::format(&mut b, cells[s as usize - 1], 3));
                    t.push(crate::cold_str!(" ohm"));
                } else {
                    t.push(crate::cold_str!(": hold to set"));
                }
            }
            self.toast(now, t.as_str(), true);
            return;
        }
        let raw = self.dmm.ohm_raw();
        match self.meter.live().copied() {
            Some(r) if r.mode == 10 && !r.main.ol && !r.prov && r.range < 7 && raw > 0.0 && raw <= crate::dmm::OHM_NULL_MAX => {
                let s = sel.max(1);
                self.dmm.set_null_cell(s as usize - 1, raw);
                self.dmm.null_pick(s);
                t.push(["1", "2", "3"][s as usize - 1]);
                t.push(crate::cold_str!(" = "));
                let mut b = [0u8; 16];
                t.push(crate::dmm::format(&mut b, self.dmm.ohm_null(), 3));
                t.push(crate::cold_str!(" ohm"));
                self.beep(now, 100);
                self.toast(now, t.as_str(), true);
            }
            _ => self.toast(now, crate::cold_str!("Null: short the leads first"), false),
        }
    }

    /// A CH2 item among the selected ones (other than the cursor
    /// readouts): CH2's measurements are computed.
    fn meas_ch2_wanted(&self) -> bool {
        use crate::scope_meas as sm;
        self.meas_sel[..self.meas_n].iter().any(|&s| sm::is_ch2(s) && !sm::is_inter(s) && !matches!(sm::item(s), 7 | 8 | 17))
    }

    /// Index of the current range in the MF page list.
    fn range_sel(&self) -> Option<usize> {
        let b = self.dmm.button();
        if !self.dmm.is_auto() {
            return self.range_sel_manual();
        }
        let want: Option<u8> = match b {
            Button::Volt if self.dmm.v_auto() == 1 => Some(255),
            Button::Amp if self.dmm.a_auto() == 1 => Some(255),
            _ => None,
        };
        ui::range_items(b).iter().position(|it| it.1 == want)
    }

    /// Index in the MF page list of the manual item for the range the DMM
    /// is in now (also while it autoranges).
    fn range_sel_manual(&self) -> Option<usize> {
        let want = Some(ui::range_code(self.dmm.hy_mode(), self.dmm.range() as u8));
        ui::range_items(self.dmm.button()).iter().position(|it| it.1 == want)
    }

    /// Temperature sensor name for the DMM status bar (temperature only).
    fn t_label(&self) -> Option<&'static str> {
        if self.dmm.hy_mode() == 15 { Some(ui::T_LABELS[self.dmm.t_sensor() as usize]) } else { None }
    }

    /// The AUTO coupling's provisional reading (a measured part, before its
    /// first decision): what READ? / MEAS? answer when AUTO_WAIT_MS runs out
    /// (main.rs). None for the placeholder and outside AUTO.
    pub fn auto_prov(&self) -> Option<Reading> {
        self.prov.filter(|p| p.cpl_auto && self.dmm.cpl_auto() && !p.main.v.is_nan())
    }

    /// The continuity / diode beeper indicator (ui::SHORT_STYLE: a green
    /// SHORT / BEEP band over the aux row, the digits green), after every
    /// DMM poll (5 ms; `polled` false while the logger owns the HY3131: no
    /// condition, off). On at once with the condition (`Dmm::beeping`:
    /// continuity's comparator, the diode pattern), off BEEP_HOLD_MS after
    /// it last held: a chattering contact reads as one indication.
    pub fn beep_ind(&mut self, now: u64, can_draw: bool, polled: bool) {
        let k = if polled { self.dmm.beeping() } else { 0 };
        let want = if k != 0 {
            self.beep_seen = now;
            k
        } else if self.dmm_view.short != 0 && polled && now < self.beep_seen + BEEP_HOLD_MS {
            self.dmm_view.short
        } else {
            0
        };
        self.dmm_view.short = want;
        if !can_draw || self.redraw {
            return;
        }
        match self.view {
            View::Dmm => {
                self.dmm_view.short_sync();
                if self.beep_drawn != want {
                    self.beep_drawn = want;
                    self.draw_reading();
                }
            }
            View::DmmScope if self.beep_drawn != want => {
                self.beep_drawn = want;
                self.sp_strip();
            }
            _ => self.beep_drawn = want,
        }
    }

    /// A provisional DMM reading (`Reading::prov`, switch-latency.md
    /// proposal 6): shown dimmed in place of the readout until the next
    /// settled reading; never reaches the meter (statistics, REL, limits,
    /// trend, CSV, beeps), BT (`last_raw`) or SCPI.
    pub fn provisional(&mut self, r: Reading, can_draw: bool) {
        self.prov = Some(r);
        if can_draw && !self.redraw && matches!(self.view, View::Dmm | View::DmmScope) {
            self.draw_reading();
        }
    }

    /// New DMM reading (always measured, whatever the view). Returns the
    /// live reading (REL applied) for SCPI READ? / MEAS?, also while HOLD or
    /// AutoHold freeze the readout (before, a HOLD made READ? wait forever).
    #[inline(never)] // size
    pub fn reading(&mut self, raw: Reading, can_draw: bool) -> Option<Reading> {
        self.last_raw = Some(raw);
        // A placeholder / provisional value on screen: this settled reading
        // replaces it now (not after the draw-rate limit).
        let had_prov = self.prov.take().is_some();
        if had_prov {
            self.meter.show_now();
        }
        if raw.cpl_auto && self.auto_drawn != 255 && matches!(self.auto_drawn, 0 | 2 | 4..=6) != raw.is_ac() && self.view == View::Dmm {
            // AUTO coupling switched the part shown: the bargraph's
            // polarity follows (static redraw of the DMM page; the V / A
            // button keeps the AUTO glyph, the glyph above the unit is the
            // reading's); REL and the statistics restart in Meter::update.
            self.redraw = true;
        }
        self.dmm_view.label = self.t_label();
        let now = self.now;
        let rel_was = self.meter.rel_active();
        let u = self.meter.update(&raw, now);
        if rel_was && !self.meter.rel_active() {
            // REL ended by the reading (an AUTO coupling switch): release
            // the range hold it took, as rel_toggle does (device check
            // 33b44bd: the range stayed MANU after the switch).
            self.dmm.hold_range(false);
        }
        // CSV recording: the unsmoothed reading (REL applied; csvlog.rs
        // header), one row per reading or per interval (the Record page's
        // setting, csvlog.rs); a function change ends it.
        if crate::csvlog::active() {
            let l = &u.raw;
            if crate::meter::func_of(l) != self.rec_func {
                crate::csvlog::stop();
            } else {
                use crate::csvlog::{F_HI, F_HOLD, F_LO, F_OL, F_REL};
                let mut f = 0u8;
                if l.main.ol {
                    f |= F_OL;
                }
                if self.meter.rel_active() {
                    f |= F_REL;
                }
                if self.meter.hold_state() != 0 {
                    f |= F_HOLD;
                }
                match self.meter.verdict() {
                    crate::meter::V_HI => f |= F_HI,
                    crate::meter::V_LO => f |= F_LO,
                    _ => {}
                }
                // The range's full scale in SI (on-change mode's threshold).
                let fs = crate::bargraph::mode_full_scale(l.mode, l.range, l.main.dec, l.main.unit) * crate::meter::unit_scale(l.main.unit);
                crate::csvlog::push(now, l.si, f, fs);
            }
        }
        let dmm_view = can_draw && !self.redraw && matches!(self.view, View::Dmm | View::DmmScope);
        // HV warning on the live value: it must not be frozen by AutoHold.
        // Strip: badge from 30 V (the stock red-value threshold), red band
        // from 100 V (the stock lightning threshold); V functions only.
        // Unsmoothed (FR-05): the warning must not lag.
        let l = &u.raw;
        // Power meter: the voltage channel.
        let v = match l.power {
            Some(p) if !p.v_ol => p.v,
            _ if l.mode <= 3 && !l.main.ol => l.si.abs(),
            _ => 0.0,
        };
        let hv_level = if v >= 100.0 { 2 } else if v >= 30.0 { 1 } else { 0 };
        let hv_changed = hv_level != self.hv_level;
        self.hv_level = hv_level;
        // DMM page: the stock >= 30 V red value (ui-review #13).
        self.dmm_view.hv_red = hv_level >= 1;
        if dmm_view && (u.show.is_some() || hv_changed || had_prov) {
            if self.pw_rng_key != 0 {
                // The first power reading after the "I ranging" texts (the
                // combined view: after its strip placeholder, #108).
                if self.view == View::Dmm {
                    ui::pw::ranging_clear();
                    self.dmm_view.invalidate();
                }
                self.pw_rng_key = 0;
            }
            self.draw_reading();
            self.hold_shown = self.shown_state();
        }
        if dmm_view && self.view == View::Dmm {
            // UF-30: the bar moves with every conversion (raw, pre-REL; also
            // while HOLD / AutoHold freeze the digits).
            crate::prof::enter(crate::prof::DBAR);
            self.dmm_view.bar_update(&raw);
            crate::prof::exit(crate::prof::DBAR);
        }
        if dmm_view {
            let hv = self.view == View::Dmm && l.mode <= 1 && !l.main.ol && l.si.abs() >= 100.0;
            // In the extra-digit layout (its cells from x 8) half size in
            // the aux row (ui::hv_warning).
            let slot = self.dmm_view.slot();
            let hv = if !hv { 0 } else if slot { 2 } else { 1 };
            if hv != self.hv_shown {
                ui::hv_warning(self.hv_shown, hv, slot);
                self.hv_shown = hv;
                // Its box (0, 80, 40, 64) may hold the power meter's
                // "@load" mark in the parts layout: redrawn with the next
                // reading.
                self.dmm_view.pwc.coup_invalidate();
            }
        }
        self.alert(now, &raw);
        // AutoHold capture: short beep; a capture that fails the limits (with
        // the fail beep on) gets the long fail beep instead. A live value
        // crossing out of the limits: long beep, at most once a second.
        let fail = matches!(self.meter.verdict(), crate::meter::V_HI | crate::meter::V_LO);
        let fail_beep = fail && self.meter.lim_beep;
        if u.captured {
            self.beep(now, if fail_beep { 400 } else { 80 });
        } else if u.fail_edge && fail_beep && now >= self.fail_beep_at + 1000 {
            self.fail_beep_at = now;
            self.beep(now, 400);
        }
        Some(u.live)
    }

    /// Poll the scope; draws the frame in scope views.
    #[inline(never)] // size
    pub fn scope_poll(&mut self, now: u64, can_draw: bool) {
        let cyc = || unsafe { core::ptr::read_volatile(0xE000_1004 as *const u32) };
        // A scope CSV that finished (UF-13): release the record, toast.
        // The decoder's frame log owns the input (app_log.rs): no frames.
        if self.scope.log_on() {
            self.log_poll(now);
            return;
        }
        self.sp_csv_poll(now);
        // The frequency counter (fcnt.rs, region C: not under the AD2 stream).
        if (self.scope.fcnt.want || self.scope.fcnt.running) && !crate::hy3131::streaming() {
            self.scope.fcnt_poll(now);
        }
        // The protocol decoder: a slice of a record decode (app_decode.rs).
        self.dec_step();
        // Drag / pinch on the scope page: no new frames and no acquisition
        // restart while the finger moves the shown frame (scope_page.rs);
        // only the page diff repaint.
        let page = self.sp_on() && can_draw && !self.redraw && self.overlay.is_none();
        let covered = self.sp.covered();
        crate::scope_ui::set_flush_short(self.view == View::DmmScope);
        // The DMM CH2's stream into its store (also during a drag).
        self.ch2_drain();
        if self.sp.frozen_or_pinch() {
            if page {
                // The drag redraw (DBG:PROF? "s.frame"; touch->frame latency
                // when the shown frame moved).
                crate::prof::enter(crate::prof::FRAME);
                self.sp_tick(now);
                crate::prof::exit(crate::prof::FRAME);
                if crate::scope_ui::graph().px > 0 {
                    crate::prof::drawn();
                }
            }
            return;
        }
        // A stopped scope renders its stored record once per change (a zoom,
        // a pan, a V/div step). While nothing may be drawn (a GRAM read-back
        // or an on-device screenshot holds the panel, a host log stream, a
        // pending view redraw, an overlay on the scope page) leave that
        // render pending: polled now, the frame would be dropped and the
        // screen would keep the old trace or the drag preview (device
        // 2026-10-26).
        if !self.scope.acquiring() && (!can_draw || self.redraw || (self.sp_on() && self.overlay.is_some())) {
            return;
        }
        // The last frame is still being painted in slices (a busy trace at
        // a fast timebase): finish it before taking the next record, else
        // the slices draw a new record each and one screen shows parts of
        // several (owner 2026-11-14, AM / FM at 100-200 ns/div: the trace
        // broken where the slices met). The record waits in BUF.
        // At most 32 passes held (a paint that never completes cannot stop
        // the scope).
        static HELD: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
        let held = HELD.load(core::sync::atomic::Ordering::Relaxed);
        if page && !covered && held < 32 && crate::scope_ui::painting() && self.scope.may_wait() {
            HELD.store(held + 1, core::sync::atomic::Ordering::Relaxed);
            self.sp_paint_pass(now, covered);
            return;
        }
        HELD.store(0, core::sync::atomic::Ordering::Relaxed);
        let t0 = cyc();
        crate::prof::enter(crate::prof::ACQ);
        let polled = if self.scope.wave_on() { self.wave_poll(now) } else { self.scope.poll(now) };
        crate::prof::exit(crate::prof::ACQ);
        self.prof[0] = self.prof[0].max(cyc().wrapping_sub(t0) / 200);
        if let Some(f) = polled {
            let n = f.data.len();
            // The screen columns for WAV:DATA? (scope_wav.rs, SRAM); roll
            // (#128): the middle of each column's min / max, 0 where the
            // roll has no data yet.
            for (i, w) in crate::scope_wav::screen().iter_mut().enumerate().take(if n > 0 { 400 } else { 0 }) {
                let a = i * n / 400;
                let b = ((i + 1) * n / 400).max(a + 1).min(n);
                let sum: u32 = (a..b).map(|i| f.data.at(i) as u32).sum();
                *w = (sum / (b - a) as u32) as u16;
            }
            if let (0, Some(cols)) = (n, f.cols) {
                for (w, &(lo, hi)) in crate::scope_wav::screen().iter_mut().zip(cols.iter()) {
                    *w = if lo == u16::MAX { 0 } else { (lo + hi) / 2 };
                }
                // No linear record (rolling; a stopped record zoomed out beyond
                // its length): no measurements, not the last frame's (#128).
                if !self.meas_res.v[19].is_nan() || !self.meas_res2.v[19].is_nan() {
                    self.meas_res = crate::scope_meas::Results::NONE;
                    self.meas_res2 = crate::scope_meas::Results::NONE;
                    self.cursor_values();
                    self.meas = [f32::NAN; 4];
                    self.sp.cells_due = true;
                }
            }
            if self.sp.autoset.is_some() {
                self.autoset_step(&f, now);
                return;
            }
            if scope_page::zero_cal_on() {
                self.sp_zero_step(&f, now);
                return;
            }
            // A stopped scope only emits a frame on a change (a zoom, a V/div
            // rescale): always measure those, they do not repeat.
            let fresh = (now >= self.meas_next || !self.scope.s.run) && !f.data.is_empty();
            if fresh {
                self.meas_next = now + 300;
                let t1 = cyc();
                crate::prof::enter(crate::prof::MEAS);
                self.meas_res = crate::scope_meas::compute(&f.data, f.fs as f32, &self.scope, self.sp.hires);
                self.meas_res2 = if self.meas_ch2_wanted() { self.ch2_meas(&f) } else { crate::scope_meas::Results::NONE };
                self.meas_inter(&f);
                self.sp_stat_push();
                self.cursor_values();
                crate::prof::exit(crate::prof::MEAS);
                self.prof[1] = self.prof[1].max(cyc().wrapping_sub(t1) / 200);
                let r = &self.meas_res.v;
                self.meas = [r[10], r[19], r[11], r[0]];
            }
            if !can_draw || self.redraw {
                // A one-shot capture (SINGle, DIGitize) that ended with this
                // frame stopped the scope: render its stored record on the
                // first pass that may draw, as a stopped zoom (above).
                if !self.scope.s.run {
                    self.scope.refresh();
                }
                return;
            }
            if page && covered {
                // A popup covers the page: keep the frame for later, no drawing.
                self.sp_frame(&f, now);
                self.sp_tick(now);
                return;
            }
            if page && self.sp_throttled(now) {
                // Combined view, frame not drawn: the last one's paint goes
                // on; fresh results still reach the cells.
                if fresh {
                    self.sp.cells_due = true;
                }
                self.sp_paint_pass(now, covered);
                return;
            }
            if page {
                let t2 = cyc();
                crate::prof::enter(crate::prof::FRAME);
                self.sp_frame(&f, now);
                // The screen update (the graph diff) waits for the next
                // pass's sp_tick (below): no pass does maths or frame +
                // paint (device check 2026-10-21), and USB is served
                // between the frame and its paint (f80524f: a frame pass
                // with paint was ~6 ms at ~50 fps, ping p50 11.8 ms). Frames
                // in back-to-back passes (roll, fast timebases) paint here,
                // as before, so the screen keeps up.
                if self.sp.paint_due && !fresh {
                    self.sp_tick(now);
                }
                self.sp.paint_due = true;
                crate::prof::exit(crate::prof::FRAME);
                crate::prof::drawn();
                self.prof[2] = self.prof[2].max(cyc().wrapping_sub(t2) / 200);
                // The cells follow on the next passes, one changed cell
                // each (device check 2026-10-21: measurement + frame + four
                // cells in one pass was ~32 ms).
                if fresh {
                    self.sp.cells_due = true;
                }
                return;
            }
        } else if page {
            self.sp_paint_pass(now, covered);
        }
    }

    /// A scope pass without a new frame to build: the paint of the last one
    /// (a slice, scope_ui FLUSH_BUDGET), then one changed measurement cell.
    fn sp_paint_pass(&mut self, now: u64, covered: bool) {
        self.wave_keep();
        let t0 = crate::prof::cyc();
        crate::prof::enter(crate::prof::PAINT);
        self.sp_tick(now);
        self.sp.paint_due = false;
        crate::prof::exit(crate::prof::PAINT);
        crate::prof::add(crate::prof::NPX, crate::scope_ui::graph().px.saturating_mul(200));
        // A long paint (a status change repaints the status badge and the
        // record bar, ~14 ms on the device model): the cell waits for the
        // next pass, so no pass stacks paint + cell (~10 ms) on top of the
        // acquisition (the wave view's ring holds 26.7 ms at 76 800 S/s).
        if self.sp.cells_due && !covered && crate::prof::cyc().wrapping_sub(t0) < CELLS_AFTER_PAINT_CYC {
            self.wave_keep();
            crate::prof::enter(crate::prof::MTXT);
            self.sp_cells_step();
            crate::prof::exit(crate::prof::MTXT);
        }
    }

    /// Combined view: a new frame within COMBO_FRAME_MS of the last painted
    /// one is not drawn (true). Device check c50425f, open input, 1 ms/div:
    /// a noise-triggered trace at 56.6 fps kept the loop painting in
    /// ~1.3 ms slices on almost every pass (s.paint 63 % CPU, ~11 ms of paint
    /// per frame), DBG:PING? p50 3.3 ms against the <= 2 ms target. The meter
    /// is the main thing there; 25 fps of the scope band is plenty. A
    /// running Auto / Normal record only: Single, STOP (frames on a change),
    /// roll (partial frames), the wave view and the Scope page are never
    /// throttled.
    fn sp_throttled(&mut self, now: u64) -> bool {
        let s = &self.scope.s;
        if self.view != View::DmmScope || !s.run || s.mode == scope::TrigMode::Single || self.scope.rolling() || self.scope.wave_on() {
            return false;
        }
        if now < self.sp.frame_next {
            return true;
        }
        self.sp.frame_next = now + COMBO_FRAME_MS;
        false
    }

    /// A stopped scope emits no frames on its own: ask it for one re-render
    /// of the stored record (settings / cursor changes, view redraw).
    #[inline(never)] // size
    fn scope_invalidate(&mut self) {
        self.scope.refresh();
    }

    /// Apply scope settings (hardware + acquisition restart); the page
    /// model picks the new values up on its next update. A STOP press
    /// re-renders only what `apply` asks for: a STOP mid-acquisition lets
    /// the capture run on to a full record (`Scope::apply`, `stop_req`) or keeps the frame on
    /// screen (`Scope::freeze`); a re-render here would draw the
    /// untriggered snapshot instead. Stopped, a zoom in past the
    /// record's resolution is taken back to `Scope::tb_floor` (the page's
    /// gestures toast "Max zoom", `sp_tb_floor_toast`).
    fn scope_set(&mut self, s: scope::Settings, now: u64) {
        let stop = self.scope.s.run && !s.run;
        self.scope.apply(s, now);
        if !stop {
            self.scope_invalidate();
        }
        self.sp_settings_changed();
    }

    fn gen_set(&mut self, s: gen::Settings) {
        self.gen.apply(s);
        if self.view == View::Gen {
            ui::gen_values(&self.gen);
        } else if self.view == View::GenMod {
            self.redraw = true;
        }
    }
}

impl App {
    /// After a DMM function / sub-mode change (function bar touch, locked
    /// PD6 click, SCPI CONF / MEAS / FUNC, BT command 06): HOLD, REL, statistics and the
    /// AutoHold window restart (meter.reset), the trend chart starts over
    /// for the new function, and the static DMM view (function bar, labels,
    /// chart axes) is redrawn. One path, so touch and SCPI give the same
    /// screen.
    /// `m` (as for select_func) is the current function (incl. the sensor).
    pub fn is_func(&self, m: u8) -> bool {
        let f = self.dmm.func();
        m == f || (m >= 32 && f == 15 && self.dmm.t_sensor() == m - 32)
    }

    /// The placeholder (`prov` with no value) follows a range / unit change
    /// made before the function's first reading: `CONF:CURR:DC 10` enters
    /// mA (`select`), then the 10 A row (device 6bc494a: "mA" for 0.8 s).
    fn prov_follow(&mut self) {
        let Some(p) = self.prov.filter(|p| p.main.v.is_nan() && !p.main.ol) else { return };
        let Some(n) = self.dmm.placeholder() else { return };
        if (n.mode, n.range, n.main.unit, n.main.dec) != (p.mode, p.range, p.main.unit, p.main.dec) {
            self.prov = Some(n);
            if matches!(self.view, View::Dmm | View::DmmScope) {
                self.redraw = true;
            }
        }
    }

    /// The range went from manual to AUTO (`was_auto` false; the AUTO key,
    /// the range page's AUTO / AUTO+ item, SCPI `<f>:RANG:AUTO ON` /
    /// `CONF:<f>`): the manual range's reading is no AUTO reading, so the
    /// placeholder (AUTO, dimmed dashes) until AUTO's first one, as after a
    /// function change. Before, the last manual reading stayed with MANU in
    /// the status bar (the label is the reading's) until AUTO's first
    /// reading: through a whole ohm autorange hunt on the device (c6a3ac3
    /// note 2: 0.1043 Mohm for 8 s).
    fn auto_entered(&mut self, was_auto: bool) {
        if !was_auto && self.dmm.is_auto() && !self.dmm.pw.on {
            self.prov = self.dmm.placeholder();
        }
    }

    fn func_changed(&mut self) {
        // A power meter dialog (wiring, Reset energy?, Zero / V cal) or the
        // fuse check's start / result dialog belongs to the page it was
        // opened on: a function change from SCPI / BT closes it (#104, #143;
        // it stayed over a page no longer redrawn). The fuse check's
        // measuring stage (1) has its own end path (`fuse_tick`).
        if matches!(
            self.overlay,
            Some(
                crate::dialog::Overlay::PowerEntry { .. }
                    | crate::dialog::Overlay::EnergyReset { .. }
                    | crate::dialog::Overlay::PowJob { .. }
                    | crate::dialog::Overlay::FuseCheck { stage: 0 | 2, .. }
            )
        ) {
            self.overlay_close();
        }
        self.meter.reset();
        // The new function's frame at once (switch-latency.md proposal 1):
        // its unit and dimmed dashes until the first reading.
        self.prov = self.dmm.placeholder();
        self.chart_n = 0;
        // No unit until the new function's first reading (the labels are
        // numbers only, never the previous function's unit).
        self.chart_unit = "";
        self.chart_dirty = true;
        self.redraw = true;
    }

    /// A slider owns the current touch (main.rs: capture it with
    /// gesture::Tracker::capture_direct, no raw moves). No DMM page has
    /// a slider since the temperature offset became a stepper.
    pub fn slider_active(&self) -> bool {
        false
    }
}
