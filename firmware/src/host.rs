//! The host's commands that need the main loop's own state (main.rs `run`),
//! one function per group, and the end of a READ? that got no reading. The
//! rest of SCPI is App::scpi (app.rs). Each returns whether `scpi` holds a
//! reply.

use super::*;

/// What a DBG: command may change in the main loop.
pub struct Loop<'a> {
    pub now: u64,
    pub hw: &'a usb::HwStatus,
    pub disk: &'a spiflash::SpiFlash,
    pub gestures: &'a mut gesture::Tracker,
    /// The watchdog is fed until here (`feeding`: DBG:RELEASE ends it).
    pub deadline: &'a mut u64,
    pub feeding: &'a mut bool,
    /// A SYSRESETREQ is due then (DBG:RESET).
    pub reset_at: &'a mut Option<u64>,
    /// DBG:KEY n,ms: the deferred key-up (code, due time).
    pub key_up: &'a mut Option<(u8, u64)>,
    pub draw_hold_until: &'a mut u64,
    /// DBG:AD2:DRAW.
    pub log_draw: &'a mut u8,
}

/// DBG: commands (USB only).
#[inline(never)]
pub fn dbg(st: Loop, d: scpi::Dbg, app: &mut app::App, clk: &mut Clock, logger: &mut logger::Logger, scpi: &mut scpi::Scpi, port: &mut dyn bt::ScpiPort) -> bool {
    let now = st.now;
    match d {
        scpi::Dbg::Upload(op, a, b) => {
            scpi.len = 0;
            let r = match op {
                0 => upload::begin(a, b, now).map(|_| None),
                1 => upload::end().map(|(size, crc)| Some(([size, crc, 0], 2))),
                2 => {
                    upload::abort();
                    Ok(None)
                }
                _ => {
                    let (on, got, size) = upload::status();
                    Ok(Some(([on as u32, got, size], 3)))
                }
            };
            match r {
                Ok(Some((v, n))) => {
                    for (i, x) in v[..n].iter().enumerate() {
                        if i > 0 {
                            scpi.put_bytes(b",");
                        }
                        scpi.put_u32(*x);
                    }
                    true
                }
                Ok(None) => false,
                Err(e) => {
                    scpi.set_err(e);
                    false
                }
            }
        }
        scpi::Dbg::CapDisMs(k) => {
            if let Some(k) = k {
                crate::dmm::set_cap_dis_ms(k);
                false
            } else {
                scpi.len = 0;
                put_u32(scpi, crate::dmm::cap_dis_ms());
                true
            }
        }
        scpi::Dbg::CapJumpN(k) => {
            if let Some(k) = k {
                crate::dmm::set_cap_jumpn(k);
                false
            } else {
                scpi.len = 0;
                put_u32(scpi, crate::dmm::cap_jumpn());
                true
            }
        }
        scpi::Dbg::CapDisEnd(k) => {
            if let Some(k) = k {
                crate::dmm::set_cap_dis_end(k);
                false
            } else {
                scpi.len = 0;
                put_u32(scpi, crate::dmm::cap_dis_end());
                true
            }
        }
        scpi::Dbg::CapDisMode(k) => {
            if let Some(k) = k {
                crate::dmm::set_cap_dismode(k);
                false
            } else {
                scpi.len = 0;
                put_u32(scpi, crate::dmm::cap_dismode());
                true
            }
        }
        scpi::Dbg::CapDisRef(k) => {
            if let Some(k) = k {
                crate::dmm::set_cap_disref(k);
                false
            } else {
                scpi.len = 0;
                put_u32(scpi, crate::dmm::cap_disref());
                true
            }
        }
        scpi::Dbg::CapIdis(k) => {
            if let Some(k) = k {
                crate::dmm::set_cap_idis(k);
                false
            } else {
                scpi.len = 0;
                put_u32(scpi, crate::dmm::cap_idis());
                true
            }
        }
        scpi::Dbg::CapClass(k) => {
            if let Some(k) = k {
                crate::dmm::set_cap_class(k);
                false
            } else {
                scpi.len = 0;
                put_u32(scpi, crate::dmm::cap_class() as u32);
                true
            }
        }
        scpi::Dbg::Cap => {
            scpi.len = 0;
            for (i, v) in app.dmm.cap_info().iter().enumerate() {
                if i > 0 {
                    scpi.put_bytes(b",");
                }
                scpi.put_f32(*v);
            }
            true
        }
        scpi::Dbg::Fast => {
            let (used, rej, vos, conv) = app.dmm.fast_info();
            scpi.len = 0;
            put_u32(scpi, used);
            scpi.put_bytes(b",");
            put_u32(scpi, rej);
            scpi.put_bytes(b",");
            if vos < 0.0 {
                scpi.put_bytes(b"-");
            }
            put_u32(scpi, (vos.abs() + 0.5) as u32);
            scpi.put_bytes(b",");
            put_u32(scpi, (conv + 0.5) as u32);
            true
        }
        scpi::Dbg::Idle(set) => {
            app.dbg_idle(set, now, scpi);
            set.is_none()
        }
        #[cfg(feature = "dbg-ohm6")]
        scpi::Dbg::Ohm6(set) => {
            app.dmm.ohm600_dbg(set, scpi);
            set.is_none()
        }
        #[cfg(not(feature = "dbg-ohm6"))]
        scpi::Dbg::Ohm6(_) => false,
        scpi::Dbg::Ping(ms) => {
            if ms > 0 {
                *st.deadline = (*st.deadline).max(now + (ms as u64).min(KEEPALIVE_MAX_MS));
            }
            let flags = st.hw.pllsai_locked as u32 | (st.hw.core_idle as u32) << 1;
            let left = if *st.feeding { scpi::keepalive_left(*st.deadline, now) } else { 0 };
            scpi.len = 0;
            for (i, v) in [now as u32, flags, left].iter().enumerate() {
                if i > 0 {
                    scpi.put_bytes(b",");
                }
                let mut t = [0u8; 10];
                let mut i = t.len();
                let mut v = *v;
                loop {
                    i -= 1;
                    t[i] = b'0' + (v % 10) as u8;
                    v /= 10;
                    if v == 0 {
                        break;
                    }
                }
                scpi.put_bytes(&t[i..]);
            }
            true
        }
        scpi::Dbg::Input(kind, x, y) => {
            prof::touch(prof::cyc());
            let p = touch::Point { x, y };
            let g = match kind {
                0 => Some(gesture::Gesture::Tap(p)),
                1 => Some(gesture::Gesture::SwipeLeft),
                2 => Some(gesture::Gesture::SwipeRight),
                // DBG:KEY n[,ms]: a full click; y = hold ms
                // (0: release now, else the key-up is deferred).
                3 => {
                    if let Some((c, _)) = st.key_up.take() {
                        app.gesture(clk, gesture::Gesture::KeyUp(c)); // still held: release first
                    }
                    app.gesture(clk, gesture::Gesture::KeyDown(x as u8));
                    if y == 0 {
                        Some(gesture::Gesture::KeyUp(x as u8))
                    } else {
                        *st.key_up = Some((x as u8, now + y as u64));
                        None
                    }
                }
                4 => st.gestures.synth_swipe_down(x as u8, now), // DBG:SWIPE D,n
                _ => None,
            };
            if let Some(g) = g {
                app.gesture(clk, g);
            }
            false
        }
        scpi::Dbg::Drag(v) => {
            let (p0, p1) = (touch::Point { x: v[0], y: v[1] }, touch::Point { x: v[2], y: v[3] });
            st.gestures.synth_drag(p0, p1, v[4], v[5], v[6], now, |g| app.gesture(clk, g));
            // All events ran in this pass: time from the release
            // to the first frame drawn (acquisition restart cost).
            prof::touch(prof::cyc());
            false
        }
        scpi::Dbg::Lcd(x, y, w, h, n) => {
            // Raw GRAM words after RAMRD (dummy first) as #4 block.
            let n = (n as usize).min((usbtmc::RSP_MAX - 8) / 2);
            let mut hdr = [b'#', b'4', 0, 0, 0, 0];
            let bytes = n * 2;
            for (i, d) in [1000, 100, 10, 1].iter().enumerate() {
                hdr[2 + i] = b'0' + ((bytes / d) % 10) as u8;
            }
            let buf = port.rsp_buf();
            buf[..6].copy_from_slice(&hdr);
            lcd::set_window_cmd(x, y, x + w - 1, y + h - 1, lcd::CMD_RAMRD);
            for i in 0..n {
                let v = lcd::read_data().to_le_bytes();
                buf[6 + 2 * i] = v[0];
                buf[7 + 2 * i] = v[1];
            }
            port.respond_len(6 + bytes);
            *st.draw_hold_until = now + 300;
            false
        }
        // Never parsed without the features (scpi.rs).
        #[cfg(not(feature = "dbg-touch"))]
        scpi::Dbg::Touch(_) => false,
        #[cfg(not(feature = "dbg-prof"))]
        scpi::Dbg::Prof(_) => false,
        #[cfg(feature = "dbg-touch")]
        scpi::Dbg::Touch(clear) => {
            if clear {
                touch::log_clear();
            } else {
                let n = touch::log_text(port.rsp_buf(), now);
                port.respond_len(n);
            }
            false
        }
        // (With the feature dbg-diag: main.rs.)
        scpi::Dbg::Diag => false,
        scpi::Dbg::Flash => {
            scpi.len = 0;
            let mut t = [0u8; 16];
            for i in 0..6 {
                t[i] = b"0123456789ABCDEF"[(st.disk.id >> (20 - 4 * i) & 0xF) as usize];
            }
            scpi.put_bytes(&t[..6]);
            let (sh, pp) = (screenshot::stats(), screenshot::prep_stats());
            for v in [msc::BlockDevice::block_count(st.disk), st.disk.failed() as u32, sh[0], sh[1], sh[2], sh[3], pp[0], pp[1], pp[2], fat16conv::last() as u32] {
                scpi.put_bytes(b",");
                let s = dmm::format(&mut t, v as f32, 0);
                scpi.put_bytes(s.as_bytes());
            }
            true
        }
        #[cfg(feature = "dbg-prof")]
        scpi::Dbg::Prof(reset) => {
            if reset {
                prof::reset();
            } else {
                let n = prof::report(port.rsp_buf());
                port.respond_len(n);
            }
            false
        }
        scpi::Dbg::Release => {
            *st.feeding = false;
            false
        }
        scpi::Dbg::Reset => {
            *st.reset_at = Some(now + 50);
            false
        }
        #[cfg(feature = "dbg-hyspi")]
        scpi::Dbg::HySpi(n, div) => {
            // Bus self-test (hyspi.rs): the DMM is paused and its
            // row rewritten afterwards; the logger owns the chip.
            if logger.active() {
                scpi.set_err("Settings conflict");
                false
            } else {
                app.dmm_power(clk);
                let len = hyspi::self_test(n as u32, div, port.rsp_buf());
                port.respond_len(len);
                app.dmm.start(clk);
                app.meter.reset();
                app.last_raw = None;
                false
            }
        }
        #[cfg(feature = "dbg-hyspi")]
        scpi::Dbg::HySpiWr(mode, div) => {
            if logger.active() {
                scpi.set_err("Settings conflict");
                false
            } else {
                app.dmm_power(clk);
                let len = hyspi::write_test(mode, div, port.rsp_buf());
                port.respond_len(len);
                app.dmm.start(clk);
                app.meter.reset();
                app.last_raw = None;
                false
            }
        }
        // DBG:HYSPI needs --features dbg-hyspi (scpi.rs refuses it).
        #[cfg(not(feature = "dbg-hyspi"))]
        scpi::Dbg::HySpi(..) | scpi::Dbg::HySpiWr(..) => false,
        scpi::Dbg::Isr => {
            let i = logger.isr_stats();
            let cyc_ns = |c: u32| (c as u64 * 1_000_000_000 / clock::HCLK_HZ as u64) as u32;
            #[cfg(feature = "ad2-isr")]
            let (l, div) = (
                logger::isr::lock_stats(),
                hy3131::stream::div_used() as u32 + 1000 * hy3131::stream::cpha_used() as u32,
            );
            #[cfg(not(feature = "ad2-isr"))]
            let (l, div) = ([0u32; 11], 0u32);
            let vals = [
                cfg!(feature = "ad2-isr") as u32,
                logger.on_isr() as u32,
                i[0],
                if logger.on_isr() || i[0] != 0 { logger.captured() } else { 0 },
                i[1],
                i[2],
                logger.overwritten(),
                logger.bad(),
                hy3131::timeouts(),
                i[3],
                cyc_ns(i[5]),
                i[6] * 20, // timer counts at 50 MHz
                l[4],
                hy3131::forced_stops(),
                l[3],
                l[5], // signed
                l[6],
                l[2],
                l[1],
                div,
                l[9],
            ];
            scpi.len = 0;
            for (k, v) in vals.iter().enumerate() {
                if k > 0 {
                    scpi.put_bytes(b",");
                }
                if k == 15 && (*v as i32) < 0 {
                    scpi.put_bytes(b"-");
                    put_u32(scpi, (*v as i32).unsigned_abs());
                } else {
                    put_u32(scpi, *v);
                }
            }
            scpi.put_bytes(b",0x");
            for k in (0..8).rev() {
                scpi.put_bytes(&[b"0123456789abcdef"[(l[7] >> (4 * k)) as usize & 15]]);
            }
            scpi.put_bytes(b",");
            put_u32(scpi, l[10]);
            true
        }
        scpi::Dbg::Ad2(4, 255, _, _) => {
            #[cfg(feature = "ad2-isr")]
            let on = hy3131::stream::use_dma();
            #[cfg(not(feature = "ad2-isr"))]
            let on = false;
            scpi.len = 0;
            scpi.put_bytes(if on { b"1" } else { b"0" });
            true
        }
        scpi::Dbg::Ad2(4, m, _, _) => {
            #[cfg(feature = "ad2-isr")]
            hy3131::stream::set_dma_req(m);
            let _ = m;
            false
        }
        scpi::Dbg::Ad2(3, div, _, cpha) => {
            #[cfg(feature = "ad2-isr")]
            hy3131::stream::set_div_req(div, cpha != 0);
            let _ = (div, cpha);
            false
        }
        scpi::Dbg::Ad2(2, level, _, _) => {
            *st.log_draw = level;
            false
        }
        #[cfg(feature = "ad2-exp")]
        scpi::Dbg::Ad2(6, state, n, item) => {
            dbg_n7(app, clk, logger, scpi, port, item, state, n);
            false
        }
        #[cfg(feature = "ad2-exp")]
        scpi::Dbg::Ad2(5, r26, nr, flags) => {
            dbg_dcv(app, clk, logger, scpi, port, r26, nr, flags);
            false
        }
        // Without the feature the parser makes no TORN / NOISE /
        // DCV / N7 request.
        #[cfg(not(feature = "ad2-exp"))]
        scpi::Dbg::Ad2(..) => false,
        #[cfg(feature = "ad2-exp")]
        scpi::Dbg::Ad2(kind, r26, n, b) => {
            // Synchronous AD2 experiment in the current stock AC
            // row; the row is rewritten afterwards.
            if logger.active() || !matches!(app.dmm.mode(), 0 | 2 | 4..=6) {
                scpi.set_err("Settings conflict");
                false
            } else {
                app.dmm_power(clk);
                let buf = port.rsp_buf();
                let len = if kind == 0 {
                    ad2exp::torn(r26, n as u32, b != 0, buf)
                } else {
                    ad2exp::noise(r26, n as u32, b, buf)
                };
                port.respond_len(len);
                app.dmm.start(clk);
                app.meter.reset();
                app.last_raw = None;
                false
            }
        }
    }
}

/// MMEMory: the disk's files.
#[inline(never)]
pub fn mmem(c: scpi::Mmem, scpi: &mut scpi::Scpi, port: &mut dyn bt::ScpiPort) -> bool {
    match c {
        scpi::Mmem::Cat => {
            let mut err = None;
            port.respond_with(&mut |b| csvlog::catalog_scpi(b).map_err(|e| err = Some(e)).ok());
            if let Some(e) = err {
                scpi.set_err(if e == csvlog::GErr::Busy { "Mass storage busy" } else { "Mass storage error" });
            }
            false
        }
        scpi::Mmem::Data(name, off, len) => {
            // #4nnnn + up to 6000 bytes (dlog.rs: a LOGnnn.CSV is
            // generated from its LOGnnn.DLG).
            let mut err = None;
            port.respond_with(&mut |b| {
                let len = (len as usize).min(b.len().saturating_sub(6));
                match dlog::data(&name, off, &mut b[6..6 + len]) {
                    Ok(n) => {
                        b[..2].copy_from_slice(b"#4");
                        for (i, d) in [1000usize, 100, 10, 1].iter().enumerate() {
                            b[2 + i] = b'0' + (n / d % 10) as u8;
                        }
                        Some(6 + n)
                    }
                    Err(e) => {
                        err = Some(e);
                        None
                    }
                }
            });
            match err {
                Some(dlog::DataErr::NotFound) => scpi.set_err("File name not found"),
                Some(_) => scpi.set_err("Mass storage error"),
                None => {}
            }
            false
        }
        // Deleting files over an open radio link: USB only.
        scpi::Mmem::Del(_) if !port.trusted() => {
            scpi.set_err(bt::proto::REFUSED);
            false
        }
        scpi::Mmem::Del(name) => {
            match csvlog::delete(&name) {
                Ok(()) => {}
                Err(csvlog::GErr::NotFound) => scpi.set_err("File name not found"),
                Err(csvlog::GErr::Busy) => scpi.set_err("Mass storage busy"),
                Err(_) => scpi.set_err("Mass storage error"),
            }
            false
        }
    }
}

/// LOG: the data logger, the fast logger to the disk (`log_disk`,
/// `log_dur_s`: LOG:DEST, LOG:DURation) and the CSV recording.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub fn log(
    l: scpi::Log,
    now: u64,
    app: &mut app::App,
    clk: &mut Clock,
    logger: &mut logger::Logger,
    scpi: &mut scpi::Scpi,
    port: &mut dyn bt::ScpiPort,
    log_disk: &mut bool,
    log_dur_s: &mut u32,
) -> bool {
    match l {
        scpi::Log::Csv(Some(on)) => {
            if on {
                if let Some(e) = app.rec_conflict() {
                    // The Wave view / inrush page stream: the
                    // DMM poll is paused, no rows would come.
                    scpi.set_err(e);
                } else {
                    // The DMM needs its analog side (as MEAS?).
                    app.dmm_power(clk);
                    if !app.rec_start(now) {
                        scpi.set_err("Settings conflict");
                    }
                }
            } else {
                csvlog::stop();
            }
            false
        }
        scpi::Log::Csv(None) => {
            scpi.len = csvlog::status_scpi(&mut scpi.buf);
            true
        }
        // Record page settings (decision 2026-10-22 #1).
        l @ (scpi::Log::CsvInt(_) | scpi::Log::CsvDur(_) | scpi::Log::CsvChg(_)) => {
            let r = rec_scpi(scpi, l);
            if !r {
                app.invalidate();
            }
            r
        }
        scpi::Log::CsvFree => match csvlog::free_bytes() {
            Ok(f) => {
                scpi.len = 0;
                put_u32(scpi, f);
                true
            }
            Err(e) => {
                scpi.set_err(if e == csvlog::GErr::Busy { "Mass storage busy" } else { "Mass storage error" });
                false
            }
        },
        scpi::Log::State(Some(on)) => {
            if let Some(e) = on.then(|| log_on_check(app, logger, *log_disk, *log_dur_s, port.trusted())).flatten() {
                // Refused, or a disk session began (Err("")).
                if !e.is_empty() {
                    scpi.set_err(e);
                }
            } else if on {
                // AD1 needs a DC mode (1 DCV, 3 DCmV, 7/8/9 DCA),
                // AD2 a stock AC row (0 ACV, 2 ACmV, 4/5/6 ACA) or
                // DC V / mV (their AD2 rows, E7); never AC+DC or
                // AUTO coupling (16/17/19/20: alternating rows,
                // whose current phase is a plain mode), the power
                // meter, ohm, cap, freq, temp (logger::Logger::mode_ok).
                let m = app.dmm.mode();
                let alt = matches!(app.dmm.func(), 16 | 17 | dmm::FUNC_V_AUTO | dmm::FUNC_A_AUTO) || app.dmm.pw.on;
                if !alt && logger::Logger::mode_ok(logger.ad2(), m) {
                    app.dmm_power(clk);
                    // Guarantee the full row is applied before the
                    // logger overrides R22 (AD1OSR) / R26 (AD2).
                    app.dmm.start(clk);
                    logger.start(m, app.dmm.range(), app.scope.vacate(crate::recmem::Part::Ring));
                } else {
                    scpi.set_err("Settings conflict");
                }
            } else if fastlog::active() {
                fastlog::request_stop();
            } else if !logger.wave() {
                logger.stop();
            }
            false
        }
        scpi::Log::State(None) => {
            scpi.len = 0;
            scpi.put_bytes(if logger.host_active() || fastlog::active() { b"1" } else { b"0" });
            true
        }
        // LOG:DISK? is polled by a host during a disk session
        // (the AD2 ISR streaming): region B, not fast_scpi.
        scpi::Log::Disk => {
            fast_status(scpi);
            true
        }
        scpi::Log::Dest(_) | scpi::Log::Dur(_) => {
            fast_scpi(scpi, l, log_disk, log_dur_s, logger.host_active())
        }
        scpi::Log::Source(Some(ad2)) => {
            // The source also selects what poll() reads: not
            // switched under a running session.
            if (logger.host_active() || fastlog::active()) && ad2 != logger.ad2() {
                scpi.set_err("Settings conflict");
            } else {
                logger.set_ad2(ad2);
            }
            false
        }
        scpi::Log::Source(None) => {
            scpi.len = 0;
            scpi.put_bytes(if logger.ad2() { b"AD2" } else { b"AD1" });
            true
        }
        scpi::Log::SRate(Some(hz)) => {
            logger.set_req_hz(hz);
            false
        }
        scpi::Log::SRate(None) => {
            scpi.len = 0;
            put_u32(scpi, logger.req_hz());
            true
        }
        scpi::Log::Gaps => {
            scpi.len = 0;
            let g = logger.gaps();
            let vals = [logger.bad(), logger.max_gap_us(), g[0], g[1], g[2], g[3], g[4]];
            for (i, v) in vals.iter().enumerate() {
                if i > 0 {
                    scpi.put_bytes(b",");
                }
                put_u32(scpi, *v);
            }
            true
        }
        scpi::Log::Osr(Some(n)) => {
            logger.set_osr(n);
            false
        }
        scpi::Log::Osr(None) => {
            scpi.len = 0;
            put_u32(scpi, logger.osr() as u32);
            true
        }
        scpi::Log::Chop(Some(on)) => {
            logger.set_chop(on);
            false
        }
        scpi::Log::Chop(None) => {
            scpi.len = 0;
            scpi.put_bytes(if logger.chop() { b"1" } else { b"0" });
            true
        }
        scpi::Log::Rate => {
            scpi.len = 0;
            put_u32(scpi, logger.measured_hz());
            true
        }
        scpi::Log::Count => {
            scpi.len = 0;
            for (i, v) in [logger.buffered(), logger.captured(), logger.overwritten(), logger.missed(), logger.lost()]
                .iter()
                .enumerate()
            {
                if i > 0 {
                    scpi.put_bytes(b",");
                }
                put_u32(scpi, *v);
            }
            true
        }
        scpi::Log::Scale => {
            log_scale(scpi, logger, app.dmm.ad2_scale());
            true
        }
        scpi::Log::Preamble => {
            scpi.len = 0;
            let ad2 = logger.ad2();
            let r26 = logger.r26();
            let vals = [
                logger.mode() as u32,
                logger.range() as u32,
                if ad2 { (r26 & 7) as u32 } else { logger.osr() as u32 },
                logger.nominal_us(),
                logger.measured_hz(),
                logger.chop() as u32,
                ad2 as u32,
                if ad2 { logger.req_hz() } else { 0 },
                logger.nominal_mhz(),
                if ad2 { r26 as u32 } else { 0 },
                (ad2 && logger.mode() == 0) as u32, // AC V: AC-coupled
            ];
            for (i, v) in vals.iter().enumerate() {
                if i > 0 {
                    scpi.put_bytes(b",");
                }
                put_u32(scpi, *v);
            }
            true
        }
        scpi::Log::Data => {
            // Definite-length #4nnnn block straight into the USBTMC
            // response buffer (6144 B), like Dbg::Lcd. scpi.buf is
            // only 512 B and #3 caps at 999 bytes, so neither fits.
            if fastlog::owns_ring() {
                // The disk session drains the ring.
                port.respond(b"#40000");
            } else if !port.trusted() && logger.host_active() && (logger.ad2() || logger.nominal_mhz() > BT_MAX_HZ * 1000) {
                port.respond(b"#40000");
                scpi.set_err("Rate too high for Bluetooth");
            } else {
                let par = fmt_par(logger, app.dmm.ad2_scale());
                port.respond_with(&mut |buf| Some(logger.encode_fmt(buf, &par)));
            }
            false
        }
        scpi::Log::Format(Some(f)) => {
            logger.set_fmt(f);
            false
        }
        scpi::Log::Format(None) => {
            scpi.len = 0;
            scpi.put_bytes(match logger.fmt() {
                logger::FMT_PACKED => b"PACK",
                logger::FMT_DLG => b"DLG",
                _ => b"ROWS",
            });
            true
        }
    }
}

/// READ? / MEAS? / FETCh? waits whose time is up (every pass).
#[inline(never)]
pub fn expire(now: u64, app: &app::App, scpis: &mut [scpi::Scpi; 2], msgs: &mut [scpi_msg::Msg; 2], scpi_wait: &mut [Option<(u32, bool, u64, u64)>; 2]) {
    for src in [USB, BT] {
        // Power meter: a wait for the host's own settle follows its range
        // hunt (each step restarts the P / V / I cycle, ~1.9 s).
        if let Some(w) = scpi_wait[src].as_mut().filter(|w| w.1 && app.dmm.pw.on) {
            w.3 = w.3.max(app.dmm.deadline() + SCPI_WAIT_MS).min(w.2 + 15_000);
        }
        // Ohm: a host's settle wait (CONF:RES then READ?, MEAS:RES?)
        // follows the range hunt (each step moves the deadline) and the
        // vet of its last range (dmm.rs OHM_VET_*: one conversion more).
        // Not a FETCh? (its expiry stays SCPI_WAIT_MS after its deadline).
        if let Some(w) = scpi_wait[src].as_mut().filter(|w| w.3 > w.2 + SCPI_QUICK_MS && app.dmm.hy_mode() == 10 && !app.dmm.pw.on) {
            w.3 = w.3.max(app.dmm.deadline() + SCPI_WAIT_MS).min(w.2 + 8_000);
        }
        if !scpi_wait[src].is_some_and(|w| now >= w.3) {
            continue;
        }
        // No fresh DMM reading in time (a slow capacitance / temperature
        // range, a range hunt, a stalled converter): answer now rather
        // than after the host's timeout, with the latest reading of the
        // current function if there is one.
        // A wait the function changed under (WAIT_ORPHAN) or no reading
        // of the current function: SCPI NaN, not the overload value, so
        // that a host (libsigrok's DM40 profile) can skip it. The same
        // while a range change has no reading yet (Dmm::reading_pending:
        // the AC+DC settle, an autorange step): the latest reading is
        // from before it.
        let orphan = scpi_wait[src].is_some_and(|w| w.3 == WAIT_ORPHAN);
        scpi_wait[src] = None;
        let scpi = &mut scpis[src];
        scpi.len = 0;
        // AUTO coupling still deciding (AUTO_WAIT_MS): the part it shows.
        let live = app.meter.live().copied().filter(|_| !orphan && !app.dmm.reading_pending());
        match live.or_else(|| app.auto_prov().filter(|_| !orphan)) {
            Some(r) => scpi.put_reading(&r),
            None => {
                scpi.put_bytes(scpi::NAN);
                scpi.set_err("Data stale");
            }
        }
        msgs[src].reply(&scpi.buf[..scpi.len]); // the rest of the message runs next pass
    }
}
