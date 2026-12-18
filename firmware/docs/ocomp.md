# OCOMP: offset-compensated ohms

Owner request 2026-12-18 (with the Keithley 2001 manual's OCOMP pages): a
thermo-EMF compensation for the ohm function "as serious meters do it".
Code: [src/ocomp.rs](../src/ocomp.rs) (plan and arithmetic, host tests in
meter-test), `Dmm::oc_step` / `set_ocomp` in [src/dmm.rs](../src/dmm.rs),
all in region D (the overlay: OCOMP stays off without it). User side:
Resistor Settings **OCOMP**, SCPI `RES:OCOM ON|OFF`.

## The problem

The stock ohm reading is ratiometric: AD1 converts the jack (OP1O against
COM) with the drop across Rref (FB − RLU) as its reference, so
R = Rref · V(jack) / V(Rref) after the factory gain. A voltage e in series
with Rx (thermocouple junctions of different metals at different
temperatures, a thermocouple in the loop, the input path's offset) adds
e / I: on 600 Ω (I ≈ 0.8 mA) 0.1 mV is 0.13 Ω.

## Why not "source off"

The Keithley measures V with the source on and off and takes the
difference. On the DM40 the clean zero-current reading of the jack is the
DC mV row, but DC V and ohm sit on opposite states of the V/Ω latching
relay (`Dmm::write_config`: `pa` 0 for DC V, 1 for ohm): a relay pulse per
reading is not acceptable (wear, clicks). The ohm row cannot switch its
source off either (`dbgsrc` OP3 taps: the lowest is AGNDP0, ~0.09 V).

## Two source levels

The ohm row stays; only R31 SFUVR (OP3's reference tap) changes between
two conversions:

- A: the row's own tap (VDS15 = 0.90 mA, AGNDP7 for 0.28 mA ON);
- B: AGNDP0 (~0.09 V), a small part of that current.

Both are ordinary ratiometric conversions, calibrated as
R_X = (I_X · Rx + e) / I_X (at e = 0 both give Rx: the device agrees within
0.01 Ω at room temperature). With rho = I_B / I_A:

    R_A = Rx + e / I_A,   R_B = Rx + e / I_B
    Rx  = (R_A − rho · R_B) / (1 − rho)

The firmware forms the effective code (c_A − rho · c_B) / (1 − rho) and
gives it to the normal ohm path (gain, factory offset, OL, autorange, Null,
REL). The input path's own offset counts as part of e and goes too.

### rho

The same input (the row's R24) converted against a fixed reference (R28
PB6 − AGND, 1.25 V) at both taps: v_X = H · (I_X · Rx + e), with the same
input offsets as the ratiometric conversions (only the reference differs).
So v_X / c_X = (H / G) · I_X and

    rho = (v_B / v_A) · (c_A / c_B)

whatever e is, the gains, and whichever node pair the stock row's
ratiometric reference (R28 = 0x00) really is. Measured after the first
pair (whose reading waits for it), then every 8 pairs; while it cannot be
taken (a code under 0.01 % of full scale or clipped: shorted leads with no
series voltage, open leads) it keeps its value, and with none the reading
is the uncompensated one. An error in rho only scales the correction.

The first build (145411d .. d6ba1e3) took rho from the drops across Rref
(FB − RLU against VDDA − AGND, as `DBG:SRC` reads them: 0.038 on 600 Ω).
On the device that over-corrected 4.4 times (below): the drops' ratio is
not the ratio of the currents the ratiometric conversions see. Either the
true ratio is ~0.009 (a leak at the Rref node at the B tap) or the drop
conversions read wrong; *unknown* which. The method check with `DBG:SRC`
did not catch it: its two-level estimate of a *change* of e does not depend
on rho.

### Timing

Each phase switch writes R23 with ENAD1 off, R24 / R28 / R31, then R23
(AD1 restarts) and drops one conversion. A reading is then 4 conversions
(A, B, each after a dropped one), plus 4 every 8 readings: 4 to 5 times the
normal time. Ranges: r0..r3 (60 Ω … 60 kΩ), as the Keithley's lower ranges.
600 kΩ and up are left out: their nodes settle slowly after a step (6 MΩ /
60 MΩ: [hy3131-frontend-2026-10-26.md](hy3131-frontend-2026-10-26.md)),
and 600 MΩ has its own two-phase cycle. Not during the fuse check.

## Device check of the method (2026-12-18, DBG:SRC build 03d1d77)

114.5 Ω in series with a K thermocouple, 600 Ω range, USB. A loop (about
20 s per round, [heat.csv](data/ocomp-2026-12-18/heat.csv)): DC 60 mV
(three readings: e at zero current), the stock RES 600 (three readings),
then `DBG:SRC VDS15,R1K,OP1O` and `DBG:SRC AGNDP0,R1K,OP1O` (two cycles
each: jack V_jA / V_jB, drops d_A / d_B against the 1.25 V reference). The
owner held the junction in his fingers for about 2 minutes, then let go.

e2 = (V_jB − rho · V_jA) / (1 − rho), rho = d_B / d_A: the two-level
estimate of the series voltage plus the absolute path's offset.

| | e (60 mV), µV | stock R, Ω | e2, µV | rho |
|---|---|---|---|---|
| cold (4 rounds) | +19 | 114.63 | +568 | 0.0386 |
| warm (9 rounds) | −714 | 113.50 | −182 | 0.0392 |
| cooled (4 rounds) | −44 | 114.49 | +471 | 0.0391 |

Cold → warm: e moved by −733 µV, e2 by −751 µV (the absolute path's offset,
~550 µV, stays). The stock reading fell by 1.1 Ω (e / I_A at 0.78 mA:
0.94 Ω; the three readings right after the relay switch scatter by ~1 Ω).
e2's scatter per round is ±80 µV (one 50 ms conversion per node in
DBG:SRC). rho on 6 kΩ and 60 kΩ (same resistor): 0.038 and 0.042.

What the method check does not cover (the firmware's device check):
the ratiometric B conversion itself (a 36 mV reference on 600 Ω), its
settling after the tap switch, and whether the factory offset (cal 0x144,
one value for r1..r6: a resistance, not a voltage, *inferred*) should stay.

## Device checks of the firmware

d6ba1e3 (rho from the drops), same set-up, 600 Ω manual, MED, `RES:OCOM`
toggled every 15 s over USB, FETC? means of each block:

| | OCOMP off | OCOMP on |
|---|---|---|
| room temperature | 114.618 .. 114.679 Ω | 114.631 Ω |
| junction in the fingers | 113.76 .. 113.94 Ω | 116.90 .. 117.08 Ω |

Off moved by −0.72 Ω (as expected), on by +2.45 Ω: 4.4 times the
correction needed, the other way. A reading every ~1.7 s with OCOMP (0.46 s
without); the +1 digit after 8 averaged readings (~14 s).

To do with the rho of the fixed-reference conversions:

1. OCOMP off / on at room temperature: the two readings agree.
2. OCOMP on, the junction warmed: the reading stays (the stock one moves
   by ~0.7 Ω) and comes back to the cold value.
3. 6 kΩ and 60 kΩ (manual range), the 0.28 mA ON variant: the same.
4. Open leads, a short, AUTO across 600 Ω / 6 kΩ: OL, ~0 Ω, no hunting.
