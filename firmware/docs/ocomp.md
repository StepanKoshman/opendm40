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

The ohm row stays; only R31 SFUVR (OP3's reference tap) changes:

- A: the row's own tap (VDS15 = 0.90 mA, AGNDP7 for 0.28 mA ON);
- B: AGNDP0 (~0.09 V), a few % of that current (I_B / I_A = 0.045 on
  600 Ω with 114.6 Ω).

Per reading three conversions (each after a dropped one: AD1 restarts at
every register change and its first result comes out about half;
device, `RES:OCOM? DIAG` of the test builds):

- c_A: the stock ratiometric conversion at A (OP1O − PB3 against FB − RLU,
  R28 = 0x00), the normal reading's code: c_A = K · (Rx + e / I_A) / Rref,
  K = 0.9 · 2²³;
- v_A, v_B: the same input against PB6 − AGND (1.25 V) at A and B:
  v_X = h · (I_X · Rx + e) + z.

Every 8 readings (and before the first one):

- d_B: FB − RLU against PB6 − AGND at B: h · I_B · Rref + z (at A this
  input is out of the input buffers' range: FB ≈ 2.1 V);
- z: PB3 − PB3 against PB6 − AGND, the fixed-reference zero.

With ia = (v_A − z) / c_A = h · I_A · Rref / K and
rho = I_B / I_A = (d_B − z) / (K · ia):

    Rx (as a ratiometric code) = (v_A − v_B) / (ia · (1 − rho))

e and z cancel in v_A − v_B; the result goes through the normal ohm path
(gain, factory offset, OL, autorange, Null, REL). ia comes from the live
reading while |c_A| is above 1 % of full scale, else from the last one
(shorted leads, Rx ≈ 0, where it hardly matters), else there is no
compensation. An error in rho changes Rx by about the same amount
(absolute, 1 % of rho = 0.045 % of Rx): d_B and ia are measured, not
taken from the nominal Rref.

### Why not the ratiometric conversion at B

Builds 145411d .. 1e3bd69 used c_B (the ratiometric conversion at B) with
Rx = (R_A − rho · R_B) / (1 − rho). At room temperature c_B = c_A as it
should, but with a hand on the thermocouple c_B fell from 856 000 to
321 000 codes (−62 %) for a series voltage that moved v_B by −0.56 mV
(−13 %): at B its reference is ~36 mV across Rref from a weak source,
and the mains pickup through the fingers (the normal readings got noisy
too) wrecks it. The fixed-reference conversions reject 50 / 60 Hz (the
OSR windows are whole mains periods) and moved by exactly the
thermo-EMF at both taps. The rho of those builds (first the FB − RLU drop
ratio at both taps, the drop at A clipped; then (v_B / v_A) · (c_A / c_B))
did not matter: c_B itself was wrong. From the codes of that run the
formula above gives 114.58 Ω warm, 114.63 Ω cold (the uncompensated
reading: 113.91 Ω warm).

### Timing

A reading is 6 conversions (A, VA, VB with their dropped ones), plus 4
every 8 readings: ~1.3 s at MED. Ranges: r0..r3 (60 Ω … 60 kΩ), as the
Keithley's lower ranges. 600 kΩ and up are left out: their nodes settle
slowly after a step (6 MΩ / 60 MΩ:
[hy3131-frontend-2026-10-26.md](hy3131-frontend-2026-10-26.md)), and
600 MΩ has its own two-phase cycle. Not during the fuse check.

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

1e3bd69 (`RES:OCOM? DIAG`, codes every ~0.7 s, OCOMP on, the junction in
the fingers from ~55 s to ~150 s): c_A 861 200 → 855 700 (−0.64 %,
e / I_A = −0.73 Ω), v_A 565 343 → 561 886 and v_B 25 278 → 21 911 (both
−0.57 mV), c_B 856 000 → 321 000; rho (v-based) 0.045 → 0.10, the reading
114.64 → 117.1 → 122.0 Ω. After letting go: c_B back to ~847 000 at
v_B 24 991.

859bd39 (the fixed-reference reading), 20 s blocks off / on, the junction
in the fingers from ~85 s: off 114.65 → 113.89 .. 114.05 Ω warm, on
114.85 .. 114.89 Ω cold and 114.86 Ω warm. The thermo-EMF is cancelled;
the +0.2 Ω was z: the first z after enabling came from the early OSR's
conversions (1052 codes, unchopped) and stayed for 8 readings (~19 s; a
block was 20 s). With the z of the steady OSR (34 codes) the same run
read 114.650 .. 114.656 Ω on, 114.65 off. Since then an R22 change
restarts the reading and measures d_B and z again.

8ede470 (z again at each R22 change), same 20 s blocks, the junction in
the fingers from ~159 s (FETC? means; on: the readings from 6.7 s after
enabling):

| | off | on |
|---|---|---|
| room temperature | 114.67 .. 114.70 Ω (sd 0.05 .. 0.08) | 114.651 .. 114.654 Ω (sd 0.001) |
| junction in the fingers | 114.03 .. 114.05 Ω | 114.658 .. 114.666 Ω |

The warm junction moves the ordinary reading by −0.63 Ω and the
compensated one by +0.01 Ω (the thermocouple wires' own resistance rises
with the heat too). The ordinary reading's wander at room temperature
(drafts on the junction) is gone with OCOMP. The first reading after
enabling, ~2 s in, came from the early OSR and was 0.3 .. 1.6 Ω off.
0653aef gave no reading at that OSR, and the display froze grey: `poll_ohm`
moves R22 to the steady OSR only on a reading. Since then the early OSR's
readings are the stock ones (the row as written, no plan; provisional as
after any row write) and OCOMP starts at the steady OSR, its first reading
~7 s after enabling. `RES:OCOM? DIAG` (the codes, 1e3bd69 .. 8ede470) is gone again.

To do:

1. 6 kΩ and 60 kΩ (manual range), the 0.28 mA ON variant: off / on agree,
   a warm junction leaves the OCOMP reading.
2. Open leads, a short, AUTO across 600 Ω / 6 kΩ: OL, ~0 Ω, no hunting.
