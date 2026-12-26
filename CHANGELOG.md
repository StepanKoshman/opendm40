# Changelog

User-facing changes of opendm40 per release. The release workflow
([.github/workflows/release.yml](.github/workflows/release.yml)) uses the
section named after the tag as the release notes; how to cut a release:
[firmware/README.md, Releasing](firmware/README.md#releasing).

## Unreleased

### Added

- **The core sleeps when it has nothing to do** (owner: longer on the
  battery). On the multimeter page the main loop ran empty 66 000 times a
  second; now it sleeps ~90 % of the time and wakes every millisecond or for
  USB. By the chip's datasheet ~18 mA less. Awake as before on the scope
  page, during streams, logs and disk jobs. `DBG:SLEEP ON|OFF`, `DBG:SLEEP?`.
- **`DBG:MUX`** (owner): the scope's gain multiplexer at the two positions
  the stock never uses; `DBG:MUX?` measures them against x20.
- **Fault record and an immediate restart** (owner: more stability). A fault
  of the firmware froze the meter for 16..20 s and left no trace. Now the
  place, the registers and the callers go to the backup SRAM and the meter
  restarts at once, in the same function: "Restarted: fault, see Device
  info", the Device page's first line "Last fault" with two addresses,
  `DBG:FAULT?` with everything; `tools/fault.py` names the functions. The
  third fault in a row waits for the watchdog as before and the multimeter
  starts with its defaults. **A hang** (10 s without a pass of the main loop)
  is recorded the same way by a timer (`src/guard.rs`); the watchdog stays
  behind it. The MPU makes a null pointer and a stack that grew into the
  variables a fault instead of silent damage.
- **OCOMP: offset-compensated ohms** (owner, after the Keithley 2001):
  Resistor Settings > OCOMP (SCPI `RES:OCOM ON|OFF`). On 60 Ω … 60 kΩ each
  reading is taken at two test currents (the selected one and a small part of it),
  so a voltage in series with the resistor (thermo-EMF, the input offset)
  cancels; "OCOMP" after the test current on the multimeter page. A
  reading takes about 6 times as long. Device check of the method: a K
  thermocouple warmed in the hand shifted the ordinary reading by ~1 Ω, the
  two-current estimate of its voltage matched the 60 mV reading.
- **Keep a received firmware file in the version list** (owner: the stock
  firmware on the disk, to go back without a computer). The USB disk's
  install question has **Keep** instead of No (with a valid overlay): the
  file (and its overlay) is renamed into the list (`_FWnnn.BIN` /
  `.OVL`); the 60 s timeout keeps it too. A full list or an equal kept
  version: deleted as before. Versions without an overlay read "stock /
  other", test builds without a number "(no number)".
- **Combined view: hide the right panel with a swipe** (owner), as in the
  scope view: a swipe right on the panel, back with a swipe left from the
  screen's right edge. The meter strip then spans the whole width, its
  reading centred.
- **Scope and combined view: hide the CUR tab** (owner): a drag down from
  it; a swipe up from the measurement bar brings it back.
- **Scope preferences survive a power-off**: the DMM (CH2), generator and
  math / FFT colours, and whether the CUR tab is hidden, are restored after
  restart even when Mode Remember is off.
- **Stable measurement time after the scope's DMM channel**: the core stays
  awake by default because cycle-counter corrections after idle sleep could
  disturb the multimeter timers. `DBG:SLEEP ON` remains available for testing.
- **SCPI `TCOR:NTC?`**: the external NTC's temperature (+9.9E37 without
  one), for Pult's charts.
- **Temperature correction page** (owner): Settings > Multimeter > Temp
  correction opens a page with ON / OFF, the temperature in use, T0 (held:
  T0 = now) and every coefficient (a tap: keypad; a shunt cell held: the
  measured set) — what Pult's TCOR window sets.
- **Scope: statistics of a measurement** (owner): a tap on a measurement
  cell shows Max / Min / Avg of its last n values (MF > Settings n, 2..100)
  in a translucent box.
- **Scope: Phase, Delay, Ratio between CH1 and CH2 or REF** (owner): a 4th
  row in MF > Measure with a B:CH2 / B:REF cell.
- **Scope reference trace (REF)** (owner): hold RUN (or the run badge)
  to stop, take the screen as REF and save the capture (SCOPnnn); MF >
  Display Trace Off / GEN / REF; the gallery shows scope captures and its
  viewer's REF loads one. The RUN key acts on release in the scope.
- **Ohm Null: three cells** (owner): a tap on Null steps 1 → 2 → 3 →
  off, a long press stores the shorted leads' resistance in the active
  cell (off: cell 1). The cells and the active one are kept.
- **External NTC for the temperature correction** (owner): a 10 kΩ NTC
  (B 3950) and a 10 kΩ resistor on the debug header (C - RX - GND),
  detected by itself. While connected the correction and the status bar
  use only the NTC (in every function, no pauses for the chip's sensor);
  without it nothing changes. `DBG:NTC?` shows the raw values.

- **Scope: 66.7 MS/s up to 20 µs/div, to try** (owner): `DBG:ADC:RATE 66`,
  off after a restart. The converter is rated 50 MS/s; the processor keeps
  its 200 MHz. `DBG:ADC:SCAN? 66` with the generator's 50 kHz sine at the
  input counts the wrong samples of every clock timing and puts the best
  one in force.

### Changed

- **Faster on the Cortex-M4** (owner): the few loops that took half of the
  time on the scope page (unpacking, min / max and packing of the 10-bit
  samples, the trigger search, the screen compare, every memory copy and
  clear) are assembler with load / store multiple and the DSP instructions
  (`src/arm.rs`). In the emulator at 200 us/div: 99 frames per second
  instead of 73, the main loop twice as often.
- **A stopped scope capture holds up to 106 000 samples** (owner; 44 032 in
  0.4.31, 65 520 in the stock): 65 520 up to 50 µs/div, 103 000 at 100 µs/div,
  106 000 from 200 µs to 10 ms/div. STOP, Single and `DIGitize` take the
  memory of the CSV recording, CH2 and the data logger while those stand
  idle, and from 25 MS/s down the samples are packed as they come. With CH2
  on 86 000, with Persist DPO / HOT 83 000, while a recording runs 80 000;
  one of those switched on later shortens a stopped capture around its
  trigger point. Running frames: 48 128 samples as the stack's unused
  reserve allows (44 032 before).
- **18 KB of flash free again** (owner: more room), 13.6 KB of it in the
  fast half: a search by trial builds (`tools/size-search.py`) for functions
  the compiler copied into their callers at a loss, fonts by number instead
  of by their stock address. Same speed. Every build now also checks that no
  function loses its return address, a compiler fault met on the way.
- **Persist DPO / HOT twice as fast** (owner: ARM): the phosphor's own loops
  rewritten (a column's samples two at a time, whole numbers instead of
  floats, dark and lit cells skipped in groups, a column's levels worked out
  once before it is painted): 97 frames / s instead of 51 at 100 kHz in the
  emulator, 9 screens of the record each. The brightness no longer grows
  with the frame rate above 50 / s.
- **The inrush page and the decoder's Log need the full update file** (the
  overlay): moved there with other rarely used code, 5 KB of the fast flash
  and 7 KB of the slow one freed for the next changes.
- **Scope: Persist DPO / HOT with finer cells and smooth shades** (owner).
  Cells of 1 column x 2 rows instead of x 8, each a 4-bit logarithmic
  counter (random rounding: unbiased); the hits from the 10-bit samples'
  own positions (1/16 row), a steep edge dimmer than a held level; 60
  shades (was 15) with an anti-aliased edge row. Same memory (27.9 KB of
  the record's tail). DPO's brightness curve: the held trace at full colour
  (Display > Brightness at 100 %), the rare hits still dim (owner: too dim
  even at full Brightness).

Кратко: кнопка Keep в вопросе об установке кладёт файл (например, стоковую
прошивку) в список версий, чтобы установить его потом прямо с прибора.
DPO / HOT: ячейки 1x2 пикселя вместо 1x8, логарифмические счётчики,
субпиксельные попадания из 10-битных отсчётов, 60 оттенков вместо 15.
Сбой прошивки: место записывается, прибор перезапускается сразу (было 20 с
зависания). Inrush и Log декодера теперь требуют полный файл обновления.


### Fixed

- **CH2 (DMM) with CH1 running: no more slow-flash code at each record's
  start** (found by the emulator's stream test): the start of every CH1
  record called a function of the slow flash, which can hold up the stream
  interrupt and disturb a CH2 sample.
- **Six endless waits for the hardware end** (SPI flash, the scope's and the
  generator's DMA stop): after ~5 ms they are a recorded fault with a
  restart, not a frozen meter.
- **Scope statistics no longer slow the trace down** (owner: with a box on
  the trace was drawn visibly, the slower the timebase the worse). Every
  slice of a frame's painting repainted all the boxes, ~17 ms each: 36
  frames/s fell to 29 with one box and to a standstill with four. Now only
  the pixels that change under a box and the text lines that change are
  painted: 36 frames/s with any number of boxes (emulator), also with CH2
  and the DPO display. The phosphor and the persistence show through the
  boxes too; long values (a negative phase) no longer touch the box's frame.
- **Scope statistics with CH1 + CH2, and on several measurements** (owner
  2026-12-19): with CH2 on the box stayed empty (the statistics paused
  during the CH2 stream); now they run. Each measurement cell has its own
  box: a tap on another cell no longer hides the first. The scope record
  is 41 K samples (was 42 K) to pay for the windows.
- **The external NTC's temperature always shows in the status bar** (owner
  2026-12-22): a tap on it (kept over a restart) hid it like the chip
  sensor's. The tap now turns off only the chip sensor's.
- **Empty battery: the meter no longer restarts in a loop** (owner
  2026-12-19, a video: splash, main menu, black, again until the charger
  went in). On battery power it now switches off below 3.30 V (two reads, 4
  s; near empty the reading takes VDDA from the internal reference), does
  not start below 3.30 V, and after a restart that nobody asked for (a power
  reset with the power key up and no charger) starts only above 3.60 V.

## v0.4.30-S2084 (2026-11-29)

### Added

- **Overlay in flash sector 11: +124 KB for rarely used code, without
  touching the vendor bootloader, the FS-loader or the calibration**
  (owner). Sector 11 (0x080E0000..0x080FF000) is free apart from the stock
  app's boot word, and the FS-loader erases it at every install, so
  opendm40 programs it itself: at every start the overlay there is used
  when it belongs to the installed firmware and its CRC holds, else it is
  programmed from `_DM40OVL.BIN` on the SPI disk. The release now has two
  files: `dm40_opendm40_v….bin` (the update file, as before: for the stock
  firmware and the recovery) and **`opendm40_v….bin`** (the same plus the
  overlay: copy it to the meter's USB disk or upload it with `DBG:UPLOAD`;
  opendm40 cuts it into `DM40FW.BIN` and `_DM40OVL.BIN`; the vendor
  FS-loader never takes this name). The gallery is the first part moved
  there (17 KB of region C freed); without the overlay the menu says
  "Needs the full update file". Settings > Device shows the overlay's
  state.

- **Firmware versions on the meter** (owner; Settings > Other > Device info
  > Versions, in the overlay): every install on the meter first keeps the
  running version (update file + overlay, `_FWnnn.BIN` / `_FWnnn.OVL` on
  the SPI disk, at most 8); a kept version is installed with two taps (its
  files renamed to `DM40FW.BIN` / `_DM40OVL.BIN`, then the update loader as
  after the USB disk's Yes) or deleted (hold, tap). No computer needed to go
  back or forward.

Кратко: оверлей в секторе 11 (+124 КБ под редкий код, загрузчики и
калибровка не трогаются); полный файл `opendm40_v….bin`; галерея перенесена
в оверлей; список версий прошивки на приборе (Settings > Device > Versions):
откат и переход между версиями без компьютера.

## v0.4.29-S2084 (2026-11-29)

### Added

- **DMM: correction of the 10 A shunt's self-heating** (owner, measured
  on the device against an EL15 load: at 10 A the reading drops 0.2 % in a
  minute and 0.4 % in 2.5 minutes, at 5 A 0.04 %). A two-part heating
  model (a fast part with I², a slow one that grows steeply above ~6 A)
  corrects DC and AC A on the A jack. It works together with the
  temperature correction (Settings > Multimeter > Temp correction); the
  four coefficients are set from the pult (`TCORrection:SHUNt`, also
  listed by `TCORrection:ALL?`), none by default.

Кратко: поправка на нагрев шунта 10 A током (коэффициенты из пульта,
включается вместе с температурной коррекцией).

## v0.4.28-S2084 (2026-11-29)

### Added

- **DMM: the current through a resistive temperature sensor** (owner:
  PT100, PT1000, the NTCs, NTC user), small under the sensor's name, as
  continuity and diode show their test current (an estimate from the
  range's short-circuit current, as the temperature page's).

### Changed

- **DMM: the status bar temperature turns on / off with a tap** (owner).
  Off: no sensor read and no pause in the readings (unless the temperature
  correction is on). Grey in a function that does not read the sensor.
  The sensor is never read at 30 V or more (or OL), so a hazardous voltage
  is never shown up to 2.5 s late.

- Memory reserve of region C 2.5 KiB (was 3), by the owner's earlier
  decision to give the reserves to these features.

### Fixed

- **DMM: the status bar temperature in Ω** (owner: −90…−100 °C after
  switching to Ω, and the same value kept in the power meter). The ohm
  rows use another reference for the converter; the sensor read now sets
  the thermocouple row's whole converter setup and puts the row's back.

Кратко: температура в строке состояния правильная и в режиме Ω; касание по
ней включает и выключает её; при 30 V и выше датчик не читается. Ток через резистивный датчик температуры
под названием датчика.

## v0.4.27-S2084 (2026-11-28)

### Added

- **DMM: temperature correction** (owner, as for the DP100). DC mV / V
  and Ω readings × (1 − k × 10⁻⁶ × (T − T0)), T the HY3131 internal
  sensor (the cold junction's), read once a minute inside those functions
  (about 2.5 s without a new reading); k per range, measured by the owner
  (DC 6 V: about −45 ppm/°C) and set over SCPI: `TCORrection[:STATe]`,
  `:VOLTage`, `:RESistance`, `:T0`, `:TEMPerature?`, `:ALL?`. Settings >
  Multimeter > **Temp correction** ON / OFF (default OFF; **Accuracy**
  moved to Settings > Display). Settings record v13 (8 words).
- **DMM: the measuring chip's temperature in the status bar** (owner),
  between the range and RUN (RUN moved right for it; an alert in that slot
  covers it). The sensor is read once a minute in DC V / mV / Ω whether
  the correction is on or not.

### Changed

- **Scope: DPO / HOT draw the trace's own shape** (owner: "квадратики,
  лесенка"). A cell is 8 rows with a "lit" bit per row: a thin trace stays
  one pixel thin instead of a 4-row block, and the brightness still
  blends between cells. Same memory.
- **Scope: Display > Decay 0.2s** (owner), between 0.1s and 0.3s.
- **DMM: the buttons show the sub-mode a tap enters** (owner). V / A show
  the coupling they return to (AC, AC+DC, AUTO), continuity / diode and
  Hz / temperature the glyph of the last used one first. The memory itself
  was already there (0.4.0).

### Fixed

- **Scope: DPO / HOT at 0.1s on slow timebases** (owner): the trace did not
  show (the decay ran after the new frame's hits, and a frame interval
  longer than the decay erased them). The old counts decay first now.
- Memory reserves: region B 6 KiB (was 8), region C 3 KiB (was 4), by
  the owner's decision, for the changes above.
- **Scope: the trigger lost the sync with the DMM channel shown** (owner,
  video: 100 Hz at 10 ms/div). With CH2 (or the GEN trace) the software
  trigger is used; a crossing found before its post part was in waited one
  main-loop pass, and a pass longer than the ring's slack (17 ms with the
  phosphor's memory lent) overwrote its pre part: the record restarted,
  the next crossing went the same way, and Auto showed untriggered screens.
  Such a crossing is now dropped and the search goes on in the running
  ring.
- **DMM: MIN / MAX / AVG / σ took the autorange's transitions** (owner, Ω
  AUTO: MIN 0, MAX 36 MΩ with a short on the leads). The first reading
  after a range step or OL (the leads touching or leaving the part, the
  new range's first conversion) stays out of the statistics.
- **Generator: the output stopped after a few seconds** with CH2 (DMM) and
  the GEN trace in the scope (owner, checked with another instrument). The
  DAC's DMA runs at the highest priority through its FIFO, and an output
  stalled by a DMA underrun is restarted.

Кратко: DPO и HOT рисуют форму сигнала по строкам (тонкий луч без квадратиков и
лесенки); затухание 0.2s; исправлено пропадание луча в DPO при 0.1s на медленных
развёртках. Кнопки мультиметра показывают подрежим, в который они переключат
(VAC, Прозвонка, Темп.). Генератор больше не выключается при CH2 и следе GEN. Синхронизация
осциллографа не срывается при включённом канале DMM. MIN / MAX / AVG
мультиметра не ловят переходные показания автодиапазона. Новое:
температурная коррекция DC mV / V и Ω по датчику HY3131 с коэффициентами
из Пульта (SCPI TCOR), включается в Settings > Multimeter > Temp correction. Температура
измерительной микросхемы в строке состояния между диапазоном и RUN.

## v0.4.26-S2084 (2026-11-22)

On v0.4.25-S2084. A release of
[StepanKoshman/opendm40](https://github.com/StepanKoshman/opendm40); not an
official opendm40 release.

### Added

- **Generator: AM and FM** (owner). The box under the preview opens the
  Modulation page: Off / AM / FM, the modulating sine's frequency, AM depth,
  FM deviation; SCPI `SOUR:AM:*`, `SOUR:FM:*`. The table holds one
  modulation period with a whole number of carrier periods (at most 100),
  so the output still runs from DMA alone; the modulation frequency is the
  carrier / a whole number. Kept over a power-off.
- **DMM: 60 nS conductance range** (owner). Ω range page, bottom row
  **60nS**: G = 1/R on the 600 MΩ source and phases, 60.00 nS (16.7 MΩ)
  down to 0.01 nS (100 GΩ). The jacks' leakage only adds to it, so REL on
  open leads takes it off. The unit fonts got an S.

### Changed

- **DMM: a grey trend chart grid** (owner): the chart's frame, grid lines
  and dots in grey instead of the near-white of before, so the trace
  stands out.
- **DMM: the extra digit on DC A, mA and µA** (owner). The averaging that
  gives DC V its sixth digit now runs on current too (MED: 1.6 s in A,
  3.2 s in mA / µA; SLOW: 6.4 s). In 0.4.24 it was switched on but the
  current path dropped the flag, so the digit never showed.
- **DMM: faster autorange** (owner). DC V / mV, DC A and AC V step down
  straight to the range one-at-a-time steps would end on (1 V after 600 V:
  one change instead of two), with the same thresholds. DC V / mV steps up
  the same way; when the converter clips (the value unknown) it goes to the
  top range and picks the right one from there. Ω steps one range at a
  time only for the first conversion after entering Ω (was 2.5 s), then by
  as many ranges as the reading says. AC+DC, AC mV / A and the up steps of
  current are unchanged.
- **Scope: DPO / HOT without steps, and faster drawing** (owner). A pixel
  row's brightness is blended between the two nearest 4-row cells, so a
  slope no longer shows 4-row steps (the record is as long as before); the
  decay goes by cells scattered over the graph, not every 4th column (no
  vertical stripes). Faster drawing (device profile,
  HOT at 200 µs/div): 24.7 -> 43 frames/s. The columns' min / max (and
  Hi-res mean) and the measurements read the record four samples at a
  time (columns 5.1 -> 2.0 ms, measurements 16 -> 9 ms); the graph skips
  the columns with no change and its "nothing changed" test is cheaper;
  the phosphor's decay uses a level table. Display > Decay has **0.1s**
  as well (owner).

### Removed

- **Touch test page** (owner, to free memory): **Settings > Other > Touch
  test** and `DBG:TOUCH:TEST`. The touch log behind it is now only in a
  `dbg-touch` build (`DBG:TOUCH?`).
- **On-screen help** (owner, to free memory): **Settings > Other > Help**
  and its two pages (gestures, side keys). The manual covers them.

Кратко: страница проверки сенсора (Settings > Other > Touch test) и справка
на экране (Settings > Other > Help) удалены, чтобы освободить память. На токе (DC A, mA, µA)
появился шестой разряд, как на вольтметре. Новый диапазон проводимости 60 nS
(страница диапазонов Ω) для сопротивлений до 100 ГОм. В генераторе появились AM и FM
(поле под предпросмотром). Автовыбор диапазона быстрее: DC V / mV, DC A, AC V и Ω
переходят сразу на нужный диапазон, а не по одному. DPO и HOT в осциллографе без ступенек
(яркость смешивается между соседними ячейками) и без вертикальных полос, и кадр строится быстрее; затухание
можно поставить 0.1s.

## v0.4.25-S2084 (2026-11-20)

On v0.4.24-S2084. A release of
[StepanKoshman/opendm40](https://github.com/StepanKoshman/opendm40); not an
official opendm40 release.

### Fixed

- **DMM: DC V / mV with a current in the A jack** (owner). The A-jack
  protection's probe switched the reading's converter off while a current
  flowed in A, so the readout stopped (dimmed) and, since an alert reaches
  the screen and the danger alarm with a reading, A-JACK / A-PROT stayed
  silent unless the alert happened to come before the probe. The converter
  now keeps running next to the probe: the reading goes on and the alarm
  sounds. While the current flows the reading is about 80 ppm off (the
  probe's converter next to it), under the red alert.

- **"No disk" on newer units** (BoyaMicro BY25Q128ES flash, a user's
  report): they come with a FAT12 disk, opendm40 needs the DM40 FAT16 one.
  The first boot converts it in place (fat16conv.rs): the files (LOGO.JPG,
  CONFIG.BIN, ...) are kept, only the boot sector, FATs and root are
  rewritten; screenshots, records and logs then work. DBG:FLASH? reports the
  result.

### Changed

- **Scope: 8-bit digital phosphor** (owner). Persist DPO / HOT count hits
  per cell up to 255 instead of 15, shown on a log scale (15 brightness
  steps in DPO), and fade in time, set by the new **- / +** next to
  **Persist:** (0.3 s, 1 s default, 3 s, 10 s, INF; kept in the settings).
  HOT runs blue .. green .. yellow .. orange .. white, no red (owner). The
  counts take 27 KB of the record memory while DPO / HOT is on: the record
  is 29 K samples then (36 K before; 43 K without the phosphor, as before).

- **Scope: Hi-res for real** (owner). The column mean keeps its fraction
  (a smooth trace when stretched vertically, no code steps), and the level
  measurements (Vmax, Vmin, Vpp, Vtop, Vbas, Vamp, Vrms) come from the
  means of the samples one screen column covers (about 62 from 50 us/div):
  no noise in Vpp. Freq, widths and duty still use every sample; a clipped
  sample still voids Vpp / Vamp.

### Added

- **Scope: frequency counter** (owner). MF > Trigger > **Counter On**: CH1's
  frequency with 6 digits in the top right corner of the graph, 4 values a
  second, from the trigger comparator's edges at the trigger level
  (reciprocal: TIM2 captures the edge times at 5 ns, TIM5 counts them).
  While it is on the edge trigger is the software one. Kept in the
  settings.

### Removed

- **Touch calibration** (owner, to free flash): **Calibrate** on the touch
  test page, its walk and result screens and `DBG:TOUCH:CAL`. The touch
  screen's points are used unchanged again, as in the stock firmware; a
  calibration saved by an earlier build is ignored (its settings words are
  kept, written 0). The touch test page stays.

Кратко: в DC V / mV при токе через клемму A показания больше не замирают,
а сигнализация A-JACK / A-PROT срабатывает. Калибровка сенсорного экрана
удалена, страница проверки сенсора осталась. DPO / HOT: 8-битный счётчик,
логарифмическая яркость, настраиваемое затухание, в HOT вместо красного
белый; запись в этом режиме 29 K точек. Hi-res: гладкая линия с дробным
средним, измерения уровней (Vpp и др.) по усреднённому сигналу без шума. Новый
6-разрядный частотомер (MF > Trigger > Counter) в правом верхнем углу
графика.
На новых приборах с флешкой BY25Q128ES (диск FAT12) первая загрузка
переводит диск в FAT16 с сохранением файлов: больше нет «No disk», работают
скриншоты, записи и логи.

## v0.4.24-S2084 (2026-11-14)

On v0.4.23-S2084. A release of
[StepanKoshman/opendm40](https://github.com/StepanKoshman/opendm40); not an
official opendm40 release.

### Added

- **Scope: Zero cal** (MF > Settings, owner: a 1.5 mV offset on a shorted
  probe, the same in AC and DC). Measures each hardware range's zero in AC
  coupling, so the probe stays connected; the offset PWM then aims that much
  lower and 0 V lands on the factory zero code (AC and DC). Kept over a
  restart and power-off (settings record v12, 73 words: p[70..73]). The
  offset PWM's compare value is now rounded, not truncated.
- **DMM: the extra digit on Ω 600 kΩ .. 60 MΩ** (owner): MED / SLOW
  average them over 16 conversions (6.4 s), as 600 Ω .. 60 kΩ. Ω 60 Ω,
  60 mV and the current ranges go without it (tried on DC A, mA and µA:
  the digit never came, owner).

### Changed

- **Scope: faster frames with the hardware trigger.** A running record
  with the comparator trigger is now only its screen and the trigger search
  window (a short ring of screen + 1.9 K samples) instead of the whole
  43 K buffer: at 50 MS/s a record took ~0.9 ms to fill and was then packed
  whole, every frame. The comparator is armed and the stop awaited within
  the same main-loop pass (up to 250 us), so a fast signal gives a frame per
  pass instead of one per three or more. STOP still takes a full-length
  capture, and Single / DIGitize and Persist DPO / HOT keep the whole buffer.
- **Diode: the resistance on the SHORT / BEEP band is outlined in black**,
  so the orange reads clearly on the green. The band is 1 px taller at the
  top and at the bottom (y 37..64) to fit the outline.

### Fixed

- **Scope: one screen shows one record.** A trace that changes in every
  column (a sine at 100-500 ns/div) is painted in 1.5 ms slices over several
  main-loop passes; a new record was taken between the slices, so the
  screen showed parts of several records and an AM / FM signal looked
  broken where they met (owner, tinySA at 1 and 10 MHz). Now the next record
  is taken only when the last one is fully painted (linear records and the
  comparator ring; the stream, roll and wave view keep polling).

Кратко: калибровка нуля осциллографа (MF > Settings > Zero cal) без
замыкания щупа, сохраняется после выключения. Шестой разряд в Ω от 600 kΩ
до 60 MΩ. Осциллограф: на экране всегда одна запись, без разрывов линии на
AM / FM сигнале; с аппаратным триггером кадры идут чаще (STOP по-прежнему
снимает полную глубину). Сопротивление на зелёной полосе SHORT / BEEP в
режиме диода обведено чёрным контуром.

## v0.4.23-S2084 (2026-11-12)

The release of the test builds 0.4.18 .. 0.4.23 of
[StepanKoshman/opendm40](https://github.com/StepanKoshman/opendm40) (on
v0.4.17-S2084); not an official opendm40 release. Checked on the meter by
the owner (2026-11-12). The per-build details: CHANGELOG.md, v0.4.18 .. v0.4.22.

### New

- **Digital phosphor: MF > Display > Persist DPO / HOT.** CH1 drawn as a
  hit count per graph cell (1 column x 4 rows): bright where the trace runs
  in most frames, dim where it went once in a while. DPO: CH1's colour in
  12 steps; HOT: blue (rare) .. red (always). Up to 16 more triggered
  screens of every record are added (edge trigger on CH1), so a rare event
  shows at once; a trace that is gone fades in about 40 frames.
- **Hi-res: MF > Display > Hi-res.** A screen column shows the mean of its
  samples instead of their min .. max band: less noise, a thin trace. A
  spike shorter than a column is averaged away (switch it off for
  glitches); the measurements and the CSV are not changed by it.
- **Wide graph.** A swipe right on the scope's right panel hides it and the
  10 divisions stretch over the whole screen; a swipe left from the right
  edge brings it back.
- **A 5th automatic measurement**: MF > Measure takes up to 5 items, the
  wide graph's bar shows all 5.

### Changed

- **The scope record:** the full depth (44 032 samples, 65 520 on the slow
  timebases and in roll) everywhere the phosphor is not shown; with Persist
  DPO / HOT 36 864 / 55 688 (the phosphor's counts use the end of the
  record's memory then).
- **Diode:** the resistance stays readable on the green SHORT / BEEP band,
  in orange.
- **Settings > Other > USB disk** (Files live / PC can edit) is kept over a
  restart.

### Notes

- Flash is nearly full: region B has 9 400 B free (8 KiB floor), region C
  4 824 B (4 KiB floor).
- The `acdc-meth` and `memprobe` build variants (developer tools, never in a
  shipped image) are not built by this fork's CI any more.

Кратко: цифровой люминофор (Persist DPO / HOT), Hi-res, широкий график
(свайп по правой панели), 5-е автоматическое измерение, полная глубина
записи без DPO, сопротивление на полосе SHORT в режиме диода, режим USB-диска
сохраняется после перезапуска.

## v0.4.22-S2084 (2026-11-12)

On v0.4.21-S2084. A test build of
[StepanKoshman/opendm40](https://github.com/StepanKoshman/opendm40); not an
official opendm40 release. Not yet run on a real meter.

### Changed

- **The phosphor catches rare events sooner.** A record holds tens of
  screens on the fast timebases, and DPO / HOT added only the shown one.
  Now up to 16 more triggered screens of every record light their cells
  (edge trigger on CH1; not with a pulse / runt trigger or the GEN / DMM
  source), so a glitch that is in one screen of twenty shows at once.
- **The phosphor fades faster.** A trace that is gone took about 240 frames
  to disappear; now about 40 (about a second). The count is linear now: the
  shown frame adds one, every 4th frame a column loses a quarter (the
  columns in four interleaved groups, so the fade is even). A part of the
  trace hit in half of the frames is at half brightness; the rare parts are
  dim and short-lived.
- A cell is repainted only when its colour changes.

Кратко: в фосфор (DPO / HOT) попадают все экраны записи, где сработала
синхронизация (до 16 сверх показанного), поэтому редкие события видны сразу;
исчезнувший след гаснет примерно за 40 кадров вместо 240.

## v0.4.21-S2084 (2026-11-12)

On v0.4.20-S2084. A test build of
[StepanKoshman/opendm40](https://github.com/StepanKoshman/opendm40); not an
official opendm40 release. Not yet run on a real meter.

### Changed

- **The full record depth is back wherever the phosphor is not shown.** The
  DPO test builds (0.4.18 .. 0.4.20) had a 7 K samples shorter record all
  the time. The phosphor's counts now take the end of the record buffer
  only while Persist is DPO or HOT and the phosphor is drawn: with Persist
  OFF / MIN / 1S / INF, in roll, in the wave view and for the decoder's log
  the record is 44 032 samples (65 520 on the slow timebases and in roll)
  as in 0.4.17. With DPO / HOT on it stays 36 864 / 55 688. Switching
  Persist to or from DPO / HOT restarts the acquisition.
- **The USB disk mode is kept over a restart.** Settings > Other > USB disk
  (Files live / PC can edit) came back to Files live at every power-on; the
  meter now starts in the mode it was left in.

Кратко: полная глубина записи осциллографа (44 K, в ROLL и на медленных
развёртках 65 520) возвращена везде, где не показывается DPO; с Persist DPO /
HOT запись по-прежнему 36 K / 55 688. Режим USB-диска (Files live / PC can
edit) сохраняется после перезапуска.

## v0.4.20-S2084 (2026-11-07)

On v0.4.19-S2084. A test build of
[StepanKoshman/opendm40](https://github.com/StepanKoshman/opendm40); not an
official opendm40 release. Not yet run on a real meter.

### Changed

- **Diode: the resistance stays readable under the SHORT / BEEP band.** The
  green beeper band over the aux row hid the diode's resistance reading
  (top right); it is now drawn on the band in its orange, right of the
  SHORT / BEEP text, and follows the reading.

Кратко: в режиме диода сопротивление справа вверху видно оранжевым поверх
зелёной полосы SHORT / BEEP.

## v0.4.19-S2084 (2026-11-07)

On v0.4.18-S2084: the scope's panel hides for a wider graph. A test build
of [StepanKoshman/opendm40](https://github.com/StepanKoshman/opendm40); not
an official opendm40 release. Not yet run on a real meter.

### New

- **Wide graph: swipe the right panel away.** In the scope view a swipe
  right on the channel panel (CH1 / DMM / GEN / FFT; 25 px of travel are
  enough) hides it; the graph's
  10 divisions then stretch over the whole screen (48 px instead of 39 per
  division: some columns are 2 px wide). A swipe left from the screen's
  right edge brings the panel back. The trigger level marker there still
  drags as before. Not kept over a restart; the combined DMM + scope view
  keeps the panel.
- **A 5th automatic measurement.** MF > Measure takes up to 5 items; the
  wide graph's measurement bar shows all 5, the normal bar the first 4.
  Kept over a restart.

Кратко: свайп вправо по правой панели осциллографа скрывает её, и 10
делений растягиваются на весь экран; свайп влево от правого края экрана
возвращает панель. В MF > Measure можно выбрать 5 измерений, в широком
режиме видны все 5.

## v0.4.18-S2084 (2026-11-07)

On v0.4.17-S2084: a digital phosphor for CH1. A test build of
[StepanKoshman/opendm40](https://github.com/StepanKoshman/opendm40); not an
official opendm40 release. Not yet run on a real meter.

### New

- **Digital phosphor: MF > Display > Persist DPO / HOT.** CH1 is drawn as a
  hit count per graph cell (1 column x 4 rows): where the trace runs in most
  frames it is bright, where it went once in a while it is dim, so jitter,
  noise and a rare runt show how often they happen. **DPO**: CH1's colour in
  12 brightness steps; **HOT**: blue (rare) .. red (always). The counts are
  logarithmic and fade by a step every 16 frames (about 0.3 s at 50 frames/s,
  longer on slow timebases), so a change of the signal fades out within some
  seconds. A drag, a pinch, a settings change, roll and STOP show the plain
  trace and start the count over. Kept over a restart.
- **The cost:** the scope record is 7 K samples shorter (36 K instead of
  43 K; on the slow timebases' packed record 55 688 samples instead of
  65 520), which pays for the 14 KB of counts.

Кратко: цифровой люминофор для CH1 (MF > Display > Persist **DPO** — яркость
цвета канала, **HOT** — синий → красный по частоте попаданий). Запись
осциллографа короче на 7 K отсчётов (36 K вместо 43 K).

## v0.4.17-S2084 (2026-11-06)

On v0.4.16-S2084: USB works in a browser on Windows with no driver install. A
build of [StepanKoshman/opendm40](https://github.com/StepanKoshman/opendm40);
not an official opendm40 release. Not yet run on a real meter.

### New

- **USBTMC with no driver on Windows.** The meter now carries MS OS 2.0
  descriptors, so Windows binds WinUSB to the USBTMC interface by itself. WebUSB
  pages, libusb and pyvisa-py open it without Zadig. The USB disk is not touched.
  NI-VISA and Keysight users who want their own driver can still install it.

## v0.4.16-S2084 (2026-11-04)

On v0.4.15-S2084 (the code that ran on the meter): the scope's current unit
and the DMM channel's unit. A build of
[StepanKoshman/opendm40](https://github.com/StepanKoshman/opendm40); not an
official opendm40 release.

### New

- **CH1 type Vol / Cur** (CH1 popup > **Probe** > **Type**, back as in the
  stock). **Cur** shows CH1 in amperes: the V/div, the trigger level badge,
  the measurements (Ip-p, ...), the cursors, the math scale and the CSV
  (`time_s,amperes`). The probe factor then means amperes per volt at the
  input (x10 reads a 100 mV/A clamp). Kept over a restart.
- **CH2 (DMM) unit V / A** (MF > **Display**, beside **On** / **Off**). A tap
  puts the multimeter into that function: V, or AC A (DC-coupled, what CH2
  can stream); AC+DC and AUTO, which CH2 cannot stream, become DC (V) or AC
  (A), and the power meter is left. The trace restarts on the new row at once.
  There are no watts here: the power meter measures P from two inputs one
  after the other, so there is no waveform of P on one input.

### Fixed

- **The T marker at the top** (the trigger position) and **its vertical guide
  line** take the colour of the trigger source (CH1, DMM / CH2, GEN) like the
  level marker, its line and the badge; they were always CH1's colour.

### Кратко по-русски

- **CH1: Type Vol / Cur** (окно CH1 > Probe > Type, как в стоке): в режиме
  **Cur** CH1 показан в амперах (V/div, уровень синхронизации, измерения,
  курсоры, CSV). Множитель щупа тогда означает амперы на вольт на входе.
- **Канал DMM (CH2): единица V / A** (MF > Display рядом с On / Off): касание
  переключает и мультиметр (V или AC A). Ватт нет: ваттметр считает мощность
  по очереди на двух входах, формы сигнала мощности на одном входе нет.
- **Метка T сверху** (положение синхронизации) и **её вертикальная линия**
  теперь цвета источника синхронизации (CH1, DMM, GEN), как метка уровня; были
  всегда цвета CH1.

## v0.4.15-S2084 (2026-11-03)

Replaces v0.4.12-sk1, which froze after being installed on a meter and then
restarted. A build of [StepanKoshman/opendm40](https://github.com/StepanKoshman/opendm40);
not an official opendm40 release.

### Fixed

- **The freeze after installing v0.4.12-sk1, then a restart.** This build is
  the code that ran on the meter before v0.4.12-sk1's last changes (the size
  work called region B audit #11: the linker's merging of identical functions,
  a second outliner pass, the CRC table, functions moved out of line). Those
  changes are taken out; the cause inside them was not found. The features
  are those of v0.4.12-sk1 below, nothing else is new. Region B has the 14.1 KB
  free it had before that work.

### Кратко по-русски

- Заменяет v0.4.12-sk1: после установки она зависала и перезагружалась. Это
  код, который работал на приборе до последних правок v0.4.12-sk1 (работа с
  размером области B убрана, причину зависания в ней не искали). Функции те же,
  что в v0.4.12-sk1 ниже.

## v0.4.12-sk1 (2026-11-03)

**Withdrawn:** this build froze after installing and then restarted the
meter; use v0.4.15-S2084.

A build of [StepanKoshman/opendm40](https://github.com/StepanKoshman/opendm40)
on v0.4.0: the scope's DMM channel (CH2) as a full channel, colours, the ohm
null and fixes. Not an official opendm40 release.

### New

- **Scope: CH2 (DMM) in the measurements and cursors.** MF > Measure has a
  **Source CH1 / CH2** cell: the next measurement picked is of that channel
  (Freq, Vp-p, Vrms, ... on CH2's samples, in its unit), CH1 and CH2 cells
  mixed in the row (CH2's in its colour). With CH2 on, **CUR Y** gives a
  second Y2-1 at CH2's V/div
  ([manual](docs/manual/README.md#measurements),
  [cursors](docs/manual/README.md#cursors)).

  ![CH2 measurements](docs/changelog/v0.4.12-sk1/ch2-measure.png)
- **Scope: trigger source DMM (CH2).** MF > Trigger > Source **CH1 / GEN /
  DMM**: an edge trigger on CH2's samples, the level on CH2's scale and unit;
  dragging CH2 moves the level with it. The badge, the **T** marker and the
  level line take the source's colour. SCPI `TRIGger:SOURce CHANnel2`
  ([manual](docs/manual/README.md#trigger)).

  ![Trigger on the DMM channel](docs/changelog/v0.4.12-sk1/dmm-trigger.png)
- **Scope: CH2's vertical position:** drag its **2** marker; kept over a
  restart.
- **Scope: colours.** MF > Display: a **Color** for CH2 (magenta by default)
  and for the GEN trace (cyan by default); **cyan** added to every channel's
  colours (CH1, MATH, CH2, GEN)
  ([manual](docs/manual/README.md#display-settings)).

  ![CH2 and GEN colours](docs/changelog/v0.4.12-sk1/colours.png)
- **Scope: hide CH1:** tap the **CH1** title again with its popup open (as
  MATH): no trace and no **A** marker, the block dimmed; the trigger on CH1,
  the measurements and MATH keep working. A tap on the dimmed title shows it
  again; kept over a restart ([manual](docs/manual/README.md#the-scope-page)).

  ![CH1 hidden](docs/changelog/v0.4.12-sk1/ch1-off.png)
- **Combined view: the multimeter reading in orange**, as on the multimeter
  page ([manual](docs/manual/README.md#combined-view)).

  ![The combined view's reading](docs/changelog/v0.4.12-sk1/combined.png)
- **Multimeter: ohm null (lead resistance)**, separate from REL: short the
  leads, tap **Null** on the resistance range page; every reading has the
  leads' resistance taken off (**NULL** beside the test current). Kept in the
  settings ([manual](docs/manual/README.md#resistance)).

  ![Ohm null](docs/changelog/v0.4.12-sk1/ohm-null.png)
- **Multimeter: a double tap on the trend chart** switches the row under the
  reading between the bargraph and the history
  ([manual](docs/manual/README.md#the-bargraph-and-the-history-row)). The
  6-digit readings sit a little further right.

  ![Bargraph and history](docs/changelog/v0.4.12-sk1/dmm-row.png)
- **Settings > Alerts > Continuity beep: Always / With volume.** With
  **Always** (the default) the continuity and diode beeper sounds at Key/alert
  volume 0 % too, so 0 % silences only the key beeps
  ([manual](docs/manual/README.md#alerts-tab)).

  ![Settings, Alerts](docs/changelog/v0.4.12-sk1/alerts.png)

### Fixed

- **Scope: the probe factor** (CH1 > Probe) is kept over a restart with
  **Mode Remember** OFF too.
- **Scope: the MF menu** no longer leaves pieces on the right panel when a
  tab changes or the menu closes.
- **Scope: a trigger source on a channel that is off** cannot be picked
  (DMM with CH2 off, GEN with the generator off: a toast says so); turning
  CH2 off puts the trigger back on CH1.

### Inside

- Region B (fast flash) 14.1 -> 17.6 KB free for what comes next, no change
  in function ([region B audit #11](firmware/docs/native-boot.md#region-b-audit-11-2026-11-03-dmm-trigger2)).

### Кратко по-русски

- **Осциллограф, канал DMM (CH2):** автоматические измерения и курсоры по
  CH2, триггер по DMM (MF > Trigger > Source DMM), перемещение луча CH2 по
  вертикали меткой **2**, выбор цвета CH2.
- **Цвета:** цвет луча GEN, голубой (cyan) во всех палитрах каналов;
  значок, метка T и линия уровня триггера в цвете источника; показания
  мультиметра на совмещённом экране оранжевые.
- **CH1 можно скрыть:** повторное касание заголовка **CH1** при открытом
  окне.
- **Мультиметр:** обнуление сопротивления проводов (**Null**, отдельно от
  REL, сохраняется); двойной тап по графику переключает бар-граф / историю;
  6-разрядные показания сдвинуты вправо.
- **Settings > Alerts > Continuity beep:** прозвонка слышна и при громкости
  0 % (**Always**), кнопки при этом молчат.
- **Исправлено:** множитель щупа сохраняется; меню MF не оставляет следов на
  панели; нельзя выбрать для триггера выключенный канал.
- **Внутри:** +3,6 КБ быстрой памяти (B) без изменения функций.

## v0.4.0 (2026-11-02)

### New

- **Scope: a block per channel** on the right panel (CH1, DMM, GEN, MATH),
  each with its V/div and a zoom-in / zoom-out magnifier; a tap on the title
  opens its popup or switches the channel on and off. The graph reaches the
  left edge ([manual](docs/manual/README.md#the-scope-page)).

  ![Before and after: the scope page](docs/changelog/v0.4.0/scope-panel.png)
- **Scope: the multimeter as CH2** (MF > Display > CH2 (DMM)), drawn over
  CH1 on the same time axis in V, mV and AC A; the multimeter reading,
  alerts and Bluetooth pause meanwhile
  ([manual](docs/manual/README.md#display-settings)).
- **Scope: the generator as a channel:** a **GEN trace** on its own V/div,
  and **Source GEN** in MF > Trigger, which triggers on the generator with no
  wire ([manual](docs/manual/README.md#trigger)). SCPI `TRIGger:SOURce`,
  `GENerator:DISPlay`, `GENerator:SCALe`.

  ![All four channels: CH1, DMM, GEN and ABS math](docs/changelog/v0.4.0/channels.png)
- **Protocol decoder:** UART (RS-232, RS-485, with Modbus RTU frames found by
  their CRC) and DALI, drawn under the trace, also in the Wave view; **Mode
  Log** lists every frame of a running stream. Scope MF > Decode; SCPI
  `DECode` ([manual](docs/manual/README.md#protocol-decoder)).

  ![The decoder band: UART and Modbus RTU](docs/changelog/v0.4.0/decoder.png)

  ![Mode Log and a frame's waveform](docs/changelog/v0.4.0/decode-log.png)
- **Scope: 5 and 2 mV/div**, a digital zoom of 10 mV/div: the same
  resolution, drawn larger. SCPI `CHAN1:SCAL 0.005` / `0.002`.

  ![2 mV/div](docs/changelog/v0.4.0/mv-div.png)
- **Scope: a longer capture** for the stopped zoom / pan, Save CSV and
  `WAV:DATA?`: 65 520 samples from 100 ms/div, 44 032 at the faster
  timebases (was 26 624); in roll, up to 262 144 samples, compressed as they
  come in ([manual](docs/manual/README.md#stop-zoom-and-pan)).
- **Wave button on the multimeter page:** in V and A, a **Wave** chip in the
  trend chart opens the
  [Wave view](docs/manual/README.md#wave-view-the-scope-on-the-multimeter-inputs).
- **σ in the MIN/MAX/AVG column:** the standard deviation since the
  statistics started; SCPI `CALCulate:AVERage:SDEViation?`.

  ![The Wave chip and the σ row](docs/changelog/v0.4.0/wave-sigma.png)
- **600 MΩ range, experimental:** on the range page or SCPI
  `RES:RANG 600E6`, never in AUTO; leave the leads open once to learn the
  meter's own leakage ([manual](docs/manual/README.md#resistance)).

  ![The 600 MΩ range page and reading](docs/changelog/v0.4.0/ohm-600m.png)
- **Continuity and diode: a green SHORT band** and green digits while the
  beeper sounds, also at volume 0 %; **BEEP** for a diode
  ([manual](docs/manual/README.md#continuity)). Continuity shows its test
  current, **I -0.26 mA**.

  ![Continuity before and with a short](docs/changelog/v0.4.0/cont-short.png)
- **Each function button remembers its sub-mode** (V and A coupling, diode /
  continuity, Hz / °C, Ω test current), also after a power-off
  ([manual](docs/manual/README.md#choose-a-function)).
- **Mode Remember** (Settings > Power, default OFF as on the stock): after a
  power-off the multimeter and the scope start as you left them. SCPI
  `MEMory:STATe:RECall:AUTO`.
- **Record On change:** a row when the reading moves 0.1 / 1 / 5 % of the
  range, on OL / HI / LO, and at least once a minute. SCPI
  `LOG:CSV:INTerval CHANge`, `LOG:CSV:CHANge`.
- **Trend chart:** two slower timebases, 1.28 and 2.56 s/div.
- **Device page:** the factory serial number.
- **Russian README and user manual:** [README.ru.md](README.ru.md),
  [docs/manual/README.ru.md](docs/manual/README.ru.md).

### Changed

- **Extra digit at full size:** the reading starts further left, so the
  other digits stay put when it comes or goes
  ([manual](docs/manual/README.md#counts-rate-and-the-extra-digit)).

  ![Before and after: the extra digit](docs/changelog/v0.4.0/extra-digit.png)
- **Scope drag as on a Rigol DHO800/900:** drag a marker to move it (large
  grab zones); elsewhere, sideways moves the trigger position, up / down the
  selected item. The **Drag** setting is gone; cursors move by their markers
  ([manual](docs/manual/README.md#moving-things-with-a-finger)).

  ![Drag zones on the scope page](docs/changelog/v0.4.0/drag.png)
- **Scope:** the TRIG button, the V/div badge and MCX | DMM are gone: the
  trigger badge and MF > Trigger open the trigger settings, the CH1 title
  shows the probe and AC coupling, a long press on the DMM title opens the
  Wave view.
- **Settings in tabs** (Display, Alerts, Power, Multimeter, Scope, Other),
  taller rows; only the value side of a row reacts to a tap
  ([manual](docs/manual/README.md#settings)).

  ![Before and after: Settings](docs/changelog/v0.4.0/settings.png)
- **Record button on the range pages:** MF, then **Record** (red while
  recording); **Hold/Limits** is now **Limits**
  ([manual](docs/manual/README.md#the-record-page)).

  ![Before and after: the current range page](docs/changelog/v0.4.0/record-button.png)
- **Long press on the A button** opens the
  [inrush page](docs/manual/README.md#inrush-current); the power meter's
  wiring picture stays under **MF > Wiring**.
- **Auto power-off on battery only:** on USB power the meter stays on; after
  the unplug the **Shutdown** time starts afresh
  ([manual](docs/manual/README.md#power-battery-and-sleep)).
- **Texts as on the stock firmware:** lowercase k (kΩ, kHz, kW), **6mA**,
  ℃ / ℉ symbols, several renamed titles and rows
  ([#136](https://github.com/opendm40/opendm40/issues/136)); **Overflow**
  next to the big `0L` (was Overload)
  ([manual](docs/manual/README.md#overflow)).
- **Smoother drawing:** pages, popups and functions draw over the old screen
  top to bottom in one pass; a pressed button shows in one pass; an MF tab
  redraws only the menu.
- On-screen help: two pages (gestures, side keys).
- **Update loader:** it no longer opens by itself after repeated hangs (a
  hang restarts the meter); opened by hand, it lets the installed firmware
  start again after a power cycle
  ([how to reach it](docs/manual/README.md#reach-the-update-loader)).
- **Test builds of pull requests:** each pull request gets a comment with
  its update file (version `0.4.0-pr<N>.<commit>`)
  ([manual](docs/manual/README.md#install)).
- Debug commands (`DBG:TOUCH?`, `DBG:PROF?`, `DBG:ACDC:TRACE`, `DBG:HYSPI`,
  `DBG:ACDC?`, `DBG:DIAG?`, `DBG:OHM6`, `DBG:SENTinel?`, `DBG:SRC`) are only
  in builds with their features
  ([SCPI reference](docs/manual/scpi-reference.md#debug-commands)).

### Fixed

- A firmware update keeps the multimeter function and the scope settings;
  they went back to the defaults.
- **Device page:** the bootloader and hardware versions were swapped.
- Capacitance AUTO: a small capacitor after a large one (600 µF and up) gets
  its own range again; open leads or a short after it no longer leave
  **0L mF** / **0.0 mF**.
- Capacitance: 6 mF and up read in µF (4700 µF, not 4.700 mF).
- Capacitance ranges: MF chooses 60 nF .. 60 000 µF or AUTO, the AUTO key
  steps them as in V / A / Ω; 6 nF and 60 nF are one range.
- Capacitance 1 .. 47 mF: the first value in about 1.5 to 5 s (was 9 to
  20 s; 47 mF did not settle); AUTO starts on the last value's range; grey
  until the slope settles; another capacitor on 6 / 60 mF ranges again.
- Capacitance 600 µF and up: a value every 0.25 s, grey until the ramp has
  run both ways; grey **Discharging... 0.85 V** while discharging, about
  twice as fast.
- Capacitance: the bargraph spans the range, not ten times it.
- Multimeter: a value that rounds to zero has no minus sign ("-0.0000").
- Multimeter A-jack detection: A-JACK also in AC mV, Hz, DC V, DC mV and
  for a current from COM into the A jack, LIVE? in Ω; a signal above the AC
  bandwidth on V-COM no longer raises A-JACK / A-PROT or "DC?" with the A
  jack empty ([manual](docs/manual/README.md#what-cannot-be-detected)).
- Key/alert volume 0 % also silences the continuity and diode beeper
  ([manual](docs/manual/README.md#alerts-tab)).
- Trend chart: keeps its points on REL on / off; a range change to another
  unit that reads OL starts it over in the new unit.
- Bargraph scale: the unit spelled as the reading (600 KΩ, not 600 kOhm).
- Temperature page: the cold junction line follows the readings and offset.
- Power meter: **Vb 0.000** not in the warning colour with open leads; PF
  "--" with no current in AC+DC (SCPI `+9.91E37`); no MAX / AVG / REL / MIN
  column while "I ranging..."; the combined view shows **POWER** and dashes
  meanwhile.
- Inrush: the auto power-off no longer switches the meter off while armed
  ([#144](https://github.com/opendm40/opendm40/issues/144)); Trigger - / +
  step the right way from a threshold set over SCPI.
- **Limits:** a huge limit set over SCPI no longer restarts the meter; MENU
  and Back return to the range page it was opened from.
- A function change over USB / Bluetooth closes the wiring, "Reset energy?"
  and fuse check dialogs.
- Settings: **Backlight** - / + keep to the 10, 15, 25 ... 95, 100 % steps
  ([#91](https://github.com/opendm40/opendm40/issues/91)).
- Generator: the square wave's preview follows the duty cycle
  ([#81](https://github.com/opendm40/opendm40/issues/81)).
- **Scope STOP** ends on one more complete capture with the trigger at the
  trigger position, as **Single**: no untriggered part, seam or empty record
  at fast timebases, and CH2 drawn to the right edge. It takes up to the
  screen's time + 1 s; over SCPI wait for `TRIG:STAT?` = `STOP`
  ([manual](docs/manual/README.md#stop-zoom-and-pan)).
- Scope, stopped: zoom stops at **Max zoom** (16 samples across); a pan,
  zoom or V/div change during a screenshot hold is drawn after it; a zoom or
  ended Single right after a screenshot no longer keeps the old trace; a
  drag back from either end of the record moves at once.
- Scope Save CSV while stopped: the header gives the record's timebase,
  V/div, coupling and trigger, not the shown ones.
- Scope: a setting changed over SCPI shows at once beside an open popup
  ([#82](https://github.com/opendm40/opendm40/issues/82)).
- Scope: Duty, Wid, Vtop, Vbas and Vamp are right on triangle and ramp
  signals; in roll the measurements show -- until there is data.
- Scope: the V/div label is right with x2, x5 and other non-decade probes.
- Scope: text stays readable in every channel colour.
- Scope CH2 (DMM): no wrong segment across a gap in the multimeter's stream.
- **Status bar:** charging shown (green battery, blinking top bar), a USB
  symbol, and on the scope page the **Bluetooth symbol**
  ([#167](https://github.com/opendm40/opendm40/issues/167),
  [manual](docs/manual/README.md#the-status-bar)).
- Recording: a blinking red dot and **REC** in the status bar, a red dot and
  **DMM** on the scope page ([#101](https://github.com/opendm40/opendm40/issues/101)).
- **Gallery:** the running recording reads **Recording**, and **Delete**
  says **Stop the recording**.
- **Bluetooth SCPI:** a host that disconnects mid-query no longer leaves its
  reply for the next host; pipelined `WAV:DATA?` / `LOG:DATA?` keep the last
  reply; lost input is reported (-363).
- **USB SCPI:** long replies (`MMEM:DATA?`) go out at full speed while the
  scope page draws.
- SCPI: `TRIGger:LEVel` keeps the level as given (0.1 V became 0.113 V).
- SCPI: `WAVeform:DATA?` BYTE is no longer 1.5 codes low on average.
- SCPI: `SCOPe:MEASure:...?` with no value answers `+9.91E37`.
- SCPI: `ACQ:SRAT?` of a stopped, zoomed scope gives the record's rate
  ([#158](https://github.com/opendm40/opendm40/issues/158)).
- SCPI: out-of-range numbers queue `-222 Data out of range` (`SYST:BEEP:VOL`,
  `SYST:ALER:ENAB`, `LOG:OSR`, `LOG:DUR`, `LOG:SRAT`, `LOG:CSV:INT` / `DUR`,
  `INRush:THReshold`, `POWer:PHASe`); `LOG:SOUR` takes any case;
  `MMEM:DATA?` with no name queues `-109`.
- `DBG:PING?`: the keepalive reads `4294967295` after boot
  ([#97](https://github.com/opendm40/opendm40/issues/97)).

## v0.3.0 (2026-10-27)

### New

- **Accuracy of the reading** under the unit, from the DM40 manual for your
  model; digits finer than it are grey. Settings > More > More > Accuracy
  ([manual](docs/manual/README.md#accuracy)).

  ![Before and after: the accuracy label and the grey digits](docs/changelog/v0.3.0/accuracy.png)

- **60 Ω range** with milliohm digits, on the range page and in AUTO
  ([manual](docs/manual/README.md#resistance)).

  ![Before and after: the resistance range page](docs/changelog/v0.3.0/ohm-60.png)

- **Negative ohm** (Settings > More > More): shorted leads read below zero
  instead of 0.000. SCPI `RESistance:NEGative`.

  ![Shorted leads with Negative ohm ON](docs/changelog/v0.3.0/negative-ohm.png)

- **Scope:** the timebase list shows each entry's sample rate
  ([manual](docs/manual/README.md#timebase)).

  ![Before and after: the timebase list](docs/changelog/v0.3.0/tb-list.png)

- **Start-up:** a splash with the version and a progress bar; the meter page
  comes up in about 0.7 s instead of 4 s.

  ![The start-up splash](docs/changelog/v0.3.0/splash.png)

### Fixed

- **Scope did not turn on** (a flat trace at the bottom) after power-on with
  Analog power set to Both always or a start page other than Multimeter: the
  analog supply was switched wrongly. Switching to Auto or opening the scope
  then could turn the meter off.
- **Frequency:** 2 Hz and 5 Hz gave no reading; it now reads down to 0.5 Hz,
  with one more (small) digit where the counter allows it
  ([manual](docs/manual/README.md#frequency-and-duty-cycle)).

  ![Before and after: the frequency reading](docs/changelog/v0.3.0/hz.png)

- **Generator:** after OFF and ON the sine, triangle and ramp stayed flat
  until a restart.
- **Continuity / diode:** touching the probes together no longer shows
  A-JACK.
- **Scope:** closing a popup is about 4x faster; the tap's beep is short
  again.
- **AC V:** the first readings after a range step on a signal with a DC part
  read high; they are grey until settled.
- A calibration record with a bad CRC is ignored, as the stock firmware does.
- Holding AUTO shows AUTO at once, not the last manual reading.
- The rate chip and the message after a tap on the reading show the new rate
  at once.

### Changed

- No logo in the status and title bars.

## v0.2.0 (2026-10-25)

### New

- Touch calibration: **Calibrate** on the touch test page (Settings > More
  > More > Touch test) fits a correction to taps on its nine targets,
  shows the remaining error and applies it on Save; kept in the settings.
  Without one the touch points are used unchanged, as the stock does
  (`DBG:TOUCH:CAL`; removed in v0.4.25-S2084).
- Multimeter: a 60 mV range (on the range page, and first in the mV AUTO).
- Ohm and diode: the test current is shown next to the reading, from
  currents measured on the meter (e.g. 0.756 mA for the diode test).
- "Overload" is shown next to `0L`.
- Scope touch: the trigger-level marker sits on the graph's right edge and
  moves the trigger point; a press near a marker grabs the nearest one; a
  drag stays on one item and one axis; pinch modes with one step per 1.25x.
- Power meter: the wiring dialog draws the meter's jacks (VΩ / COM / A) and
  the current path through the meter.
- SCPI: IEEE 488.2 suffix multipliers, an error queue with codes
  (`SYSTem:ERRor?`), no reply to a query in a message with a bad set value;
  `LOG:FORMat ROWS|PACKed|DLG` for compact `LOG:DATA?` replies
  ([SCPI reference](docs/manual/scpi-reference.md)).
- The settings are kept in `_SETTING.BIN` on the internal disk.
- The version comes from one place, `firmware/Cargo.toml`: `*IDN?`,
  Settings > Device, the USB disk texts, the CSV headers and the install
  file `dm40_opendm40_v<version>.bin` show the same string.
- Settings > More > More > Touch test: a page that shows every touch the
  controller reports, the points after the debounce and the touch keys,
  against crosshair targets, to check the touch calibration (removed in
  0.4.26).

### Changed

- USB ID `1209:D040` (opendm40's own PID under the pid.codes VID) instead
  of the pid.codes test ID `1209:0001`; udev rules and VISA resource
  strings change accordingly. The host tools accept both.
- Multimeter rate (DC V, mV, A and Ω): every rate now rejects 50 Hz and
  60 Hz hum. FAST: 10 readings/s (Ω 5/s); in DC V / mV / A the converter
  runs without its chopper and the meter measures its offset itself (2 s
  after a change, then every 30 s; two readings skipped each time). MED: 5
  readings/s (Ω 2.5/s as before), the extra digit after 1.6 s. SLOW: 2.5
  readings/s. Before,
  FAST and MED ran a 50 ms conversion that did not reject 50 Hz
  ([manual](docs/manual/README.md#rate-fast-med-slow)).

- Resistance: the 60 Ω range is removed (the range page, the AUTO key cycle;
  `RES:RANG 60` and `RES:RANG MIN` select 600 Ω). It read about 2.7 % low
  against the 600 Ω range for a reason not known, and its entry in the
  calibration record is not a calibration. The lowest range is 600 Ω, as on
  the stock firmware.
- Multimeter AUTO key (voltage, current, resistance): a short press fixes
  the present range, then steps to the next higher range, wrapping from the
  highest to the lowest; held 1 s it returns to the default autorange
  (AUTO+ on volts). It still clears HOLD and REL; AutoHold stays on.
- Multimeter: with a fixed range the status bar shows the range (e.g.
  **6V**, **600mV**, **6000uA**, **6KΩ**) instead of **MANU**, as the stock
  firmware does; the meter strip's badge too.
- A power-off starts a new measurement: DC V, and the measurement settings
  (ranges, AutoHold, limits, rate, the scope's acquisition and trigger, the
  power meter, the Record page) at their defaults; the preferences are kept.
  A reset or a firmware update continues the measurement.
- The version is shown with three parts (`0.1.0`, `dm40_opendm40_v0.1.0.bin`,
  tag `v0.1.0`).
- The firmware is named opendm40 everywhere (device strings, image name).
- The "Leads in A jack? Move to V" reminder is removed.
- AUTO+ chosen on a mV range leaves mV at once for the 6 V range; AC mV steps
  up on a clipped input.
- Auto power-off: USB disk reads and writes count as host activity; the
  screen dims on input only.
- Wave view: the timebase starts at 1 ms/div. Scope: CH1 Type is removed.
- Wave view: V/div steps with one full-scale step per range (± the range on
  the 8 divisions: 1.5 V/div on 6 V, 15 V/div on 60 V, 2.5 A/div on 10 A)
  and 1-2-5 steps between that only rescale the screen; the range changes
  only where a step needs it. The pinch and AUTO work in the Wave view; 60 mV
  is in its list.

### Fixed

- Touch: a read of the touch controller while its INT line is still low
  returned the cleared buffer (status 0xAB), which was taken for a press of
  the MENU key between the real frames; taps were lost and keys mixed up.
  Such a read is now "no new data", as the stock reads only on INT edges.
- Side keys: a key pressed right after another one (within ~40 ms of its
  release, or with the release report lost) acted as the earlier key, and
  RUN's release was then never seen, so AutoHold turned on by itself 1 s
  later (AUTO after RUN gave HOLD and A-HOLD). Each key now reports its own
  release and press.
- Bluetooth: the module's start-up banner and its own text no longer reach
  the SCPI parser as commands; a host's first command right after the
  module starts is answered.
- No false A-JACK warning from a voltage on V-COM in ohm, continuity, AC mV
  and AC+DC mV (also after the source is switched off with the input left
  open), nor from a source on V-COM in resistance.
- RES AUTO: no endless range hunt; `FETCh?` answers `+9.91E37` right after an
  autorange step.
- SCPI numbers: `nr3` and powers of ten print exact values
  (`VOLT:RES?` gives `+9.999999E-06`).
- `MMEM`: a directory prefix must be the file's own directory; a host's
  `MMEM:DATA?` no longer stalls the Wave view's stream.
- First readings after a function change: every entry is checked; AC A too.
  AC V / mV: the first reading after the entry no longer comes from a
  conversion that began before the AC input was there (DC V -> AC V read
  1/√2 of a square), nor 0 or 1 % low after an autorange step.
- Inrush page: the zero is measured at the arm ("Armed: 0.069 A now" with
  nothing in A; the idle and the results were 0.07 A off).
- Logger: one 76.8 kS/s nominal rate; no hole in the panel at the 76.8 kS/s
  start.
- The 6 M ohm test-current label is cleared on 60 M.
- Scope: the trigger-level marker follows a drag more closely (each step
  repaints its guide line as whole rows, the marker before the trigger
  badge).
- AUTO from a manual range (the AUTO key, the range page, SCPI
  `<f>:RANG:AUTO ON` / `CONF:<f>`): the status bar shows AUTO at once and the
  readout dimmed dashes until AUTO's first reading, as after a function
  change. Before, the manual range's last value stayed with MANU until then
  (RES: through the whole autorange). Where AUTO stays on the manual range,
  the dashes now show until the next conversion.
- `DBG:SENT?` fields 14 / 15 (jack check verdict, OP1O peak): -1 / 0 after a
  range or function change and once the hit run is over (they kept the last
  verdict; after a source on V-COM goes off field 14 now goes to -1, not 1).
  `DBG:READout?` has a fifth field, the status bar's AUTO / AUTO+ / MANU.

### Docs

- A user manual in one file with a picture in every section
  ([docs/manual/README.md](docs/manual/README.md)); the root README is the
  front page with install, backup and recovery ([README.md](README.md)).
- Measured ohm test currents and the HY3131 node behaviour
  ([hw/README.md](hw/README.md)); copying `DEBUG/SPIFLASH.BIN` on Linux.
- Finished logs and investigations moved to [docs/history/](docs/history).

### Tools

- [`firmware/tools/reload.sh`](firmware/tools/reload.sh): the first upload no
  longer fails on an earlier client's error.
- [`firmware/tools/dm40scpi.py`](firmware/tools/dm40scpi.py) `log --format
  rows|packed|dlg`; [`firmware/tools/srcmap.py`](firmware/tools/srcmap.py)
  sweeps the `DBG:SRC` taps into a CSV;
  [`firmware/tools/linkcheck.py`](firmware/tools/linkcheck.py) checks the
  Markdown links.
- CI and releases on GitHub Actions ([.github/workflows/](.github/workflows)).
- `DBG:GENUINE?` (the stock genuine-device check, debug only) and
  `dm40dbg.py genuine` are removed.

## v0.1-pre1 (2026-10-24)

First pre-release ([release page](https://github.com/opendm40/opendm40/releases/tag/v0.1-pre1)),
published by hand. Its `*IDN?` and Device page show `0.0.1` (the crate
version then). The version scheme of
[Releasing](firmware/README.md#releasing) starts with the next release.
