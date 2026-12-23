//! The AD2 stream's owners besides a host's LOG session: the scope page's CH2
//! (app_ch2.rs), the Wave view (app_wave.rs) and the inrush page
//! (app_inrush_live.rs). Their requests meet the logger here, once per
//! main-loop pass (main.rs `run`).

use super::*;

/// Start, restart and stop the pages' streams; end a stream the DMM changed
/// under. `wave_paused`: the Wave view's stream waits for a disk job;
/// `draw`: the panel may be drawn.
#[inline(never)]
pub fn poll(now: u64, app: &mut app::App, clk: &mut Clock, logger: &mut logger::Logger, scpis: &mut [scpi::Scpi; 2], wave_paused: &mut bool, draw: bool) {
    // The DMM CH2 of the MCX scope page (app_ch2.rs): its stream starts,
    // restarts at a timebase in another rate band and stops here, before
    // the wave view's / inrush page's requests (their streams take the
    // logger over: CH2's is stopped first, `ch2_want` is None in their
    // views). A disk job stops it (region C code every pass, as the
    // wave view's pause); it starts again after. A stream it did not
    // start (a host session, the wave view, inrush) is left alone.
    {
        let want = app.ch2_want().filter(|_| !screenshot::busy() && !logger.host_active() && !fastlog::active() && app.scope.lendable(recmem::Part::Ch2));
        let mine = app.ch2_live() && logger.active() && logger.wave();
        if app.ch2_live() && !mine {
            app.ch2_lost(now); // a DMM change, or taken over
        }
        match want {
            Some(fs) if (!mine || app.ch2_fs() != fs) && (mine || !logger.active()) => {
                let fresh = !logger.active();
                if mine {
                    logger.stop();
                }
                if fresh {
                    // The full row first, as the wave view's entry.
                    app.dmm.start(clk);
                }
                if app.dmm.ad2_scale().is_some() && logger::Logger::mode_ok(true, app.dmm.mode()) {
                    csvlog::catalog_warm(); // MMEM:CAT? while CH2 streams: from the cache
                    logger.start_wave(app.dmm.mode(), app.dmm.range(), fs, app.scope.vacate(recmem::Part::Ch2));
                    app.ch2_started(fs, logger.nominal_mhz(), logger.begin_cyc());
                } else {
                    app.ch2_stopped();
                }
            }
            None if mine => {
                logger.stop();
                app.ch2_stopped();
            }
            _ => {}
        }
    }
    // Any path that reconfigures the DMM (a host CONFigure, a touch/key
    // FUNC/RANGE change, a BT mode-byte) rewrites the 22-byte HY3131 config
    // and R22 behind the logger's back. Detect that and auto-stop so the
    // host sees STATe?=0 + a SYST:ERR? rather than silently corrupted
    // samples (FR-38 forbids silent loss). Captured data stays readable.
    // The DMM wave view (scope page, source DMM): its stream starts,
    // restarts (a timebase in another rate band, a range step: the row
    // is rewritten between stop and start, so the bus guard never
    // fires for it) and stops here, where the logger lives.
    // A disk job (Save CSV, a screenshot: screenshot.rs, region C) in the
    // Wave view pauses its stream until the job is done: the job runs
    // region C code every pass (~20 us ISR entry stalls each; device
    // d8e249d: Save CSV in the Wave view, max_lat 21.7 us, 15 overruns).
    // The screen is STOPped (Save CSV) or frozen (a shot) meanwhile.
    if app.scope.wave_on() && (logger.wave() || *wave_paused) {
        if logger.active() && screenshot::busy() {
            logger.stop();
            *wave_paused = true;
        } else if *wave_paused && !screenshot::busy() {
            *wave_paused = false;
            if !logger.active() && app.dmm.ad2_scale().is_some() && logger::Logger::mode_ok(true, app.dmm.mode()) {
                csvlog::catalog_warm(); // the job changed the disk: MMEM:CAT? from a cache while streaming
                logger.start_wave(app.dmm.mode(), app.dmm.range(), app.scope.wave_fs(), app.scope.vacate(recmem::Part::Ring));
                app.wave_live();
            }
        }
    } else {
        *wave_paused = false;
    }
    if let Some(r) = app.take_wave_req() {
        if logger.host_active() {
            app.wave_lost(clk, "Data logger running");
        } else {
            // A fresh entry (no stream yet): the full row first, as
            // LOG:STATe ON does (the DMM rail may just have come up, the
            // sentinel may have AD1 / the peak hold running).
            let fresh = !logger.active();
            if logger.active() {
                logger.stop();
            }
            if fresh && r == app::WaveReq::Start {
                app.dmm.start(clk);
            }
            if let app::WaveReq::Range(item) = r {
                app.dmm.set_range(clk, Some(item));
            }
            if let app::WaveReq::Coupling(item) = r {
                app.wave_coupling(clk, item);
            }
            if matches!(r, app::WaveReq::Range(_) | app::WaveReq::Coupling(_)) {
                // The new scale's full repaint before the stream starts
                // again (app_wave.rs `wave_rescale`).
                app.wave_rescale(draw && !screenshot::frozen());
            }
            if r != app::WaveReq::Stop {
                if app.dmm.ad2_scale().is_some() && logger::Logger::mode_ok(true, app.dmm.mode()) {
                    // MMEM:CAT? while the view streams: from the cache
                    // (device c92b605: a scan in one pass at 76800
                    // dropped ~90 ms of the view's ring).
                    csvlog::catalog_warm();
                    logger.start_wave(app.dmm.mode(), app.dmm.range(), app.scope.wave_fs(), app.scope.vacate(recmem::Part::Ring));
                    if hy3131::ad2_rate_mhz(logger.r26()) / 1000 != app.scope.wave_fs() {
                        // The rung was capped (76.8 kS/s with CPU frames,
                        // DBG:AD2:DMA 0, or a forced divider): the record's
                        // time base would be wrong.
                        logger.stop();
                        app.wave_lost(clk, "Wave: rate needs DMA frames");
                    } else {
                        app.wave_live();
                    }
                } else {
                    app.wave_lost(clk, "Wave: no AD2 row here");
                }
            }
        }
        if r == app::WaveReq::Stop {
            // A view change out of the wave view held for the stop.
            app.wave_exit_done(clk);
        }
    }
    // The inrush capture (app_inrush_live.rs): the ring into the
    // capture; its stream starts on the page's arm and stops when the
    // capture is complete, cancelled or the page closed.
    app.inrush_poll();
    if let Some(r) = app.take_inrush_req() {
        if logger.host_active() {
            app.inrush_lost(clk, "Stopped: data logger running");
        } else {
            let fresh = !logger.active();
            if logger.active() {
                logger.stop();
            }
            if r == inrush::Req::Start {
                if fresh {
                    app.dmm.start(clk);
                }
                if app.dmm.ad2_scale().is_some() && logger::Logger::mode_ok(true, app.dmm.mode()) {
                    csvlog::catalog_warm(); // MMEM:CAT? while armed: from the cache
                    logger.start_wave(app.dmm.mode(), app.dmm.range(), inrush::RATE_HZ, app.scope.vacate(recmem::Part::Ring));
                    app.inrush_live(logger.nominal_mhz());
                } else {
                    app.inrush_lost(clk, "Stopped: no AD2 row");
                }
            } else {
                app.inrush_stopped(clk);
            }
        }
    }
    if logger.active() && (app.dmm.mode() != logger.mode() || app.dmm.range() != logger.range()) {
        let wave = logger.wave();
        logger.stop();
        if wave {
            app.wave_lost(clk, "Wave stopped: DMM changed");
            app.inrush_lost(clk, "Stopped: DMM changed");
        } else {
            for s in scpis.iter_mut() {
                s.set_err("Settings conflict");
            }
        }
    }
}
