//! The scope page: touches on the graph (methods of `App`): selection, drags,
//! pinch, timebase steps, cursors (the model: the head of scope_page.rs).

use super::*;

impl App {
    // ------------------------------------------------------------ zones

    /// Stock selection on press (zone search, then the cursor lines, then
    /// the tap-step zone: scope_ui::graph_press). Returns (a marker zone was
    /// hit, the tap-step side armed).
    pub(super) fn sp_select(&mut self, p: Point) -> (bool, Option<bool>) {
        self.sp.cur_press = false;
        self.sp.presel = false;
        let m = self.sp_model(self.now);
        match su::graph_press(&m, self.sp.tap_mode, self.sp.sel_v, self.sp.sel_h, self.sp.last_h, p.x as i16, p.y as i16) {
            su::Press::Marker(level, id) => {
                // Already the selection: a still tap cycles on release.
                self.sp.presel = level == !self.sp.last_h && id == if level { self.sp.sel_v } else { self.sp.sel_h };
                if level {
                    self.sp.sel_v = id;
                    self.sp.last_h = false;
                } else {
                    self.sp.sel_h = id;
                    self.sp.last_h = true;
                }
                (true, None)
            }
            su::Press::Step(slower) => (false, Some(slower)),
            su::Press::Cur => {
                self.sp.cur_press = true;
                (false, None)
            }
            su::Press::None => (false, None),
        }
    }

    // ------------------------------------------------------------ gestures

    /// Gesture on the scope page; None = not handled here (the generic
    /// handling in `gesture` runs), Some(captured) otherwise.
    pub(crate) fn sp_gesture(&mut self, clk: &mut Clock, g: Gesture) -> Option<bool> {
        let now = clk.now_ms();
        // The end of a pinch always reaches it (before the AUTO / popup
        // early returns).
        if let Gesture::PinchEnd(ok) = g {
            self.sp_pinch_end(ok, now);
            return Some(false);
        }
        // Touch lock while AUTO-set runs (stock), keys too except MENU.
        if self.sp.autoset.is_some() {
            return match g {
                Gesture::KeyDown(0) => None,
                Gesture::KeyDown(1) => {
                    // RUN refused: the stock "Sampling" box until it is done.
                    self.beep(now, 50);
                    if !self.sp.sampling && !self.redraw {
                        self.sp.sampling = true;
                        su::sampling();
                    }
                    Some(false)
                }
                Gesture::KeyDown(_) | Gesture::Down(_) | Gesture::Tap(_) => Some(false),
                _ => None,
            };
        }
        if self.sp.popup != su::Popup::None {
            return self.sp_popup_gesture(clk, g);
        }
        if let Gesture::Down(_) = g {
            self.sp.edge_x0 = None;
            self.sp.edge_y0 = false;
        }
        if self.view == View::DmmScope {
            // Combined view: DMM keys; the strip and the function band keep
            // their own handling (app.rs); the strip is not a drag area (a
            // swipe from it changes the view).
            match g {
                Gesture::KeyDown(_) | Gesture::KeyUp(_) => return None,
                Gesture::Down(_) | Gesture::Tap(_) if self.band_until != 0 => return None,
                Gesture::Down(p) if su::strip_hit(p.x, p.y).is_some() => return Some(false),
                Gesture::Tap(p) => {
                    if let Some(badges) = su::strip_hit(p.x, p.y) {
                        self.beep(now, 30);
                        if badges {
                            self.rel_toggle(now);
                        } else {
                            self.band_open(now);
                        }
                        return Some(false);
                    }
                }
                Gesture::LongPress(p) => {
                    if su::strip_hit(p.x, p.y).is_some() {
                        self.beep(now, 60);
                        self.show(View::Dmm, clk);
                        return Some(true);
                    }
                }
                // A view change, but not the panel's own swipe (below).
                Gesture::SwipeLeft if !(su::wide() && crate::gesture::swipe_x0() >= su::EDGE_X) => return None,
                Gesture::SwipeRight if !(!su::wide() && crate::gesture::swipe_x0() >= su::PANEL_X as u16) => return None,
                _ => {}
            }
        }
        // opendm40 (owner 2026-11-07): the right panel hides with a swipe
        // right on it and comes back with a swipe left from the screen's
        // right edge (EDGE_X.., where no marker is grabbed: not a graph
        // touch there, so its release is a swipe). The combined view too
        // (owner 2026-12-05). The cursor tab (owner 2026-12-05): hidden by
        // a drag down from it (`sp_move`), back with a swipe up from the
        // measurement bar (CUR_EDGE_Y..).
        if matches!(self.view, View::Scope | View::DmmScope) {
            const EDGE_X: u16 = su::EDGE_X;
            // The panel is 89 px wide: by the drag's travel (25 px right on
            // the panel, 30 px left from the edge), not gesture.rs's swipe
            // (60 px within 800 ms).
            const HIDE_DX: u16 = 25;
            const SHOW_DX: u16 = 30;
            const CUR_EDGE_Y: u16 = su::MEAS_BAR.y as u16;
            const CUR_SHOW_DY: u16 = 25;
            match g {
                Gesture::Down(p) if su::wide() && p.x >= EDGE_X => {
                    let m = self.sp_model(now);
                    if !matches!(su::graph_press(&m, su::TAP_OFF, self.sp.sel_v, self.sp.sel_h, self.sp.last_h, p.x as i16, p.y as i16), su::Press::Marker(..)) {
                        self.sp.edge_x0 = Some(p.x);
                        return Some(false);
                    }
                }
                Gesture::Down(p) if !su::wide() && p.x >= su::PANEL_X as u16 => self.sp.edge_x0 = Some(p.x),
                Gesture::Down(p) if self.sp.cur_hide && p.y >= CUR_EDGE_Y && (p.x as i16) < su::gr() => {
                    let m = self.sp_model(now);
                    if !matches!(su::graph_press(&m, su::TAP_OFF, self.sp.sel_v, self.sp.sel_h, self.sp.last_h, p.x as i16, p.y as i16), su::Press::Marker(..)) {
                        self.sp.edge_y0 = true;
                        self.sp.edge_p0 = p;
                        return Some(false);
                    }
                }
                Gesture::Drag(_, p, _) | Gesture::Move(_, p) if self.sp.edge_y0 => {
                    if p.y + CUR_SHOW_DY <= self.sp.edge_p0.y {
                        self.sp.edge_y0 = false;
                        self.sp_cur_show(true, now);
                        return Some(true);
                    }
                    return Some(false);
                }
                // (A tap there: the statistics below.)
                Gesture::Tap(_) if self.sp.edge_y0 => self.sp.edge_y0 = false,
                Gesture::SwipeUp if self.sp.edge_y0 => {
                    self.sp.edge_y0 = false;
                    self.sp_cur_show(true, now);
                    return Some(false);
                }
                Gesture::Drag(_, p, _) | Gesture::Move(_, p) if self.sp.edge_x0.is_some() => {
                    let x0 = self.sp.edge_x0.unwrap_or(0);
                    if !su::wide() && p.x >= x0 + HIDE_DX {
                        self.sp.edge_x0 = None;
                        self.sp.pressed = 0;
                        self.sp_set_wide(true, now);
                        return Some(true);
                    }
                    if su::wide() && p.x + SHOW_DX <= x0 {
                        self.sp.edge_x0 = None;
                        self.sp_set_wide(false, now);
                        return Some(true);
                    }
                    return Some(false);
                }
                Gesture::Tap(p) if su::wide() && p.x >= EDGE_X => return Some(false),
                Gesture::SwipeLeft if su::wide() && crate::gesture::swipe_x0() >= EDGE_X => {
                    self.sp_set_wide(false, now);
                    return Some(false);
                }
                Gesture::SwipeRight if !su::wide() && crate::gesture::swipe_x0() >= su::PANEL_X as u16 => {
                    self.sp_set_wide(true, now);
                    return Some(false);
                }
                _ => {}
            }
        }
        match g {
            // A top-bar badge (before the graph area: INNER starts at y 15):
            // not captured, its release is the Tap below.
            Gesture::Down(p) if su::top_badge(p.x, p.y).is_some() => Some(false),
            Gesture::Down(p) if su::inner().has(p.x as i16, p.y as i16) => {
                let prev = (self.sp.sel_v, self.sp.sel_h, self.sp.last_h);
                let (hit, side) = self.sp_select(p);
                // A marker grab zone: that marker along its own axis.
                let axis = hit.then_some(if self.sp.last_h { Axis::H } else { Axis::V });
                let item = if self.sp.last_h { self.sp.sel_h } else { self.sp.sel_v };
                let s = self.scope.s;
                self.sp.hpos_rem = 0;
                self.sp.touch = Some(Touch {
                    p0: p,
                    last: p,
                    applied: p,
                    far: 0,
                    moving: false,
                    hit,
                    t0: now,
                    snap: s,
                    cur: self.cur,
                    anchor: self.scope.anchor(),
                    pan: 0,
                    axis,
                    item,
                    prev,
                    acc: 0,
                    code: 0,
                    travel: 0,
                    arm: su::Arm { side, t0: now, rep: 0 },
                });
                self.sp.guide_until = now + GUIDE_MS;
                gesture::raw_next(true);
                Some(true)
            }
            Gesture::Down(p) => {
                // Right panel: pressed feedback (stock: none; ours, switchable).
                if let Some(k) = su::panel_hit(p.x, p.y) {
                    if self.sp.press_fx {
                        self.sp.pressed = k as u8 + 1;
                        self.sp.pressed_until = now + PRESS_MS;
                    }
                }
                Some(false)
            }
            Gesture::Move(_, p) => {
                self.sp_move(p, now);
                Some(true)
            }
            // A raw-move touch never sends Drag; a plain capture would.
            Gesture::Drag(_, p, _) if self.sp.touch.is_some() => {
                self.sp_move(p, now);
                Some(true)
            }
            Gesture::Up(_) => {
                self.sp_release(now);
                Some(false)
            }
            Gesture::Cancel => {
                // A second finger: undo what the first finger moved (a pinch
                // must not start with its accidental nudge), drop the touch.
                if let Some(t) = self.sp.touch.take() {
                    if t.hit {
                        (self.sp.sel_v, self.sp.sel_h, self.sp.last_h) = t.prev;
                    }
                    self.cur = t.cur;
                    self.cursor_values();
                    if self.sp.frozen {
                        self.sp.frozen = false;
                        self.scope.preview(t.snap);
                        self.sp_render();
                        self.scope.apply(t.snap, now);
                    }
                }
                Some(false)
            }
            // The DMM block's title held: the Wave view (the DMM as the
            // scope's source; the MCX | DMM badge before 2026-11-02).
            Gesture::LongPress(p) if su::panel_hit(p.x, p.y) == Some(3 * su::BLK_DMM) => {
                if app_wave::WAVE_BUILD && self.view == View::Scope && !self.scope.wave_on() {
                    self.beep(now, 30);
                    // (A logger session or the inrush capture: refused
                    // there; CH2's stream is taken over.)
                    self.wave_open(clk);
                }
                Some(true)
            }
            // The RUN / STOP badge held: REF (scope_ref.rs).
            Gesture::LongPress(p) if su::top_badge(p.x, p.y) == Some(0) => {
                self.sp_ref_req(now);
                Some(true)
            }
            Gesture::LongPress(_) => {
                // opendm40: a still long press on a marker recentres its item:
                // trigger position -> screen centre, trigger level -> the
                // middle of the signal (Vmax + Vmin) / 2, CH1 -> 0 V at the
                // centre row.
                if let Some(t) = self.sp.touch {
                    if t.hit && !t.moving {
                        self.sp.presel = false; // no tap cycling on its release
                        self.sp_recentre(now);
                    }
                }
                Some(true)
            }
            Gesture::Pinch(axis, s0, s) => {
                self.sp_pinch(axis, s0, s);
                Some(false)
            }
            Gesture::PinchEnd(ok) => {
                self.sp_pinch_end(ok, now);
                Some(false)
            }
            Gesture::Tap(p) => {
                if let Some(k) = su::panel_hit(p.x, p.y) {
                    self.beep(now, 30);
                    self.sp_panel(clk, k, now);
                    return Some(false);
                }
                // A measurement cell: its statistics on / off (scope_stat.rs).
                if let Some(k) = su::meas_cell_hit(p.x, p.y).filter(|&k| k < self.meas_n) {
                    self.beep(now, 30);
                    crate::scope_stat::toggle(k as u8, self.meas_sel[k]);
                    self.sp_stat_push();
                    return Some(false);
                }
                // opendm40 additions (the stock top bar is not tappable): the
                // status badge = RUN/STOP, the timebase badge = timebase
                // list, the trigger badge = Trigger tab (the V/div badge
                // and the MCX | DMM badge are gone: the CH1 / DMM blocks).
                match su::top_badge(p.x, p.y) {
                    Some(0) => {
                        self.beep(now, 30);
                        self.sp_key(clk, 1);
                    }
                    Some(1) => {
                        self.beep(now, 30);
                        self.sp_popup_open(su::Popup::Tb(self.scope.s.tb as u8));
                    }
                    Some(_) => {
                        self.beep(now, 30);
                        self.sp_popup_open(su::Popup::Mf(2));
                    }
                    None => {}
                }
                Some(false)
            }
            Gesture::SwipeLeft | Gesture::SwipeRight if !self.sp.swipes => Some(false),
            // The RUN key (owner 2026-12-18): RUN / STOP on its release,
            // held 1 s: REF (`sp_tick`, scope_ref.rs).
            Gesture::KeyDown(1) => {
                self.beep(now, 50);
                self.sp.key_run = now.max(1);
                Some(false)
            }
            Gesture::KeyUp(1) if self.sp.key_run != 0 => {
                self.sp.key_run = 0;
                self.sp_key(clk, 1);
                Some(false)
            }
            Gesture::KeyDown(c) => {
                self.beep(now, 50);
                self.sp_key(clk, c);
                Some(false)
            }
            _ => None,
        }
    }

    /// One move report of the scope touch.
    pub(super) fn sp_move(&mut self, p: Point, now: u64) {
        let Some(mut t) = self.sp.touch else { return };
        // A press on the cursor tab moves nothing: a drag down from it
        // hides the tab (owner 2026-12-05; the tab is 20 px above the
        // measurement bar).
        if self.sp.cur_press {
            if p.y as i32 >= t.p0.y as i32 + 12 {
                self.sp.cur_press = false;
                self.sp.touch = None;
                self.sp_cur_show(false, now);
            }
            return;
        }
        t.last = p;
        let d0 = (p.x as i32 - t.p0.x as i32).abs().max((p.y as i32 - t.p0.y as i32).abs());
        t.far = t.far.max(d0);
        if !t.moving {
            if t.far <= TAP_TOL {
                self.sp.touch = Some(t);
                return;
            }
            // Off the markers (owner 2026-11-01, DHO800-style): the first
            // AXIS_PX of travel pick the axis; sideways moves the trigger
            // position, up / down the selected level item (scope_ui::
            // drag_item; never the marker nearest to the finger). The
            // travel so far is applied at once (`applied` is still p0).
            if t.axis.is_none() {
                let Some(h) = su::drag_axis((p.x as i32 - t.p0.x as i32).abs(), (p.y as i32 - t.p0.y as i32).abs()) else {
                    self.sp.touch = Some(t);
                    return;
                };
                let m = self.sp_model(now);
                t.item = su::drag_item(&m, h, self.sp.sel_v).1;
                t.axis = Some(if h { Axis::H } else { Axis::V });
            }
            t.moving = true;
            // Hold the acquisition from the first move: no frame (paint,
            // measurements) between the finger and the marker (owner
            // 2026-10-25: the level drag lagged). The release applies /
            // refreshes as for any drag.
            self.sp.frozen = true;
        }
        // In graph columns (the wide graph: screen px over 1.23 columns).
        let (mut dx, mut dy) = (su::lcol(p.x as i16) as i32 - su::lcol(t.applied.x as i16) as i32, p.y as i32 - t.applied.y as i32);
        (dx, dy) = su::drag_delta(t.axis == Some(Axis::H), dx, dy);
        t.applied = p;
        self.sp.touch = Some(t);
        if dx == 0 && dy == 0 {
            return;
        }
        self.sp.guide_until = now + GUIDE_MS;
        if dy != 0 {
            self.sp_move_v(dy, t.item);
        } else {
            self.sp_move_h(dx, t.item);
        }
    }

    /// Vertical move of level item `id` by `dy` px.
    pub(super) fn sp_move_v(&mut self, dy: i32, id: u8) {
        let Some(mut t) = self.sp.touch else { return };
        // Pixels -> rows (combined view: the graph is shorter than 280 rows).
        let rows = if self.view == View::DmmScope {
            let h = 301 - su::COMBINED_TOP as i32;
            t.acc += dy * 280;
            let r = t.acc / (h - 1);
            t.acc -= r * (h - 1);
            r
        } else {
            dy
        };
        t.travel += dy;
        self.sp.touch = Some(t);
        if rows == 0 {
            return;
        }
        let mut st = self.scope.s;
        match id {
            0 => {
                // CH1 position; the trigger row moves with it (same voltage;
                // not with source DMM, whose level is on CH2's scale).
                let p = (st.pos + rows).clamp(-392, 392);
                if st.tsrc != scope::TSRC_CH2 {
                    st.trig_row += p - st.pos;
                }
                st.runt_row += p - st.pos;
                st.pos = p;
                self.sp_code(3);
            }
            1 => {
                st.trig_row = (st.trig_row + rows).clamp(-10, 290);
                self.sp_code(1);
            }
            5 if st.ttype == crate::trigsoft::RUNT => {
                st.runt_row = (st.runt_row + rows).clamp(-10, 290);
                self.sp_code(8);
            }
            2 if self.sp.math.on => {
                // Math / FFT offset (the 'M' strip marker).
                let m = &mut self.sp.math;
                if m.mode == 5 {
                    m.fft_off = (m.fft_off + rows).clamp(-392, 392);
                } else {
                    m.abs_off = (m.abs_off + rows).clamp(-392, 392);
                }
                self.sp_math();
                self.sp_code(6);
                return;
            }
            k @ (3 | 4) => {
                let i = (k - 3) as usize;
                self.cur.y[i] = (self.cur.y[i] + rows).clamp(1, 279);
                self.cursor_values();
                self.sp_code(5 + 10 * i as u8);
                return;
            }
            su::CH2_LEVEL if self.ch2.on => {
                // The DMM CH2 trace's position (screen only, as its V/div);
                // source DMM: the trigger row moves with it (same level).
                let p = (self.ch2.pos as i32 + rows).clamp(-392, 392);
                let d = p - self.ch2.pos as i32;
                self.ch2.pos = p as i16;
                self.scope.ch2_pos = self.ch2.pos;
                self.sp_code(16);
                self.sp_settings_changed();
                if st.tsrc == scope::TSRC_CH2 && d != 0 {
                    st.trig_row = (st.trig_row + d).clamp(-10, 290);
                    self.sp_preview(st);
                } else {
                    self.sp_render();
                }
                return;
            }
            _ => return,
        }
        self.sp_preview(st);
    }

    /// Horizontal move of time item `id` by `dx` px.
    pub(super) fn sp_move_h(&mut self, dx: i32, id: u8) {
        let Some(mut t) = self.sp.touch else { return };
        t.travel += dx;
        self.sp.touch = Some(t);
        match id {
            0 => {
                if self.scope.rolling() {
                    return; // roll: the trigger items are not draggable
                }
                self.sp_code(2);
                if !self.scope.s.run {
                    // Stopped: pan the stored record (applied on release).
                    if let Some(mut t) = self.sp.touch {
                        if t.anchor.is_some() {
                            t.pan += dx;
                            self.sp.touch = Some(t);
                            self.sp.frozen = true;
                            self.sp_render();
                        }
                    }
                    return;
                }
                let mut st = self.scope.s;
                // Engine columns of the px moved, the remainder kept.
                let n = dx * scope::COLS as i32 + self.sp.hpos_rem;
                let (e, r) = (n.div_euclid(su::GW as i32), n.rem_euclid(su::GW as i32));
                self.sp.hpos_rem = r;
                st.hpos = (st.hpos + e).clamp(0, scope::COLS as i32);
                self.sp_preview(st);
            }
            1 if self.sp.math.on && self.sp.math.mode == 5 => {
                // FFT centre (stock: centre -= dx, the spectrum follows the
                // finger); the last spectrum is re-drawn, no new one.
                let o = self.fft_hz_opts()[self.sp.math.hz.min(3) as usize];
                self.sp.math.ctr -= dx as f32 * o / su::DIV_W as f32;
                self.sp_math();
                self.sp_code(7);
            }
            k @ (2 | 3) => {
                let i = (k - 2) as usize;
                self.cur.x[i] = (self.cur.x[i] as i32 + dx).clamp(1, su::NCOL as i32) as u16;
                self.cursor_values();
                self.sp_code(4 + 10 * i as u8);
            }
            _ => {}
        }
    }

    pub(super) fn sp_code(&mut self, c: u8) {
        if let Some(t) = self.sp.touch.as_mut() {
            t.code = c;
        }
    }

    /// Drag preview of position settings: no hardware, no acquisition
    /// restart; the shown frame follows from the cache.
    pub(super) fn sp_preview(&mut self, st: scope::Settings) {
        self.scope.preview(st);
        self.sp.frozen = true;
        self.sp_render();
    }

    /// Release of the scope touch: tap = timebase step; a drag applies its
    /// settings once.
    #[inline(never)] // size
    pub(super) fn sp_release(&mut self, now: u64) {
        let Some(t) = self.sp.touch.take() else { return };
        self.sp.guide_until = now + GUIDE_MS;
        // A marker dragged from its zone: the selection as before the press
        // (the empty graph's up / down keeps moving what was selected).
        if t.hit && t.moving {
            self.sp.presel = false;
        }
        (self.sp.sel_v, self.sp.sel_h, self.sp.last_h) = su::sel_after(t.hit && t.moving, (self.sp.sel_v, self.sp.sel_h, self.sp.last_h), t.prev);
        // DBG:GEST? log.
        if t.moving && t.code != 0 {
            let i = if self.gest_n < GEST_N {
                self.gest_n += 1;
                self.gest_n - 1
            } else {
                self.gest_log.copy_within(1.., 0);
                GEST_N - 1
            };
            let v = matches!(t.code, 1 | 3 | 5 | 6 | 8 | 15 | 16) as u8;
            self.gest_log[i] = (t.code, v, t.travel.clamp(-999, 999) as i16, now.saturating_sub(t.t0).min(9999) as u16);
        }
        if self.sp.frozen {
            self.sp.frozen = false;
            let s = self.scope.s;
            if !s.run && t.pan != 0 {
                if let Some(a) = t.anchor {
                    self.scope.pan_from(a, su::eng_dx(t.pan));
                }
            }
            if s.pos != t.snap.pos || s.trig_row != t.snap.trig_row || s.hpos != t.snap.hpos || s.runt_row != t.snap.runt_row {
                self.scope.apply(s, now);
                self.sp_settings_changed();
            } else {
                self.scope.refresh();
            }
            return;
        }
        // A still tap on the marker that was already selected: the next
        // overlapping one (the stock cycling; the press picked the nearest,
        // preferring the selection).
        if t.hit && t.still() && self.sp.presel {
            self.sp.presel = false;
            let m = self.sp_model(now);
            if let Some((level, id)) = su::graph_cycle(&m, self.sp.sel_v, self.sp.sel_h, self.sp.last_h, t.p0.x as i16, t.p0.y as i16) {
                if level {
                    self.sp.sel_v = id;
                } else {
                    self.sp.sel_h = id;
                }
                self.sp.last_h = !level;
            }
            return;
        }
        // UF-08: a tap on the cursor tab cycles the cursors.
        if self.sp.cur_press {
            self.sp.cur_press = false;
            if t.still() {
                self.beep(now, 30);
                self.sp_cur_cycle();
            }
            return;
        }
        // A tap on an armed tap-step zone steps once (a hold that already
        // repeated does not step again on release).
        if let Some(slower) = t.arm.release(t.still()) {
            self.sp.last_tap = None;
            self.sp_tb_step(slower, now);
            return;
        }
        // UF-09: a double tap where a tap does nothing (no marker, no
        // tap-step zone: the graph middle in Corners mode, anywhere with the
        // tap step Off; never in Halves, where every tap steps): CH1 position
        // to the centre and the trigger at 50 % (a stopped record: centred on
        // its trigger point).
        if t.still() && !t.hit {
            let p = t.p0;
            let dbl = self.sp.last_tap.is_some_and(|(t1, q)| {
                now.saturating_sub(t1) <= DOUBLE_MS && (p.x as i32 - q.x as i32).abs() <= 30 && (p.y as i32 - q.y as i32).abs() <= 30
            });
            if dbl {
                self.sp.last_tap = None;
                self.sp_centre(now);
            } else {
                self.sp.last_tap = Some((now, p));
            }
        } else {
            self.sp.last_tap = None;
        }
    }

    /// UF-09 double tap: CH1 position 0 (the trigger levels keep their
    /// volts), trigger position 50 %; stopped: the stored record centred on
    /// its trigger point.
    pub(super) fn sp_centre(&mut self, now: u64) {
        let mut st = self.scope.s;
        st.trig_row -= st.pos;
        st.runt_row -= st.pos;
        st.pos = 0;
        st.hpos = 200;
        self.scope.centre_stored();
        self.beep(now, 60);
        self.sp.guide_until = now + GUIDE_MS;
        self.scope_set(st, now);
    }

    /// UF-08 cursor tab: off -> X -> Y -> off. The cursors are the stock
    /// cursor measurements (X2-1 + Xf, Y2-1) in the measurement row; the
    /// selection from before the first tap comes back with "off".
    pub(super) fn sp_cur_cycle(&mut self) {
        const XS: [u8; 2] = [7, 8];
        // Y: Y2-1 of CH1, and of CH2 (its V/div) while CH2 is shown.
        const YS: [u8; 1] = [17];
        const YS2: [u8; 2] = [17, 17 | crate::scope_meas::CH2];
        let cur = |id: &u8| XS.contains(&crate::scope_meas::item(*id)) || YS.contains(&crate::scope_meas::item(*id));
        let state = self.sp_cur_state();
        let base = match self.sp.cur_saved {
            Some(b) if state != su::CUR_OFF => b,
            _ => {
                let b = (self.meas_sel, self.meas_n);
                self.sp.cur_saved = Some(b);
                b
            }
        };
        let rest = base.0[..base.1].iter().copied().filter(|id| !cur(id));
        let mut sel = [0u8; crate::scope_meas::MAX_SEL];
        let mut n = 0;
        let lead: &[u8] = match state {
            su::CUR_OFF => &XS,
            su::CUR_X if self.ch2.on => &YS2,
            su::CUR_X => &YS,
            _ => &[],
        };
        if lead.is_empty() {
            // Back to the saved selection.
            sel = base.0;
            n = base.1;
            self.sp.cur_saved = None;
        } else {
            for id in lead.iter().copied().chain(rest) {
                if n < crate::scope_meas::MAX_SEL {
                    sel[n] = id;
                    n += 1;
                }
            }
        }
        self.meas_sel = sel;
        self.meas_n = n;
        self.cursors_from_selection();
        self.cursor_values();
        self.sp_cells();
    }

    /// Cursor tab state from the measurement selection.
    pub(super) fn sp_cur_state(&self) -> u8 {
        if self.sp.cur_hide {
            return 0;
        }
        let sel = &self.meas_sel[..self.meas_n];
        let has = |id: u8| sel.iter().any(|&s| crate::scope_meas::item(s) == id);
        let x = has(7) || has(8);
        let y = has(17);
        match (x, y) {
            (true, false) => su::CUR_X,
            (false, true) => su::CUR_Y,
            (false, false) => su::CUR_OFF,
            // Both (chosen in the Measure tab): the next tap turns them off.
            _ => su::CUR_Y,
        }
    }

    pub(super) fn sp_recentre(&mut self, now: u64) {
        let mut st = self.scope.s;
        if self.sp.last_h {
            if self.sp.sel_h == 1 {
                // FFT centre: the span starts at DC again.
                self.sp.math.ctr = 0.0;
                self.sp_math();
                self.beep(now, 60);
                self.sp.touch = None;
                return;
            }
            if self.sp.sel_h != 0 {
                return;
            }
            st.hpos = 200;
        } else {
            match self.sp.sel_v {
                2 => {
                    let m = &mut self.sp.math;
                    if m.mode == 5 {
                        m.fft_off = Math::DEFAULT.fft_off;
                    } else {
                        m.abs_off = Math::DEFAULT.abs_off;
                    }
                    self.sp_math();
                    self.beep(now, 60);
                    self.sp.touch = None;
                    return;
                }
                0 => {
                    st.trig_row -= st.pos;
                    st.runt_row -= st.pos;
                    st.pos = 0;
                }
                su::CH2_LEVEL if self.ch2.on => {
                    // CH2 back on the centre line (source DMM: the level too).
                    if self.scope.s.tsrc == scope::TSRC_CH2 {
                        let mut s2 = self.scope.s;
                        s2.trig_row = (s2.trig_row - self.ch2.pos as i32).clamp(-10, 290);
                        self.scope_set(s2, now);
                    }
                    self.ch2.pos = 0;
                    self.scope.ch2_pos = 0;
                    self.sp_render();
                    self.sp_settings_changed();
                    self.beep(now, 60);
                    self.sp.touch = None;
                    self.sp.guide_until = now + GUIDE_MS;
                    return;
                }
                1 => {
                    let (hi, lo) = (self.meas_res.v[12], self.meas_res.v[13]);
                    if !(hi.is_finite() && lo.is_finite()) {
                        return;
                    }
                    st.trig_row = (self.scope.row_of_volts((hi + lo) / 2.0) as i32).clamp(-10, 290);
                }
                _ => return,
            }
        }
        self.beep(now, 60);
        self.sp.touch = None;
        self.sp.guide_until = now + GUIDE_MS;
        self.scope_set(st, now);
    }

    /// Tap-step of the timebase (true = slower): applied with a 30 ms beep
    /// and the stepped tab's pressed style; Halves: the tabs stay 2 s (the
    /// guide-line time). Nothing at the limit (its tab is hidden).
    /// "Max zoom" when the scope took a slower timebase than `want`: stopped,
    /// at the stored record's resolution (`Scope::tb_floor`; SCPI clamps
    /// without it).
    pub(super) fn sp_tb_floor_toast(&mut self, want: usize, now: u64) {
        if !self.scope.s.run && self.scope.s.tb > want && self.scope.s.tb == self.scope.tb_floor() {
            self.toast(now, "Max zoom", false);
        }
    }

    pub(super) fn sp_tb_step(&mut self, slower: bool, now: u64) -> bool {
        let mut st = self.scope.s;
        let top = self.tb_top() as usize;
        let lo = self.scope.tb_floor().min(st.tb);
        let tb = if slower { (st.tb + 1).min(top) } else { st.tb.saturating_sub(1).max(lo) };
        if tb == st.tb {
            // Stopped at the record's resolution (the faster tab is still shown).
            if !slower && !st.run && lo > if self.scope.wave_on() { scope::WAVE_TB_MIN } else { scope::TB_MIN } {
                self.toast(now, "Max zoom", false);
            }
            return false;
        }
        st.tb = tb;
        self.beep(now, 30);
        self.scope_set(st, now);
        self.sp.step_until = now + FLASH_MS;
        self.sp.step_side = slower;
        if self.sp.tap_mode == su::TAP_HALVES {
            self.sp.tabs_until = now + GUIDE_MS;
        }
        true
    }

    /// End a held drag / pinch whose end may never arrive (a popup, AUTO,
    /// an overlay or a key took over): a pinch is dropped (nothing applied),
    /// a drag applies what it moved so far; the acquisition runs again
    /// (pre-flash review 7389e8a B1: a stale pinch kept it held and carried
    /// its index into the other axis).
    pub(crate) fn sp_end_hold(&mut self, now: u64) {
        if self.sp.pinch.is_some() {
            self.sp_pinch_end(false, now);
        }
        let held = core::mem::replace(&mut self.sp.frozen, false);
        if let Some(t) = self.sp.touch.take() {
            if held {
                let s = self.scope.s;
                if !s.run && t.pan != 0 {
                    if let Some(a) = t.anchor {
                        self.scope.pan_from(a, su::eng_dx(t.pan));
                    }
                }
                self.scope.apply(s, now);
                self.sp_settings_changed();
            }
        } else if held {
            let s = self.scope.s;
            self.scope.apply(s, now);
        }
    }

    // ------------------------------------------------------------ pinch

    pub(super) fn sp_pinch(&mut self, axis: Axis, s0: u16, s: u16) {
        if self.sp.touch.is_some() {
            self.sp.touch = None;
        }
        let st = self.scope.s;
        let h = axis == Axis::H;
        let prev = self.sp.pinch.map(|p| su::PinchState { horizontal: p.axis == Axis::H, i0: p.i0, i: p.i });
        let tb_max = if self.scope.roll { scope::TB_MAX } else { scope::TB_YT_MAX };
        let tb_min = self.scope.tb_floor().min(st.tb);
        let mode = pinch_mode();
        let r = s.max(1) as f32 / s0.max(1) as f32;
        let n = if axis == Axis::V && self.scope.wave_on() {
            // The wave view: its V/div step list (app_wave.rs), any mode.
            let i0 = prev.filter(|p| !p.horizontal).map_or(self.wave_step_now(), |p| p.i0);
            su::PinchState { horizontal: false, i0, i: self.wave_pinch_step(i0, r) }
        } else {
            su::pinch_step_mode(mode, prev, h, s0, s, st.tb, st.vidx(), tb_min, tb_max)
        };
        let p = Pinch { axis, i0: n.i0, i: n.i, r };
        let live_moved = mode == su::PINCH_LIVE && self.sp.pinch.map_or(true, |q| q.r != r);
        let changed = prev.map_or(true, |q| q != n) || live_moved;
        if changed || !self.sp.bubble {
            self.sp.pinch = Some(p);
            self.sp_render();
            if !self.redraw && self.overlay.is_none() {
                self.sp.bubble = true;
                self.sp.bubble_dirty = true;
                su::graph().set_hole(Some(BUBBLE));
                self.sp_update(self.now);
            }
        }
    }

    pub(super) fn sp_pinch_end(&mut self, ok: bool, now: u64) {
        let Some(p) = self.sp.pinch.take() else { return };
        self.sp.bubble = false;
        su::graph().set_hole(None);
        let mut st = self.scope.s;
        if ok && p.i != p.i0 && p.axis == Axis::V && self.scope.wave_on() {
            self.wave_step_to(p.i, now);
            self.sp_render();
        } else if ok && p.i != p.i0 {
            if p.axis == Axis::H {
                st.tb = p.i;
            } else {
                st.set_vidx(p.i);
            }
            self.scope_set(st, now);
            if p.axis == Axis::H {
                self.sp_tb_floor_toast(p.i, now);
            }
        } else {
            self.sp_render();
        }
    }

    /// The pinch value bubble (opendm40 addition, stock purple toast style).
    pub(super) fn sp_bubble_draw(&self) {
        let Some(p) = self.sp.pinch else { return };
        let mut b = su::Buf::new();
        if p.axis == Axis::H {
            b.push(su::TB_LABELS[p.i.min(29)]).push("/div");
        } else if self.scope.wave_on() {
            su::fmt_div(&mut b, self.wave_step_vdiv(p.i), self.ch1_unit());
            b.push("/div");
        } else {
            su::fmt_div(&mut b, scope::VSTEPS[p.i.min(scope::VIDX_MAX)] * self.scope.s.probe, self.ch1_unit());
            b.push("/div");
            if p.i < 2 {
                b.push(" zoom"); // digital: range 0's codes stretched
            }
        }
        let t = sf::Ink::new(sf::SC_F16, BUBBLE, b.as_str(), 8, 0);
        let bg = su::C_FILL;
        sf::paint(BUBBLE, &[(1, bg), (0, su::C_PURPLE)], |x, y| {
            if let Some(g) = t.at(x, y) {
                return (su::C_WHITE, 2 << 8 | g as u16);
            }
            if sf::in_rbox(BUBBLE, 8, 0x0f, x, y) { (su::C_PURPLE, 1 << 8) } else { (bg, 0) }
        });
    }
}
