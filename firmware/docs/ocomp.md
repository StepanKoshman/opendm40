# OCOMP: offset-compensated ohms

Owner request 2026-12-18 (with the Keithley 2001 manual's OCOMP pages): a
thermo-EMF compensation for the ohm function "as serious meters do it".
Code: [src/ocomp.rs](../src/ocomp.rs) (plan and arithmetic, host tests in
meter-test), `Dmm::oc_step` / `set_ocomp` / `ocomp_diag` in
[src/dmm.rs](../src/dmm.rs). User side: Resistor Settings **OCOMP**, SCPI
`RES:OCOM ON|OFF`, `DBG:OCOMp?` (USB).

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
- B: AGNDP0, about 4 % of that current.

Both are ordinary ratiometric conversions, so with I_A, I_B the two
currents and rho = I_B / I_A:

    R_A = Rx + e / I_A,   R_B = Rx + e / I_B
    Rx  = (R_A − rho · R_B) / (1 − rho)

The firmware forms the effective code (c_A − rho · c_B) / (1 − rho) and
gives it to the normal ohm path (gain, factory offset, OL, autorange, Null,
REL). rho comes from two more conversions with AD1 on FB − RLU against
VDDA − AGND (the `DBG:SRC` drop phase with the wide reference: 2.1 V drops
on 6 k / 60 k fit), one per tap, first and then every 8 pairs (and after
each pair while it is not known: open leads give no drop). An error in rho
only scales the correction e / I_A; with e = 0, R_A = R_B and the result is
R_A whatever rho is. The input path's own offset counts as part of e and
goes too.

Each phase switch writes R23 with ENAD1 off, R24 / R28 / R31, then R23
(AD1 restarts) and drops one conversion. A reading is then 4 conversions
(A, B, each after a dropped one), plus 4 every 8 readings: 4 to 5 times the
normal time. Ranges: r0..r3 (60 Ω … 60 kΩ), as the Keithley's lower ranges.
600 kΩ and up are left out: their nodes settle slowly after a step (6 MΩ /
60 MΩ: [hy3131-frontend-2026-10-26.md](hy3131-frontend-2026-10-26.md)),
and 600 MΩ has its own two-phase cycle. Not during the fuse check.

Noise: with rho ≈ 0.04 the result's noise is about 1.5 × that of one
conversion (R_B is ~25 times noisier, weighted by rho / (1 − rho)).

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

## Device check of the firmware (to do)

1. Same set-up, OCOMP off / on at room temperature: the two readings agree
   (within the noise; a constant difference = the input offset's e / I_A,
   then compare with shorted leads).
2. OCOMP on, the junction warmed: the reading stays (the stock one moves
   by ~1 Ω). `DBG:OCOMp?` shows R_A (the stock value of the pair) and R.
3. 6 kΩ and 60 kΩ (manual range), the 0.28 mA ON variant: the same.
4. Open leads, a short, AUTO across 600 Ω / 6 kΩ: OL, ~0 Ω, no hunting.
