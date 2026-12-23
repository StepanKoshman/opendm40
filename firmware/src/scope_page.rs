//! The stock-replica scope page on the App side (../docs/history/stock-scope-port-plan.md
//! S4/S5): the stock interaction model (stock/re/docs/stock-scope-ui.md sec. 10) and
//! the responsive drag path, drawing through src/scope_ui.rs.
//!
//! Interaction (stock mode):
//! * selection on press: the marker grab zones (scope_ui::grab_rect: 48 px
//!   along the edge, from the screen edge 30 px past the glyph into the
//!   graph; the nearest glyph wins where they meet); a still tap on the
//!   selected marker cycles through the zones under the finger (the stock
//!   search order); the selected marker turns filled, the guide lines of the
//!   selection show from the press until 2 s after the last event;
//! * drag (owner 2026-11-01, as a Rigol DHO800/900; one item along one axis
//!   until the release): a drag that starts in a grab zone moves that
//!   marker along its own axis from the first move (level markers up /
//!   down: CH1, trigger level, runt level, math offset, Y cursors; time
//!   markers sideways: trigger position, X cursors, the FFT centre). A drag
//!   anywhere else picks its axis in the first 8 px (scope_ui::drag_axis):
//!   sideways moves the trigger position (a stopped record: its pan),
//!   up / down the selected level item (scope_ui::drag_item: CH1 unless a
//!   tap selected another; a drag from a marker zone does not change the
//!   selection, only a still tap does). A 4 px tap tolerance before the first move; the
//!   acquisition holds from the first move (no frame paint between the
//!   finger and the marker);
//! * timebase tap step (Settings "Scope tap step", docs/scope-scale-ux.md
//!   sec. 1): Halves (stock: a tap off the zones, left half slower, right
//!   half faster), Corners (default: only the two bottom corner zones step,
//!   a still hold there repeats; elsewhere a tap does nothing) or Off; the
//!   marker zones win over both. Value-preview tabs in the bottom corners
//!   (Corners: always; Halves: while a press is armed, 2 s after a step and
//!   on the first 3 page entries after power-on); the timebase badge flashes
//!   on every timebase change;
//! * top bar (opendm40, the stock one is not tappable): run badge = RUN/STOP,
//!   timebase badge = timebase list popup, trigger badge = Trigger tab; the right panel (owner 2026-11-02): four channel
//!   blocks CH1 / DMM / GEN / MATH, a title (CH1 popup, DMM / GEN on / off,
//!   the math popup; DMM held: the Wave view) and zoom in / out magnifiers;
//! * no page swipe (MENU leaves the page) unless Settings "Scope swipes" is
//!   on (swipes that start outside the graph area: top bar, panel);
//! Responsiveness (owner, 2026-10-13: "dragging the trace lags"): while a
//! drag is active the acquisition is not polled (no new frames, no restart
//! per event); each event re-renders the frame already shown from its
//! cached column rows, shifted / scaled (Graph::flush repaints only the rows
//! that change); the settings reach the hardware once, on release.
//! Pinch: horizontal = timebase, vertical = V/div, 1-2-5 steps, a value
//! bubble and a scaled preview of the shown frame; applied on release.
//! AUTO (autoset) follows the stock AUTO-set (scope_gen_ui_v2_6.h sec. 4)
//! with UF-04 (the user's coupling is kept; DC only if AC finds nothing).

use crate::num::F32Ops;
use super::*;
use crate::gesture::{Axis, Gesture};
use crate::scope_ui::{self as su, Model};
use crate::stockfont::{self as sf, rect, Rect};
use crate::touch::Point;

#[path = "scope_page_math.rs"]
mod scope_page_math;
#[path = "scope_page_touch.rs"]
mod scope_page_touch;
#[path = "scope_page_menu.rs"]
mod scope_page_menu;
#[path = "scope_page_auto.rs"]
mod scope_page_auto;

/// The zero calibration in progress (`sp_zero_start`): the range measured,
/// records seen since its settle time `t`, the time limit, the settings to
/// restore.
pub(super) struct ZeroCal {
    r: u8,
    k: u8,
    t: u64,
    end: u64,
    saved: scope::Settings,
}

pub(super) static mut ZC: Option<ZeroCal> = None;

/// A zero calibration runs (its records are not shown).
pub(super) fn zero_cal_on() -> bool {
    // SAFETY: main loop only.
    unsafe { (*core::ptr::addr_of!(ZC)).is_some() }
}

/// Guide lines stay this long after the last drag event / release (stock).
const GUIDE_MS: u64 = 2000;
/// UF-09: two taps within this time (and 30 px) are a double tap.
const DOUBLE_MS: u64 = 400;
/// Movement (px from the press) a touch may wobble and still be a tap; the
/// drag starts beyond it (with the accumulated delta, nothing is lost).
const TAP_TOL: i32 = 4;
/// Pressed-button feedback (one stock pressed colour frame), ms.
const PRESS_MS: u64 = 120;
/// Timebase badge flash / stepped tab pressed style after a step, ms.
const FLASH_MS: u64 = 150;
/// Halves: the tabs show on this many page entries after power-on.
const INTRO_ENTRIES: u8 = 3;
/// Persistence (Display tab: OFF, MIN, 1S, INF): layer period (ms).
const PERSIST_MS: [u64; 4] = [0, 40, 500, u64::MAX];

/// A touch on the scope page's drag area.
#[derive(Clone, Copy)]
pub(super) struct Touch {
    p0: Point,
    /// Last report seen / last point whose delta was applied.
    last: Point,
    applied: Point,
    far: i32,
    moving: bool,
    /// The press selected a marker zone (no timebase step on release; the
    /// drag moves that marker).
    hit: bool,
    t0: u64,
    /// Settings / cursors at the press (undo for a second finger); the
    /// settings are rebased after each Corners hold-repeat step.
    snap: scope::Settings,
    cur: ui::Cursors,
    /// Stopped scope: stored-record anchor at the press (pan base), and the
    /// pan so far (px).
    anchor: Option<usize>,
    pan: i32,
    /// The drag's axis (kept until the release): a grabbed marker's own
    /// axis from the press, else decided by the first AXIS_PX of travel.
    axis: Option<Axis>,
    /// The item it moves (time item if `axis` is H, else level item).
    item: u8,
    /// Selection before the press (sel_v, sel_h, last_h): a drag from a
    /// marker zone moves that marker but leaves the selection as it was
    /// (owner 2026-11-02); only a still tap selects.
    prev: (u8, u8, bool),
    /// Combined view: sub-row remainder of vertical moves.
    acc: i32,
    /// What moved (DBG:GEST? code) and its travel.
    code: u8,
    travel: i32,
    /// Tap step of the press (scope_ui::Arm: the side armed when no marker
    /// was hit, the hold repeats done).
    arm: su::Arm,
}

/// A touch on the timebase list (drag scroll / row tap).
#[derive(Clone, Copy)]
pub(super) struct ListTouch {
    p0: Point,
    y: i16,
    far: i32,
    acc: i32,
}

impl Touch {
    /// Still a tap: within the tap tolerance, not dragging.
    fn still(&self) -> bool {
        !self.moving && self.far <= TAP_TOL
    }
}

#[derive(Clone, Copy)]
pub(super) struct Pinch {
    axis: Axis,
    /// Index at the start (tb / range) and the previewed one; always inside
    /// the table of `axis` (scope_ui::pinch_step).
    i0: usize,
    i: usize,
    /// Span ratio (now / start): the live stretch of PINCH_LIVE.
    r: f32,
}

/// Pinch mode (scope_ui::PINCH_*; DBG:PINCH, RAM only).
static PINCH_MODE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(su::PINCH_STEP);

pub fn pinch_mode() -> u8 {
    PINCH_MODE.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn set_pinch_mode(m: u8) {
    PINCH_MODE.store(m.min(su::PINCH_LIVE), core::sync::atomic::Ordering::Relaxed);
}

/// Column rows (280-row model) of the frame shown, per engine column, and
/// what the frame was captured with: the base of every preview.
struct Cache {
    seg: [(i16, i16); scope::COLS],
    /// The GEN trace's and the DMM CH2's rows per engine column
    /// (docs/scope-gen-channel.md).
    gseg: [(i16, i16); scope::COLS],
    c2seg: [(i16, i16); scope::COLS],
    /// `Ch2::pos` the c2seg rows were made at (a drag previews the move).
    c2pos: i16,
    valid: bool,
    pos: i32,
    hpos: i32,
    /// V/div step (`Settings::vidx`, `scope::VSTEPS`) of the cached rows.
    range: usize,
    tb: usize,
    /// Persistence layers (model rows per graph column) and the swap time.
    ps_a: [(i16, i16); su::NCOL],
    ps_b: [(i16, i16); su::NCOL],
    ps_t: u64,
    /// A fresh frame for `sp_render` (the digital phosphor counts it once).
    fresh: bool,
}

// In the TCM without a flash image (the CPU's own memory: no wait while
// the DMA fills the record in SRAM); set up by `sp_init`.
#[cfg_attr(target_os = "none", link_section = ".tcm_buf")]
static mut CACHE: Cache = Cache {
    seg: [su::EMPTY; scope::COLS],
    gseg: [su::EMPTY; scope::COLS],
    c2seg: [su::EMPTY; scope::COLS],
    c2pos: 0,
    valid: false,
    pos: 0,
    hpos: 200,
    range: 8,
    tb: 13,
    ps_a: [su::EMPTY; su::NCOL],
    ps_b: [su::EMPTY; su::NCOL],
    ps_t: 0,
    fresh: false,
};

/// The shown frame's column rows (the decoder's bar, app_decode.rs).
pub(super) fn cache_seg() -> &'static [(i16, i16); scope::COLS] {
    &cache().seg
}

fn cache() -> &'static mut Cache {
    unsafe { &mut *core::ptr::addr_of_mut!(CACHE) }
}

/// Set the page buffers up in place (their statics are not loaded on the
/// device): the frame cache here, the graph in scope_ui.
#[inline(never)] // size
#[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
pub(super) fn sp_init() {
    let c = cache();
    for i in 0..scope::COLS {
        c.seg[i] = su::EMPTY;
        c.gseg[i] = su::EMPTY;
        c.c2seg[i] = su::EMPTY;
    }
    for i in 0..su::NCOL {
        c.ps_a[i] = su::EMPTY;
        c.ps_b[i] = su::EMPTY;
    }
    c.valid = false;
    c.pos = 0;
    c.hpos = 200;
    c.range = 8;
    c.tb = 13;
    c.ps_t = 0;
    c.fresh = false;
    su::init();
    crate::scope_ch2::init();
}

/// AUTO-set state (stock mode 4).
#[derive(Clone, Copy)]
pub(super) struct Autoset {
    phase: u8,
    idx: usize,
    round: u8,
    saved: scope::Settings,
    /// Records before this time are not used (range relays / offset PWM
    /// settle: stock 200 ms per candidate).
    settle: u64,
    /// Give up (stock 15 s abort timer).
    abort: u64,
    /// Phase 2 measured once more at the finer result range (refine).
    refined: bool,
    /// Phase 2: finest range allowed (a range that clipped is not taken).
    min_r: u8,
}

/// Math display (stock math popup / pill; UF-11: the FFT is computed by
/// src/fft.rs from the scope record, ABS from the shown columns).
#[derive(Clone, Copy)]
pub(super) struct Math {
    pub on: bool,
    /// 5 FFT, 6 ABS (stock S+0xd4).
    pub mode: u8,
    pub colour: u8,
    /// FFT dB/div (su::FFT_DB index) and the V/div of ABS / FFT in Vrms
    /// (su::VDIV_LABELS index).
    pub db: u8,
    pub vdiv: u8,
    pub vrms: bool,
    /// FFT window (fft::WIN_NAMES) and Hz/div choice (0..3 ascending, 3 =
    /// the widest 1-2-5 step that fits 0 .. Nyquist).
    pub win: u8,
    pub hz: u8,
    /// Offsets (rows): FFT 0 dBV / 0 Vrms row and ABS 0 V row = 140 + off.
    pub fft_off: i32,
    pub abs_off: i32,
    /// FFT centre frequency (Hz; clamped to the span when drawn, 0 = the
    /// span starts at DC).
    pub ctr: f32,
}

impl Math {
    pub const DEFAULT: Math = Math { on: false, mode: 5, colour: 1, db: 9, vdiv: 9, vrms: false, win: crate::fft::W_HANN, hz: 3, fft_off: -105, abs_off: 105, ctr: 0.0 };
    /// Offset of the active mode.
    fn off(&self) -> i32 {
        if self.mode == 5 { self.fft_off } else { self.abs_off }
    }
}

/// The spectrum job and result: 4 KB, TCM .bss (all-zero `Fft::new`). Its
/// 8 KiB work buffer is lent by the disk buffer arena (calbackup.rs
/// `fft_work`).
static mut FFT: crate::fft::Fft = crate::fft::Fft::new();
/// A frame was dropped because a disk job held the work buffer: ask for it
/// again (a stopped scope re-emits its record) once the buffer is back.
static mut FFT_RETRY: bool = false;
const _: () = assert!(crate::diskbuf::FFT_WORK == crate::fft::N);

fn fft() -> &'static mut crate::fft::Fft {
    unsafe { &mut *core::ptr::addr_of_mut!(FFT) }
}

/// The FFT work buffer (diskbuf.rs `fft_work`: the disk buffer arena;
/// `fresh` = a new job's load). None while a disk job holds it, or a disk
/// user wrote it since the load: the job in flight, if any, is dropped (the
/// last result stays) and the frame is asked again.
#[inline(never)] // size
fn fft_work(fresh: bool) -> Option<&'static mut crate::fft::Work> {
    let w = crate::diskbuf::fft_work(fresh);
    if w.is_none() {
        fft().abort();
        unsafe { FFT_RETRY = true };
    }
    w
}

/// FFT Hz/div choices (ascending) for a spectrum up to `nyq` Hz: the widest
/// 1-2-5 value whose 10 divisions fit 0 .. nyq and the three below it.
fn hz_opts(nyq: f32) -> [f32; 4] {
    let full = crate::fft::floor125(nyq / 10.0);
    let a = crate::fft::down125(full);
    let b = crate::fft::down125(a);
    [crate::fft::down125(b), b, a, full]
}

/// Scope page state.
pub(super) struct Sp {
    /// CH1 hidden (owner 2026-11-03): a second tap on the CH1 block with
    /// its popup open, as stock math (`su::Model::ch1_on`).
    pub ch1_off: bool,
    /// CH1 type Cur (CH1 popup > Probe > Type; owner 2026-11-04): CH1's
    /// values, V/div, trigger level and measurements in amperes.
    pub ch1_cur: bool,
    /// MF > Display > Hi-res: a column shows the mean of its samples, not
    /// their min .. max (owner 2026-11-12).
    pub hires: bool,
    /// MF > Display > Decay (Persist DPO / HOT): scope_dpo::DECAY_MS index.
    pub decay: u8,
    pub sel_v: u8,
    pub sel_h: u8,
    /// Group of the last selection (false = level / V, true = time / H).
    last_h: bool,
    pub guide_until: u64,
    pub touch: Option<Touch>,
    pub pinch: Option<Pinch>,
    /// A trigger-position drag's remainder (graph px x scope::COLS not yet
    /// a whole engine column; the graph has su::GW px per COLS columns).
    hpos_rem: i32,
    pub swipes: bool,
    /// The wide graph (the panel hidden by a swipe; su::wide).
    pub wide: bool,
    /// A touch that began on the panel / the wide graph's right edge: its
    /// touch-down x (the panel's own swipe, by the drag's travel).
    edge_x0: Option<u16>,
    /// The cursor tab hidden (a drag down from it; back with a swipe up
    /// from the measurement bar).
    pub cur_hide: bool,
    /// A touch that began on the measurement bar with the cursor tab
    /// hidden, at `edge_p0`.
    edge_y0: bool,
    edge_p0: Point,
    /// REF (scope_ref.rs): a request waiting for the stopped record (1;
    /// 2: the scope ran, runs again after the save), its record being
    /// saved, the run to resume then.
    /// MF > Measure: inter-channel items to REF (else to CH2).
    meas_bref: bool,
    ref_pend: u8,
    ref_saving: bool,
    ref_resume: bool,
    /// The RUN key's press time (ms; 0: not down).
    key_run: u64,
    pub press_fx: bool,
    pressed: u8,
    pressed_until: u64,
    pub colour: u8,
    pub bright: u8,
    pub grid: u8,
    pub persist: u8,
    pub autoset: Option<Autoset>,
    /// Drag in progress with the acquisition held (no polling).
    frozen: bool,
    /// Open stock popup (modal; the page under it is not repainted), the
    /// Measure cell under the finger, a slider being dragged (0 brightness,
    /// 1 grid), the "Sampling" box shown.
    pub popup: su::Popup,
    /// A closed popup to repaint over (`sp_uncover`; bit 0: the CH1 label
    /// was drawn grey, bit 1: the math label, bit 7: pending).
    pub uncover: u8,
    pressed_cell: Option<u8>,
    slider: Option<u8>,
    sampling: bool,
    /// Pinch bubble shown / to be (re)drawn.
    bubble: bool,
    bubble_dirty: bool,
    /// New measurement results not all drawn yet (`sp_cells_step`).
    pub cells_due: bool,
    /// A frame was built and its paint not started yet (scope_poll: the
    /// paint follows in the next pass without a frame).
    pub paint_due: bool,
    /// Combined view: no frame is painted before this time, ms
    /// (App::sp_throttled).
    pub frame_next: u64,
    /// Settings "Scope tap step" (scope_ui::TAP_*).
    pub tap_mode: u8,
    /// Halves: tabs shown until (after a step, on an intro page entry).
    tabs_until: u64,
    /// The side just stepped (pressed style) until `step_until`.
    step_until: u64,
    step_side: bool,
    /// Timebase badge flash: the timebase last seen, flash end.
    flash_tb: u8,
    flash_until: u64,
    /// Halves intro: page entries counted since power-on.
    entries: u8,
    /// Timebase list touch; timebase badge drawn while the list covers the
    /// page (timebase, flash).
    list: Option<ListTouch>,
    tb_drawn: (u8, bool),
    /// The REC mark's blink phase drawn while the page is covered (a popup
    /// leaves the top bar visible); None = not drawn since it was covered.
    rec_drawn: Option<bool>,
    /// UF-08: the press is on the cursor tab; the selection before the
    /// cursor tab turned the cursors on. UF-09: the last plain tap.
    cur_press: bool,
    /// The press picked the item that was already selected (a still tap
    /// then cycles to the next overlapping one, `sp_release`).
    presel: bool,
    cur_saved: Option<([u8; crate::scope_meas::MAX_SEL], usize)>,
    last_tap: Option<(u64, Point)>,
    /// Math display settings; what the FFT additions show (from `sp_math`).
    pub math: Math,
    fft_view: Option<su::FftAdd>,
    fft_hz: su::Txt,
}

impl Sp {
    /// A drag or pinch holds the acquisition (no polling).
    pub fn frozen_or_pinch(&self) -> bool {
        self.frozen || self.pinch.is_some()
    }

    /// The page is covered by a popup / box (no page drawing).
    pub fn covered(&self) -> bool {
        self.popup != su::Popup::None || self.sampling
    }

    pub const fn new() -> Sp {
        Sp {
            ch1_off: false,
            ch1_cur: false,
            hires: false,
            decay: crate::scope_dpo::DECAY_DEF,
            sel_v: 0,
            sel_h: 0,
            last_h: false,
            guide_until: 0,
            touch: None,
            pinch: None,
            hpos_rem: 0,
            swipes: false,
            wide: false,
            edge_x0: None,
            cur_hide: false,
            edge_y0: false,
            edge_p0: Point { x: 0, y: 0 },
            meas_bref: false,
            ref_pend: 0,
            ref_saving: false,
            ref_resume: false,
            key_run: 0,
            press_fx: true,
            pressed: 0,
            pressed_until: 0,
            colour: 2,
            bright: 100,
            grid: 50,
            persist: 0,
            autoset: None,
            frozen: false,
            popup: su::Popup::None,
            uncover: 0,
            pressed_cell: None,
            slider: None,
            sampling: false,
            bubble: false,
            bubble_dirty: false,
            cells_due: false,
            paint_due: false,
            frame_next: 0,
            tap_mode: su::TAP_DEFAULT,
            tabs_until: 0,
            step_until: 0,
            step_side: false,
            flash_tb: 0,
            flash_until: 0,
            entries: 0,
            list: None,
            tb_drawn: (255, false),
            rec_drawn: None,
            cur_press: false,
            presel: false,
            cur_saved: None,
            last_tap: None,
            math: Math::DEFAULT,
            fft_view: None,
            fft_hz: su::Txt::EMPTY,
        }
    }
}

/// Index of the probe factor in scope::PROBES (3 = x1).
fn probe_idx(p: f32) -> usize {
    scope::PROBES.iter().position(|&x| x == p).unwrap_or(3)
}

/// V/div label index (scope_ui::VDIV_LABELS) of a V/div step
/// (`Settings::vidx`) and probe (below 1 mV/div: the 1 mV label).
fn vdiv_idx(vidx: usize, probe: f32) -> u8 {
    (vidx + probe_idx(probe)).saturating_sub(2).min(21) as u8
}

/// Rows (min, max) of graph column `j`: the engine columns it covers (one
/// while the graph has scope::COLS columns).
pub(super) fn col_rows(seg: &[(i16, i16); scope::COLS], j: usize) -> (i16, i16) {
    let (a, b) = (su::eng_of_col(j as i32) as usize, (su::eng_of_col(j as i32 + 1) as usize).min(scope::COLS));
    if b <= a + 1 {
        return seg[a];
    }
    let (mut lo, mut hi) = (i16::MAX, i16::MIN);
    for &(p, q) in &seg[a..b] {
        if p <= q {
            lo = lo.min(p);
            hi = hi.max(q);
        }
    }
    if lo > hi { su::EMPTY } else { (lo, hi) }
}

/// One screen of `n` codes into the phosphor (`App::sp_dpo_hits`; region B,
/// compiled for speed: half of a phosphor frame's time). A code c is at
/// `at.0 + at.1 * c` 1/16 rows below the graph's first (0 ..= `end`).
#[inline(never)]
#[cfg_attr(target_os = "none", optimize(speed))]
fn dpo_screen(w: &crate::pack10::Codes, n: usize, at: (f32, f32), end: i32, hires: bool, main: bool) {
    let Some(mut pen) = crate::scope_dpo::pen(main) else {
        return;
    };
    // Whole numbers from here on, 1 / 4096 of a 1/16 row (codes to 1023: a
    // trace up to 58 graphs off its place).
    const Q: f32 = 4096.0;
    let (q0, q1) = ((at.0.fclamp(-262_144.0, 262_144.0) * Q) as i32, (at.1.fclamp(-255.0, 255.0) * Q) as i32);
    let gw = su::GW as usize;
    // The column before (none: a bar that joins nothing).
    let (mut pa, mut pb) = (i32::MIN, i32::MAX);
    let mut run = crate::pack10::MmRun::new();
    let mut nx = 0;
    for j in 0..su::NCOL {
        let a = nx;
        nx = (j + 1) * n / gw;
        let b = nx.max(a + 1).min(n);
        let (lo, hi) = if hires && b - a >= 2 {
            let r = (at.0 + at.1 * w.mean(a, b)) as i32;
            (r, r)
        } else {
            let (cl, ch) = run.min_max(w, a, b);
            let (r1, r2) = ((q0 + q1 * cl as i32) >> 12, (q0 + q1 * ch as i32) >> 12);
            (r1.min(r2), r1.max(r2))
        };
        let (x, y) = (lo.min(pb), hi.max(pa));
        (pa, pb) = (lo, hi);
        // Off the graph: nothing (the clamp would put it on its edge rows).
        if y >= 0 && x <= end {
            pen.hit(j, 16 + x.max(0), 16 + y.min(end));
        }
    }
}

/// The cached (engine) columns s0 .. s1 that graph column j shows with a
/// time scale `kx` around the trigger column.
/// (Graph column j shows the engine columns from j * ENG_PER_COL.)
#[cfg_attr(target_os = "none", optimize(speed))]
fn preview_cols(c: &Cache, j: i32, hpos: i32, kx: f32) -> (i32, i32) {
    let (s0, s1) = if kx == 1.0 && su::GW as usize == scope::COLS {
        let s = j - (hpos - c.hpos);
        (s, s + 1)
    } else {
        let (ja, jb) = if su::GW as usize == scope::COLS { (j as f32, (j + 1) as f32) } else { (j as f32 * su::ENG_PER_COL, (j + 1) as f32 * su::ENG_PER_COL) };
        let a = c.hpos as f32 + (ja - hpos as f32) / kx;
        let b = c.hpos as f32 + (jb - hpos as f32) / kx;
        let fl = |v: f32| if v >= 0.0 || v == (v as i32) as f32 { v as i32 } else { v as i32 - 1 };
        let (a, b) = (fl(a), (-fl(-b)).max(fl(a) + 1));
        (a, b)
    };
    (s0.clamp(0, scope::COLS as i32), s1.clamp(0, scope::COLS as i32))
}

/// Rows of the frame (13 + 280-row model) a pinch / pan preview maps: the
/// cached columns `cols` (preview_cols) with a vertical scale `ky` around the
/// zero row. `seg`: CH1's, the GEN trace's or CH2's cached rows (CH2 with
/// `d_pos` 0, `ky` 1: its scale is not CH1's).
#[cfg_attr(target_os = "none", optimize(speed))]
fn preview_rows(c: &Cache, seg: &[(i16, i16); scope::COLS], cols: (i32, i32), d_pos: i32, ky: f32, zr: f32) -> (i16, i16) {
    let (mut lo, mut hi) = (i32::MAX, i32::MIN);
    for &(a, b) in seg.get(cols.0 as usize..cols.1 as usize).unwrap_or(&[]) {
        if a > b {
            continue;
        }
        lo = lo.min(a as i32);
        hi = hi.max(b as i32);
    }
    if lo > hi {
        return su::EMPTY;
    }
    let map = |r: i32| -> i32 {
        if ky == 1.0 {
            r + d_pos
        } else {
            let z0 = 140 + c.pos;
            (zr + (r - z0) as f32 * ky) as i32
        }
    };
    let (a, b) = (map(lo), map(hi));
    (a.min(b).clamp(-30000, 30000) as i16, a.max(b).clamp(-30000, 30000) as i16)
}

impl App {
    /// The page model from the engine and the page state.
    pub(super) fn sp_model(&self, now: u64) -> Model {
        let s = &self.scope.s;
        let sp = &self.sp;
        let status = if !s.run {
            su::ST_STOP
        } else if self.scope.rolling() {
            su::ST_RUN
        } else {
            self.scope.status.min(3)
        };
        let record = self.scope.record_frac();
        // Tap-step tabs: the side a still press armed (not once it drags or
        // a pinch took over), else the side just stepped.
        let armed = sp.touch.filter(|_| sp.pinch.is_none()).and_then(|t| t.arm.armed(t.still()));
        let pressed = armed.or(if now < sp.step_until { Some(sp.step_side) } else { None });
        let mut tabs = su::tabs_of(sp.tap_mode, s.tb as u8, self.tb_top(), now < sp.tabs_until, pressed);
        let wave = self.scope.wave_on();
        if wave && s.tb <= scope::WAVE_TB_MIN {
            tabs &= !(su::TAB_SHOW_R | su::TAB_PRESS_R); // no faster wave timebase
        }
        let amps = if wave { self.scope.wave_scale_now().amps } else { self.sp.ch1_cur };
        Model {
            status,
            tb: s.tb as u8,
            vdiv: vdiv_idx(s.vidx(), s.probe),
            probe: probe_idx(s.probe) as u8,
            ac: s.ac,
            trig_row: s.trig_row as i16,
            trig_v: if s.tsrc == scope::TSRC_CH2 && !wave { self.scope.ch2_level() } else { self.scope.trig_volts() },
            trig_a: crate::scope_ch2::store().scale().amps,
            rising: s.rising,
            trig_px: su::col_of_eng(s.hpos) as i16,
            pos: s.pos as i16,
            colour: sp.colour,
            bright: sp.bright,
            grid: sp.grid,
            sel_v: sp.sel_v,
            sel_h: sp.sel_h,
            guide: now < sp.guide_until || sp.touch.is_some_and(|t| t.hit || t.moving),
            xcur: if self.cur.x_on { Some([self.cur.x[0] as i16, self.cur.x[1] as i16]) } else { None },
            ycur: if self.cur.y_on { Some([self.cur.y[0] as i16, self.cur.y[1] as i16]) } else { None },
            battery: self.power.shown_bars(now / 1000 & 1 == 1),
            charging: self.power.on_charger(),
            usb: self.usb_host,
            bt: self.bt_on && self.power.bt_connected(),
            roll: self.scope.rolling(),
            record,
            // Combined view: the strip's GEN badge shows it instead.
            gen_hz: if self.gen.s.on && self.view == View::Scope { self.gen.actual_hz() } else { 0.0 },
            ch1_open: matches!(sp.popup, su::Popup::Ch1(_)),
            // The Wave view's CH1 is the DMM's reading: always shown.
            ch1_on: !sp.ch1_off || wave,
            math_open: matches!(sp.popup, su::Popup::Math(_)),
            pressed: if now < sp.pressed_until { sp.pressed } else { 0 },
            combined: self.view == View::DmmScope,
            tabs,
            tb_flash: now < sp.flash_until,
            math_on: sp.math.on,
            math_mode: sp.math.mode,
            math_colour: sp.math.colour,
            math_off: sp.math.off().clamp(-400, 400) as i16,
            math_scale: self.math_scale(),
            fft_hz: sp.fft_hz,
            fft: sp.fft_view,
            runt_row: (s.ttype == crate::trigsoft::RUNT).then_some(s.runt_row as i16),
            cur_tab: self.sp_cur_state(),
            // The source badge on the Scope page of builds with the stream
            // ISR (none in the combined view, none without: the stock page).
            // (The MCX | DMM source badge is gone, owner 2026-11-02: the
            // DMM block switches the Wave view, `sp_panel`.)
            wave,
            amps,
            // The V/div text from the value (fmt_div) also off the Wave
            // view: `vdiv`'s label is wrong with a x2 / x5 ... probe (#133).
            wvdiv: self.scope.vdiv(),
            ch1_txt: if wave { self.wave_func_label() } else { "" },
            // Both scope views (the combined view's strip badge no longer
            // shows REC: one look everywhere).
            rec: crate::csvlog::active(),
            rec_dim: su::rec_blink(now),
            rec_unit: su::rec_unit(self.rec_func),
            dec: self.dec_band(),
            dec_gen: self.dec_gen_shown(),
            tsrc: if wave { scope::TSRC_CH1 } else { s.tsrc },
            ch2_on: self.ch2.on && !wave,
            ch2_txt: self.ch2_label(),
            ch2_pos: self.ch2.pos,
            gen_on: self.scope.gen_trace,
            gen_txt: self.gen_label(),
            ctr: if wave || crate::hy3131::streaming() { su::Txt::EMPTY } else { su::Txt::new(self.scope.fcnt.text()) },
        }
    }

    /// The unit of CH1's values: "A" in the Wave view's current rows and with
    /// CH1 type Cur, else "V".
    #[inline(never)] // size
    fn ch1_unit(&self) -> &'static str {
        if if self.scope.wave_on() { self.scope.wave_scale_now().amps } else { self.sp.ch1_cur } { "A" } else { "V" }
    }

    /// Math pill second line: FFT dB/div, else the math V/div.
    fn math_scale(&self) -> su::Txt {
        let m = &self.sp.math;
        if m.mode == 5 && !m.vrms {
            su::Txt::new(su::FFT_DB[m.db.min(12) as usize])
        } else {
            let mut t = su::Txt::new(su::VDIV_LABELS[m.vdiv.min(21) as usize]);
            t.push(self.ch1_unit());
            t
        }
    }

    /// Highest timebase index the scope takes now (scope.rs `apply`).
    fn tb_top(&self) -> u8 {
        su::tb_top(self.scope.roll, self.scope.s.mode == scope::TrigMode::Single)
    }

    /// A scope page (Scope / DMM+Scope) is entered: no flash for the
    /// timebase it opens with; Halves: the intro tabs on the first entries.
    #[inline(never)] // size
    pub(super) fn sp_enter(&mut self, now: u64) {
        self.sp.flash_tb = self.scope.s.tb as u8;
        self.sp.flash_until = 0;
        if self.sp.tap_mode == su::TAP_HALVES && self.sp.entries < INTRO_ENTRIES {
            self.sp.entries += 1;
            self.sp.tabs_until = now + GUIDE_MS;
        }
    }

    /// Leaving the scope views: a drag / pinch in flight is ended (its
    /// settings applied, the acquisition no longer held), popups close.
    pub(super) fn sp_leave(&mut self, now: u64) {
        let held = self.sp.frozen || self.sp.pinch.is_some();
        self.sp.frozen = false;
        self.sp.touch = None;
        self.sp.pinch = None;
        self.sp.bubble = false;
        su::graph().set_hole(None);
        self.sp.popup = su::Popup::None;
        self.sp.pressed_cell = None;
        self.sp.slider = None;
        self.sp.list = None;
        if held {
            let s = self.scope.s;
            self.scope.apply(s, now);
        }
        // A running AUTO-set ends with the page (review 7389e8a L2: it went
        // on off-page and applied its result / toast on another view).
        if let Some(a) = self.sp.autoset.take() {
            self.sp.sampling = false;
            self.scope_set(a.saved, now);
        }
    }

    /// A stock-replica scope page is shown (the Scope page, or the combined
    /// view: the same page with the meter strip).
    #[inline(never)] // size
    pub(super) fn sp_on(&self) -> bool {
        matches!(self.view, View::Scope | View::DmmScope)
    }

    /// The page is covered (popup, "Sampling" box, the combined view's
    /// function band): no page drawing.
    pub(super) fn sp_covered(&self) -> bool {
        self.sp.covered() || (self.view == View::DmmScope && self.band_until != 0)
    }

    /// Combined view: the meter strip from the shown reading. Region C
    /// (`sp_strip_draw`, owner 2026-12-18: room in B for REF): the combined
    /// view has no AD2 stream of its own (CH2 streams in the scope view
    /// only); a host logger session's stream skips it (the DMM poll is
    /// suspended then anyway).
    pub(super) fn sp_strip(&mut self) {
        if !crate::hy3131::streaming() {
            self.sp_strip_draw();
        }
    }

    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.tcor_cold")]
    fn sp_strip_draw(&mut self) {
        if self.sp.covered() {
            return;
        }
        let r = match self.shown_reading() {
            Some(r) => r,
            // The power meter before its first reading (#108).
            None if self.dmm.pw.on => self.pw_strip_wait(),
            None => {
                su::meter_strip(&su::StripData::EMPTY);
                return;
            }
        };
        let (hold, lim) = (self.meter.hold_state(), self.meter.verdict());
        let mut d = ui::strip_data(&r, hold, lim, self.meter.rel_active(), self.hv_level, self.strip_alt, self.dmm_view.label);
        ui::strip_acc(&mut d, &r, self.acc_ctx());
        if self.dmm_view.short != 0 && r.alert == crate::sentinel::Alert::None {
            // The beeper indicator (`beep_ind`): the badge and the value green.
            d.badge = if self.dmm_view.short == 1 { "SHORT" } else { "BEEP" };
            d.badge_col = ui::SHORT_BG;
            d.short = true;
        }
        if self.gen.s.on {
            let mut b = su::Buf::new();
            su::fmt_hz(&mut b, self.gen.actual_hz());
            d.gen = su::Txt::new(b.as_str());
        }
        su::meter_strip(&d);
    }

    /// Full page draw (after `redraw`).
    pub(super) fn sp_draw_static(&mut self) {
        self.sp.uncover = 0;
        su::set_wide(self.sp_wide_on());
        su::invalidate();
        self.sp_draw_page();
    }

    /// The page from the cached frame and the model (all of it after
    /// `su::invalidate`, the graph after `su::uncover`).
    fn sp_draw_page(&mut self) {
        self.sp_prepare();
        self.sp_draw_widgets();
    }

    /// The page's graph rows from the cached frame (no drawing).
    pub(super) fn sp_prepare(&mut self) {
        su::set_wide(self.sp_wide_on());
        // An open popup's box is drawn last: the graph leaves it alone.
        su::graph().set_hole_at(su::H_POPUP, su::popup_box(self.sp.popup));
        self.sp_render();
        self.sp_math();
    }

    /// The page from the graph rows and the model: the same pixels on
    /// every call after `su::invalidate` (App::repaint_strips).
    pub(super) fn sp_draw_widgets(&mut self) {
        self.sp.bubble_dirty = self.sp.bubble;
        self.sp_update(self.now);
        self.sp_cells();
        if self.view == View::DmmScope {
            su::strip_invalidate();
            self.sp_strip();
            if self.band_until != 0 {
                self.pw_btn_glyph();
                ui::set_cpl_auto(self.dmm.cpl_auto());
                ui::set_sub_mem(self.dmm.sub_mem());
                ui::func_band(self.dmm.button(), self.dmm.shown_mode(), self.dmm.sub() == 2, self.dmm.ohm_var() == 1);
            }
        }
        if self.sp.popup != su::Popup::None {
            self.sp_popup_draw();
        }
        if self.sp.sampling {
            su::sampling();
        }
    }

    /// The digital phosphor from the record (scope_dpo.rs): this frame's
    /// columns as sub-row hits (the codes' own positions, 1/16 row), then
    /// up to DPO_MORE further triggered screens of the record `f` was cut
    /// from (scope::dpo_next; not `main`: dark cells only): a 29 K record
    /// holds tens of screens on the fast timebases and showed one. Graph
    /// column j: the samples j * n / GW .. as the shown frame's columns;
    /// consecutive bars touch. Hi-res: the column's mean.
    #[inline(never)] // .cold (link-native.x): the work is min_max / hit
    fn sp_dpo_hits(&mut self, f: &scope::Frame, r0: f32, slope: f32) {
        const DPO_MORE: usize = 16;
        let h = if self.view == View::DmmScope { 301 - su::COMBINED_TOP } else { 281 };
        let tau = crate::scope_dpo::DECAY_MS[(self.sp.decay as usize).min(crate::scope_dpo::DECAY_MS.len() - 1)];
        crate::scope_dpo::begin(h as i16, self.now as u32, tau);
        let n = f.data.len();
        // Rows of the 280-row model -> 1/16 frame rows (scope_dpo::row16).
        let k16 = ((h - 3) * 16) as f32 / 278.0;
        let hires = self.sp.hires;
        let mut w = f.data;
        for k in 0..=DPO_MORE {
            if k > 0 {
                let Some(nx) = self.scope.dpo_next(&w) else {
                    break;
                };
                w = nx;
            }
            dpo_screen(&w, n, (r0 * k16, slope * k16), (h as i32 - 3) * 16, hires, k == 0);
        }
        crate::scope_dpo::set_fed();
    }

    /// The wide graph shown: wanted, in the scope view or the combined one
    /// (owner 2026-12-05; one setting for both).
    #[inline(never)] // size
    fn sp_wide_on(&self) -> bool {
        self.sp.wide && matches!(self.view, View::Scope | View::DmmScope)
    }

    /// Show (`on`) or hide the cursor tab.
    fn sp_cur_show(&mut self, on: bool, now: u64) {
        self.beep(now, 30);
        self.sp.cur_hide = !on;
    }

    /// Hide (`on`) or bring back the right panel.
    fn sp_set_wide(&mut self, on: bool, now: u64) {
        self.beep(now, 30);
        self.sp.wide = on;
        self.redraw = true;
    }

    /// Repaint whatever changed (model diff, graph rows).
    pub(super) fn sp_update(&mut self, now: u64) {
        // Persist DPO / HOT wants the record buffer's tail (scope::dpo_want).
        self.scope.dpo_want(self.sp.persist >= 4);
        // The wide graph on / off: set here (the scope view's full redraw
        // goes by App::repaint_strips, not sp_draw_static), then the whole
        // page again.
        if su::set_wide(self.sp_wide_on()) {
            self.redraw = true;
            return;
        }
        let m = self.sp_model(now);
        su::update(&m);
        if self.sp.bubble && self.sp.bubble_dirty {
            self.sp.bubble_dirty = false;
            self.sp_bubble_draw();
        }
    }

    /// Measurement bar from the selection and the latest results.
    pub(super) fn sp_cells(&mut self) {
        self.sp.cells_due = false;
        self.sp_cells_with(false);
    }

    /// One changed measurement cell per call (scope_poll, a pass without a
    /// new frame): `cells_due` stays set until all four are current.
    pub(super) fn sp_cells_step(&mut self) {
        self.sp.cells_due = self.sp_cells_with(true);
    }

    /// Cell texts from the selection and results; `one`: draw at most one
    /// changed cell and return whether one was drawn.
    fn sp_cells_with(&mut self, one: bool) -> bool {
        let m = self.sp_model(self.now);
        let mut b: [[u8; 24]; 5] = [[0; 24]; 5];
        let mut n = [0usize; 5];
        let amps2 = crate::scope_ch2::store().scale().amps;
        for i in 0..self.meas_n.min(su::meas_cells()) {
            let sel = self.meas_sel[i];
            let id = crate::scope_meas::item(sel);
            let c2 = crate::scope_meas::is_ch2(sel);
            let (res, amps) = if c2 { (&self.meas_res2, amps2) } else { (&self.meas_res, m.amps) };
            // Stock label "Vp-p:" (ours: "Vpp:").
            let mut t = [0u8; 24];
            let f = crate::scope_meas::format_unit(&mut t, id, res.v[id as usize], amps);
            let (pre, rest): (&[u8], &[u8]) = match (f.strip_prefix("Vpp"), f.strip_prefix("Ipp")) {
                (Some(r), _) => (b"Vp-p", r.as_bytes()),
                (_, Some(r)) => (b"Ip-p", r.as_bytes()),
                _ => (b"", f.as_bytes()),
            };
            // A CH2 item: the cell's colour mark first (su::meas_cell); an
            // inter-channel one: CH2's, or REF's with the flag.
            let mark: &[u8] = match (crate::scope_meas::is_inter(sel), c2) {
                (true, true) => &[su::CELL_REF],
                (true, false) | (false, true) => &[su::CELL_CH2],
                _ => b"",
            };
            let k = (mark.len() + pre.len() + rest.len()).min(24);
            let mut j = 0;
            for &c in mark.iter().chain(pre).chain(rest).take(k) {
                b[i][j] = c;
                j += 1;
            }
            n[i] = k;
        }
        let txt = |i: usize| core::str::from_utf8(&b[i][..n[i]]).unwrap_or("--");
        let t: [&str; 5] = [txt(0), txt(1), txt(2), txt(3), txt(4)];
        if one {
            return su::cells_step(&m, &t[..self.meas_n.min(su::meas_cells())]);
        }
        su::cells(&m, &t[..self.meas_n.min(su::meas_cells())]);
        false
    }

    /// A new frame from the engine: column rows (cached for previews),
    /// persistence, the graph.
    pub(super) fn sp_frame(&mut self, f: &scope::Frame, now: u64) {
        let c = cache();
        let s = self.scope.s;
        // Persistence: the previous frame joins the current layer (stock
        // 4.3); layers swap every period; off in roll and STOP.
        // Persist DPO / HOT (4 / 5): no layers (the digital phosphor, sp_render).
        let pm = if self.scope.rolling() || !s.run || self.sp.persist >= 4 { 0 } else { self.sp.persist as usize };
        if pm == 0 {
            c.ps_a = [su::EMPTY; su::NCOL];
            c.ps_b = [su::EMPTY; su::NCOL];
        } else {
            if c.valid {
                for i in 0..su::NCOL {
                    let (a, b) = col_rows(&c.seg, i);
                    if a <= b {
                        let p = &mut c.ps_a[i];
                        *p = (p.0.min(a), p.1.max(b));
                    }
                }
            }
            if PERSIST_MS[pm] != u64::MAX && now >= c.ps_t {
                c.ps_t = now + PERSIST_MS[pm];
                c.ps_b = c.ps_a;
                c.ps_a = [su::EMPTY; su::NCOL];
            }
        }
        // Code -> row is affine: rows of the code min / max per column.
        let r0 = self.scope.row_of_code(0.0);
        let slope = (self.scope.row_of_code(1000.0) - r0) / 1000.0;
        let row = |code: u16| -> i32 { (r0 + slope * code as f32) as i32 };
        let n = f.data.len();
        let mut pseg: Option<(i32, i32)> = None;
        crate::prof::enter(crate::prof::COLS);
        for i in 0..scope::COLS {
            let (lo, hi);
            if let Some(cols) = f.cols {
                let (a, b) = cols[i];
                if a == u16::MAX {
                    pseg = None;
                    c.seg[i] = su::EMPTY;
                    continue;
                }
                let (r1, r2) = (row(a), row(b));
                lo = r1.min(r2);
                hi = r1.max(r2);
            } else if n >= scope::COLS {
                let a = i * n / scope::COLS;
                let b = ((i + 1) * n / scope::COLS).max(a + 1).min(n);
                // Hi-res: the mean of the column's samples (2 or more: the
                // noise goes down with their number), else their span.
                let (r1, r2) = if self.sp.hires && b - a >= 2 {
                    // (the mean's fraction kept: sub-code rows)
                    let r = (r0 + slope * f.data.mean(a, b)) as i32;
                    (r, r)
                } else {
                    let (cl, ch) = f.data.min_max(a, b);
                    (row(cl), row(ch))
                };
                lo = r1.min(r2);
                hi = r1.max(r2);
            } else if n >= 2 {
                // Fewer samples than columns (fast timebases, <= 1 us/div
                // with the 50 MS/s record): band-limited sin(x)/x
                // interpolation (UF-41, src/sinc.rs Lanczos-3) instead of
                // straight lines between the samples.
                let p = i as f32 * (n - 1) as f32 / (scope::COLS - 1) as f32;
                let r = (r0 + slope * crate::sinc::at(&f.data, p)) as i32;
                lo = r;
                hi = r;
            } else {
                c.seg[i] = su::EMPTY;
                continue;
            }
            // Stock widening: consecutive bars touch.
            let (mut a, mut b) = (lo, hi);
            if let Some((pa, pb)) = pseg {
                a = a.min(pb);
                b = b.max(pa);
            }
            pseg = Some((lo, hi));
            c.seg[i] = (a.clamp(-30000, 30000) as i16, b.clamp(-30000, 30000) as i16);
        }
        crate::prof::exit(crate::prof::COLS);
        c.valid = true;
        c.pos = s.pos;
        c.hpos = s.hpos;
        c.range = s.vidx();
        c.tb = s.tb;
        // The digital phosphor is shown: the record's other triggered
        // screens too (a rare event shows at once).
        if su::graph().dpo != 0 && f.cols.is_none() && n >= scope::COLS {
            crate::prof::enter(crate::prof::DMORE);
            self.sp_dpo_hits(f, r0, slope);
            crate::prof::exit(crate::prof::DMORE);
        }
        self.sp_gen_frame(f);
        self.ch2_rows(f, &mut c.c2seg);
        c.c2pos = self.ch2.pos;
        // The protocol decoder's band (app_decode.rs).
        self.dec_frame(f);
        self.sp_math_frame(f);
        cache().fresh = true;
        self.sp_render();
    }

    /// Graph rows from the cache with the current settings (identity for a
    /// fresh frame; the drag / pinch preview otherwise).
    #[cfg_attr(target_os = "none", optimize(speed))]
    pub(super) fn sp_render(&mut self) {
        let c = cache();
        let g = su::graph();
        let h = if self.view == View::DmmScope { 301 - su::COMBINED_TOP } else { 281 };
        if !c.valid {
            g.clear();
            return;
        }
        let s = &self.scope.s;
        let (ky, kx, hpos) = self.sp_view();
        let zr = (140 + s.pos) as f32;
        let d_pos = s.pos - c.pos;
        let gky = if (self.scope.gen_vdiv as usize) < su::VDIV_VAL.len() { 1.0 } else { ky };
        for j in 0..su::NCOL {
            let fy = |(a, b): (i16, i16)| if a > b { su::EMPTY } else { (su::trace_fy(h, a as i32), su::trace_fy(h, b as i32)) };
            let cols = preview_cols(c, j as i32, hpos, kx);
            g.tr[j] = fy(preview_rows(c, &c.seg, cols, d_pos, ky, zr));
            // The GEN trace keeps CH1's zero row, on CH1's scale until its
            // own V/div is set; CH2 on its own (only the time axis moves).
            // Owner 2026-11-01: both vanished while a stopped record was
            // panned.
            g.gn[j] = fy(preview_rows(c, &c.gseg, cols, d_pos, gky, zr));
            g.c2[j] = fy(preview_rows(c, &c.c2seg, cols, (self.ch2.pos - c.c2pos) as i32, 1.0, 0.0));
            let (pa, pb) = (c.ps_a[j], c.ps_b[j]);
            let (lo, hi) = (pa.0.min(pb.0), pa.1.max(pb.1));
            g.ps[j] = if lo > hi || d_pos != 0 || hpos != c.hpos || ky != 1.0 || kx != 1.0 {
                su::EMPTY
            } else {
                (su::trace_fy(h, lo as i32), su::trace_fy(h, hi as i32))
            };
        }
        // The digital phosphor (Persist DPO / HOT): CH1 from its counts, fed
        // with each fresh frame's rows; a preview (drag, pinch), roll and
        // STOP show the plain trace (and forget the counts).
        let fresh = core::mem::replace(&mut c.fresh, false);
        let ident = d_pos == 0 && hpos == c.hpos && ky == 1.0 && kx == 1.0;
        // Its counts live in the record buffer's tail while the scope lends
        // it (scope::dpo_tail: not in roll, the wave view, the log).
        crate::scope_dpo::attach(crate::scope::dpo_tail());
        let dm = if crate::scope_dpo::ENABLED && self.sp.persist >= 4 && ident && !self.scope.rolling() && s.run && self.scope.dpo_mem() { self.sp.persist - 3 } else { 0 };
        if dm != 0 {
            // Fed from the record by sp_frame (sp_dpo_hits); else (the
            // comparator / sin(x)/x frames) from the whole rows here.
            if fresh && !crate::scope_dpo::take_fed() {
                let tau = crate::scope_dpo::DECAY_MS[(self.sp.decay as usize).min(crate::scope_dpo::DECAY_MS.len() - 1)];
                crate::prof::enter(crate::prof::DFADE);
                crate::scope_dpo::frame(&g.tr, h as i16, self.now as u32, tau);
                crate::prof::exit(crate::prof::DFADE);
            }
            g.tr = [su::EMPTY; su::NCOL];
        } else if g.dpo != 0 {
            crate::scope_dpo::clear();
        }
        g.dpo = dm;
        // ABS math follows CH1's columns (the FFT keeps its spectrum).
        if self.sp.math.on && self.sp.math.mode != 5 {
            self.sp_math();
        }
    }

    /// The preview's (vertical scale, time scale, trigger column) of the
    /// cached frame: identity for a fresh frame.
    fn sp_view(&self) -> (f32, f32, i32) {
        let c = cache();
        let s = &self.scope.s;
        let (ky, kx) = match self.sp.pinch {
            // PINCH_LIVE: the shown frame stretched with the fingers.
            Some(p) if pinch_mode() == su::PINCH_LIVE => {
                let (ky, kx) = (scope::VSTEPS[c.range] / s.vdiv1(), scope::SDIV[c.tb] / scope::SDIV[s.tb]);
                if p.axis == Axis::V { (ky * p.r, kx) } else { (ky, kx * p.r) }
            }
            // (Indices clamped again: a safety net, pinch_step keeps them in
            // their tables.)
            Some(p) if p.axis == Axis::V && self.scope.wave_on() => (self.scope.vdiv() / self.wave_step_vdiv(p.i), 1.0),
            Some(p) if p.axis == Axis::V => (scope::VSTEPS[c.range.min(scope::VIDX_MAX)] / scope::VSTEPS[p.i.min(scope::VIDX_MAX)], 1.0),
            Some(p) => (1.0, scope::SDIV[c.tb.min(29)] / scope::SDIV[p.i.min(29)]),
            None => (scope::VSTEPS[c.range] / s.vdiv1(), scope::SDIV[c.tb] / scope::SDIV[s.tb]),
        };
        // A stopped pan moves the record under the trigger column.
        let pan = su::eng_dx(self.sp.touch.map_or(0, |t| t.pan));
        (ky, kx, if s.run { s.hpos } else { c.hpos + pan })
    }

    // ------------------------------------------------------------ CSV

    /// MF Settings "Save CSV" (UF-13): the stored record of the stopped
    /// scope as SCOP%03u.CSV (scope_csv.rs, written by the screenshot job).
    /// Stock rule: refused while sampling ("Stop the scope first").
    #[inline(never)] // .cold (link-native.x): a tap (MF Settings Save CSV)
    pub(super) fn sp_save_csv(&mut self, now: u64) {
        let rec = self.scope.record();
        if self.scope.s.run || rec.is_empty() {
            self.toast(now, if self.scope.s.run { "Stop the scope first" } else { "No record to save" }, false);
            return;
        }
        if crate::screenshot::busy() || crate::csvlog::writing() {
            self.toast(now, "Disk busy, try again", false);
            return;
        }
        // The record's own settings (a stopped change only re-renders it);
        // the probe is the current one, as the values (`Scope::volts`).
        let mut s = self.scope.record_settings();
        s.probe = self.scope.s.probe;
        let (trig_v, runt_v, vd) = self.scope.record_levels();
        let (fs, t0, trig) = self.scope.record_info();
        let a = self.scope.volts(0.0);
        let b = self.scope.volts(1.0) - a;
        let mut h = crate::scope_csv::Hdr::new();
        let mut t = [0u8; 16];
        h.s(crate::cold_str!("# Alientek ")).s(crate::ident::model_name()).s(crate::cold_str!(", opendm40 ")).s(crate::ident::VERSION).s(crate::cold_str!(", scope record (no real-time clock)\r\n"));
        let wave = self.scope.wave_on();
        let amps = if wave { self.scope.wave_scale_now().amps } else { self.sp.ch1_cur };
        let unit = if amps { "A" } else { "V" };
        let mut v = su::Buf::new();
        // From the value: the label table index (vdiv_idx) is wrong with
        // a x2 / x5 ... probe (#133).
        su::fmt_div(&mut v, vd, unit);
        let mut sr = su::Buf::new();
        su::fmt_hz(&mut sr, fs as f32);
        let sr = sr.as_str();
        h.s(crate::cold_str!("# timebase ")).s(su::TB_LABELS[self.scope.record_tb().min(29)]).s(crate::cold_str!("/div, ")).s(v.as_str()).s(crate::cold_str!("/div, "));
        if wave {
            // Source DMM: the HY3131 AD2 stream of the DMM row (app_wave.rs).
            h.s(crate::cold_str!("source DMM ")).s(self.wave_func_label()).s(crate::cold_str!(" (AD2, isolated jacks)"));
        } else {
            h.s(crate::cold_str!("probe ")).s(scope::PROBE_NAMES[probe_idx(s.probe)]);
        }
        h.s(crate::cold_str!(", coupling ")).s(if s.ac { "AC" } else { "DC" }).s(crate::cold_str!(", sample rate ")).s(sr.strip_suffix("Hz").unwrap_or(sr)).s(crate::cold_str!("S/s, samples "));
        h.s(crate::dmm::format(&mut t, rec.len() as f32, 0)).s(crate::cold_str!("\r\n"));
        let mut tv = su::Buf::new();
        su::fmt_v(&mut tv, trig_v, unit);
        h.s(crate::cold_str!("# trigger "));
        self.sp_trig_desc(&mut h, &s, runt_v);
        h.s(" ").s(if s.rising { crate::cold_str!("rising") } else { crate::cold_str!("falling") }).s(" ").s(tv.as_str());
        h.s(crate::cold_str!(", mode ")).s(match s.mode {
            scope::TrigMode::Auto => crate::cold_str!("Auto"),
            scope::TrigMode::Normal => crate::cold_str!("Normal"),
            scope::TrigMode::Single => crate::cold_str!("Single"),
        });
        h.s(if trig { crate::cold_str!(", triggered\r\n") } else { crate::cold_str!(", untriggered\r\n") });
        // The shared start once (each long text is a copy in region C).
        h.s(crate::cold_str!("# time_s = seconds from the trigger point (untriggered: from the screen centre); "));
        if wave {
            h.s(crate::cold_str!("the value column is ")).s(if amps { crate::cold_str!("amperes through the DMM A jack") } else { crate::cold_str!("volts at the DMM jacks") });
            h.s(crate::cold_str!(" (DMM calibration applied)\r\n"));
        } else if amps {
            // CH1 type Cur: the probe factor reads amperes per input volt.
            h.s(crate::cold_str!("the value column is amperes (CH1 type Cur; probe factor = A per input volt)\r\n"));
        } else {
            h.s(crate::cold_str!("volts at the probe tip\r\n"));
        }
        crate::scope_csv::set(rec, a, b, fs as f32, t0, &h, amps);
        if !crate::screenshot::start_csv() {
            self.toast(now, "CSV save failed", false);
            return;
        }
        self.scope.hold = true;
        self.toast(now, "Saving CSV...", true);
    }

    /// Trigger type text of the CSV header.
    fn sp_trig_desc(&self, h: &mut crate::scope_csv::Hdr, s: &scope::Settings, runt_v: f32) {
        match s.ttype {
            crate::trigsoft::PULSE => {
                let mut b = su::Buf::new();
                su::fmt_s125(&mut b, s.pwidth);
                h.s(crate::cold_str!("Pulse width ")).s(crate::trigsoft::COND_NAMES[s.pcond.min(2) as usize]).s(" ").s(b.as_str()).s(crate::cold_str!(" (software),"));
            }
            crate::trigsoft::RUNT => {
                let mut b = su::Buf::new();
                su::fmt_v(&mut b, runt_v, self.ch1_unit());
                h.s(crate::cold_str!("Runt, 2nd level ")).s(b.as_str()).s(crate::cold_str!(" (software),"));
            }
            _ => {
                h.s(crate::cold_str!("Edge"));
            }
        }
    }

    /// Per pass: a finished CSV releases the scope and shows its result.
    pub(super) fn sp_csv_poll(&mut self, now: u64) {
        let Some(r) = crate::screenshot::take_csv_result() else { return };
        self.scope.hold = false;
        let is_ref = core::mem::replace(&mut self.sp.ref_saving, false);
        let mut t = *b"Saved SCOP000.DLG";
        if is_ref {
            t[..5].copy_from_slice(b"REF =");
            if let crate::screenshot::Shot::Saved(n) = r {
                crate::scope_ref::r().num = n as u16;
            }
        }
        let (txt, ok) = match r {
            crate::screenshot::Shot::Saved(n) => {
                t[10] = b'0' + (n / 100 % 10) as u8;
                t[11] = b'0' + (n / 10 % 10) as u8;
                t[12] = b'0' + (n % 10) as u8;
                (core::str::from_utf8(&t).unwrap_or("Save CSV OK"), true)
            }
            crate::screenshot::Shot::NoDisk => ("No disk", false),
            crate::screenshot::Shot::Full => ("Disk full", false),
            crate::screenshot::Shot::Error | crate::screenshot::Shot::Busy => ("CSV save failed", false),
        };
        self.toast(now, txt, ok);
        self.beep(now, if ok { 100 } else { 500 });
        if is_ref {
            self.sp_ref_resume(now);
        }
    }

    /// Settings changed outside a drag: forget the persistence.
    pub(super) fn sp_settings_changed(&mut self) {
        let c = cache();
        c.ps_a = [su::EMPTY; su::NCOL];
        c.ps_b = [su::EMPTY; su::NCOL];
        crate::scope_dpo::clear();
    }

    /// Per main-loop pass on the scope page (from scope_poll): timers, the
    /// diff repaint.
    pub(super) fn sp_tick(&mut self, now: u64) {
        self.sp_csv_poll(now);
        if self.sp.key_run != 0 && now.saturating_sub(self.sp.key_run) >= 1000 {
            self.sp.key_run = 0;
            self.sp_ref_req(now);
        }
        if self.sp.ref_pend != 0 && !self.scope.s.run {
            self.sp_ref_take(now);
        }
        if self.sp.pressed != 0 && now >= self.sp.pressed_until {
            self.sp.pressed = 0;
        }
        self.sp_math_step();
        if let Some(a) = self.sp.autoset {
            if now >= a.abort {
                self.sp.autoset = None;
                self.scope_set(a.saved, now);
            }
        }
        if self.sp.sampling && self.sp.autoset.is_none() {
            self.sp.sampling = false;
            self.redraw = true;
            return;
        }
        // Every timebase change (tap, list, pinch, AUTO, SCPI) flashes the
        // badge.
        let tb = self.scope.s.tb as u8;
        if tb != self.sp.flash_tb {
            self.sp.flash_tb = tb;
            self.sp.flash_until = now + FLASH_MS;
        }
        // Corners: a still hold in a zone repeats the step.
        if self.sp.popup == su::Popup::None && self.sp.pinch.is_none() {
            if let Some(mut t) = self.sp.touch {
                if let Some(slower) = t.arm.repeat(self.sp.tap_mode, t.still(), now) {
                    self.sp.touch = Some(t);
                    // The repeated step is kept: a later drag + second
                    // finger (Cancel) undoes only what the drag moved
                    // (pre-flash review 621ac3f L9). Still = nothing
                    // dragged yet, so the whole snapshot is rebased.
                    if self.sp_tb_step(slower, now) {
                        if let Some(t) = self.sp.touch.as_mut() {
                            t.snap = self.scope.s;
                        }
                    }
                }
            }
        }
        if self.sp_covered() {
            // Popups leave the top bar visible: the timebase badge follows
            // the list's picks and ends its flash (also after a host's
            // change, #82).
            if self.sp.popup != su::Popup::None && !self.redraw {
                let m = self.sp_model(now);
                if self.sp.tb_drawn != (m.tb, m.tb_flash) {
                    self.sp.tb_drawn = (m.tb, m.tb_flash);
                    su::tb_badge(&m);
                }
            }
            // The REC mark keeps blinking above a popup.
            if crate::csvlog::active() && !self.redraw {
                let dim = su::rec_blink(now);
                if self.sp.rec_drawn != Some(dim) {
                    self.sp.rec_drawn = Some(dim);
                    su::rec_mark_blink(su::SRC_BADGE, su::C_BAR, !dim, su::rec_unit(self.rec_func));
                }
            }
            return;
        }
        self.sp.rec_drawn = None;
        self.sp_update(now);
    }
}

/// AUTO-set V/div candidates (hardware ranges 10 V, 1 V, 100 mV, 10 mV).
const AS_CAND: [usize; 4] = [9, 6, 3, 0];
/// AUTO-set phase 3: timebases that look for the period when the range is
/// known but a 5 us/div record held fewer than two cycles (500 us/div: 50 us
/// .. 4.5 ms periods; 20 ms/div: up to 180 ms, sampled at 125 kS/s).
const AS_PERIOD_TB: [usize; 2] = [14, 19];
/// AUTO-set phase 2: at most this many re-measurements at a coarser range
/// after a clipped record.
const AS_P2_MAX: u8 = 3;

/// AUTO-set decision log (DBG:GEST? after "|AUTO"): per record phase (1
/// amplitude, 3 period, 2 final; 5 = re-measure at the result range, 4 =
/// the result), timebase, range, min /
/// max code, rising crossings, period (phase 4: Cycl) in us. SRAM, not the
/// TCM: the stack's headroom.
#[cfg_attr(target_os = "none", link_section = ".sram_bss")]
static mut AS_LOG: [(u8, u8, u8, u16, u16, u16, f32); 16] = [(0, 0, 0, 0, 0, 0, 0.0); 16];
static mut AS_LOG_N: usize = 0;

fn as_log_clear() {
    unsafe { AS_LOG_N = 0 };
}

fn as_log(phase: u8, tb: usize, range: usize, lo: u16, hi: u16, n: u32, period: f32) {
    unsafe {
        let i = AS_LOG_N;
        if i < 16 {
            (*core::ptr::addr_of_mut!(AS_LOG))[i] = (phase, tb as u8, range as u8, lo, hi, n.min(65535) as u16, period);
            AS_LOG_N = i + 1;
        }
    }
}

/// The AUTO-set log as text: `;A<phase>,<tb>,<range>,<lo>,<hi>,<n>,<us>`.
pub(super) fn autoset_log(out: &mut crate::scpi::Scpi) {
    let n = unsafe { AS_LOG_N };
    for i in 0..n {
        let (ph, tb, r, lo, hi, k, per) = unsafe { (*core::ptr::addr_of!(AS_LOG))[i] };
        out.put_bytes(b";A");
        for (j, v) in [ph as u32, tb as u32, r as u32, lo as u32, hi as u32, k as u32].iter().enumerate() {
            if j > 0 {
                out.put_bytes(b",");
            }
            crate::put_u32(out, *v);
        }
        out.put_bytes(b",");
        if per < 0.0 {
            out.put_bytes(b"-1");
        } else {
            crate::put_u32(out, (per * 1e6) as u32);
        }
    }
}

/// First timebase whose s/div exceeds a quarter period (FUN_08033388).
fn tb_for(period: f32) -> usize {
    scope::SDIV.iter().position(|&d| period / 4.0 < d).unwrap_or(scope::TB_MAX).clamp(scope::TB_MIN, scope::TB_YT_MAX)
}

const _: () = assert!(scope::CAP <= crate::scope_csv::REC_MAX, "scope CSV sized for the record");

/// The pinch value bubble: centred in the graph.
const BUBBLE: Rect = rect(153, 140, 120, 40);
