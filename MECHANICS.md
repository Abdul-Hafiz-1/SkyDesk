# SkyDesk mechanics

Free, local Windows rebuild of the original Skydive composer: a small undecorated desktop window
with a text composer, a round voice control, a working pill, and a Task notes panel. This file
records the constants, formulas and rules the rebuild follows, where each was measured, and what
is only an approximation.

## 1. Evidence base

| Source | What it gives | Evidence |
| --- | --- | --- |
| `Skydive.exe` (original target) SHA-256 `ae9a71ecf03d566d75a8ce669bdfc64d022bd7e1bd4465c065773ef5c21f9aa1`, image base `0x140000000`, x86-64 PE GUI, 28,447 stripped Swift functions | PILL table, settings keys, feature switches, URL strings | `ev_e45e717d1011e25a70292378ca1777b54ddc7e3cafebe2a900a9938aeb6113e9` (triage), `ev_b1bc569202d88aa9cdb82e77b05a612f1b6ba7820ce3be054ba2ca08c5f73ec2` (overview) |
| `PILL_*` replacement table at `0x140c11930` (8 entries, 24 bytes each: 16-byte Swift string key + 8-byte f64), read through pseudocode at the table's initialiser | Pill metrics | `ev_b9e44e81e1cfbecc8d41c9f75ea3275a974400f912401c0a9d38a15b46c70c3f` (pseudocode), `ev_fd7ae236144fed8e990b9938c76c738f5591cabb9670cb1b5b97ac3255eaa5f8` (raw bytes at `0x140c119a8`) |
| Settings key literals at `0x140a86230`–`0x140a86356` (Swift string-literal header 0x20 bytes before its characters) and reader `FUN_1400f9260` (`0x1400f9260`–`0x1400f9756`) | UserDefaults key names, 0x1d1-byte settings struct, absent-key behaviour | `ev_6183df9dbbff1e88908a6d4d4551c8b0d315f0f4125a2f1077fa08b1ec43e9f9` (bytes), `ev_4f7a402177835960f1086226073bec976f0cd5ba4a1277d3b82178167166aae6` (pseudocode) |
| Cursor speed table `0x140b1dc90`, description formatter `FUN_1407fb560`, move state machine `FUN_14076e2d0`, immediate-rate helper `FUN_14076e0d0`, rounding helper `FUN_1407f36a0`, alternate smoothstep `FUN_1407fafb0` | Three cursor presets, logarithmic distance calibration, duration formula, easing curves | `ev_9f35b0898a4c7ac7743e6fcbd289e3e6a293da0a8283d7b22c7ee1ad0dae9cec` (feature code / strings); constants decoded from the PE image |
| Model-speed fallback `FUN_14034f780`, `FUN_1400f5a50` (`ev_cd72fab727f4f99e426dcb64b29a57fdcb9c1593acc4470f5a445f9cc665dfc4`), `FUN_1400f5d40`, `FUN_1400f5be0` (`ev_23bea55c54fa088f77842b4a74168d04730a2c6f574d9381bf2d4ad66f0b311d`) | Default model speed `"fast"` | Pseudocode + local cached plist `com.openai.skydive.windows.plist` |
| Reasoning key table `0x140a97048` (9 keys) and discriminator table `0x140a97090`; selector `FUN_1402c9110` | Nine reasoning option keys | Pseudocode + raw table bytes |
| Recording config builder `FUN_1400f61a0` (`ev_6d54678ece24118db96684c3f7005bcfc466c1d56018f6f330b591285eea207d`), normaliser `FUN_1405f1f00` (`ev_c273d21b3a4b44a926daae49e8d6ae33534491f6c6c24bfc07abdf8a09f0ada1`), recording UI `FUN_1402c9c80` | Recording folder fallback `Videos`, duration/gain normalisers, UI strings | Pseudocode + decoded double constants |
| Escape hint builder `FUN_140343730`, notice text `FUN_14033e0c0`, Swift enum `EscapeTransition` (`0x140ac4190`, cases `DoubleEscape` `0x140ac41c0`, `Press` `0x140ac4218`), keyboard hook `FUN_1406aa520`/`FUN_1406aaac0`/`FUN_1406acc60` | Double-tap-Esc wording and partial detector structure | Pseudocode + `.rdata`/reflection blobs |
| `Skydive.xaml`, `ComposerMaterial.xaml`, `TaskPill.xaml`, `TaskWorkingTitle.xaml`, `TaskNotes.xaml`, `Welcome.xaml`, `Feedback.xaml` in the original `resources\skydive` folder; WAV assets `startUpdated.wav`, `endUpdated.wav` | Layout, colours, gradients, strings, animations, original cue files | Read directly from the installed package (read-only) |
| Extracted strings of `Skydive.exe` / `SkydiveRTC.dll` | Menu labels, help strings, backend URLs, launch-option keys | `https+skydive-v1://chatgpt.com/realtime/sd`, `https://chatgpt.com/backend-api/wham/usage`; `String"Reasoning"` search `ev_1f518e6be44f7f75928b517945e0db6706750d799372e2e2999a471e05ca0587` |

Searches that came up empty are recorded too: feature-flag search
`ev_4024edc9443bbca7f9dd67f822d178ecd3081c8ce3763568f749b0ae09aad064`, double-tap-Esc string
search `ev_2d0a84646fdd9d4355804f912ef2d52bb690d3b7483014d0b76a94cba19aa5e7`, and label searches
for reasoning captions ("Extra low" `ev_a93e0ada3df0fbf558656605f8abf60950a21d2a2f143e0aeca9b0641d2bc38e`,
"Minimal" `ev_62818595d734262a465f48f05a2ceb20fa74b36322dd6bb8f8a7a91ab822c125`, "2× high"
`ev_8880874c16c50edf4cee50850037db7b1bde0e6bb2ed4ffbca7f8224e7a83a54`, "3× high"
`ev_89655aa699687a1d3a8a5274d713a20b7d18d5ce28bb8aa07875b5a4257dec3c`, "Extra high"
`ev_f41540333aa3a6c80fc70e3e7737c2feca3b8c37b3b46b509925e4f06dcb6f34`). Anything that depends
on those empty searches is marked **estimated** below and in `mechanics.json`.

## 2. Recovered constants

### 2.1 Pill metrics (PILL table, `0x140c11930`, logical px)

| Key | Value | Used for |
| --- | --- | --- |
| `PILL_FONT` | 11.0 | Working pill title (`ComposerPillTitle`, Medium weight) |
| `PILL_HEIGHT` | 28.0 | Pill height |
| `PILL_RADIUS` | 14.0 | Pill corner radius |
| `PILL_BUTTON` | 24.0 | Inline stop button width and height |
| `PILL_SYMBOL` | 14.0 | Symbol size slot (reserved; the stop glyph itself is 6×6 from `TaskPill.xaml`) |
| `PILL_LABEL_INSET` | 6.0 | Leading inset of the title inside the pill |
| `PILL_STOP_INSET` | 2.0 | Right inset of the inline stop button |
| `PILL_STOP_WIDTH` | 26.0 | Width reserved on the right for the inline stop |

`TaskPill.xaml`: rim radius `PILL_RADIUS`; inline stop is 24×24 with corner radius 12, right
margin `PILL_STOP_INSET`, glyph 6×6 with radius 1.333333, tooltip "Stop Skydive"; expand button
reserves `PILL_STOP_WIDTH` on the right and is named "Expand voice input"; title is single-line
with character-ellipsis trimming. Rebuild: `ui.rs::pill_row` draws the same capsule with the
pill height 28, radius 14, 24×24 stop inset 2, 6×6 glyph, and uses an 11.5 pt label (the original
11.0 is stored in the code as the reference value).

### 2.2 Working-title shimmer (`TaskWorkingTitle.xaml`)

- Cycle **3.6 s** repeated forever; the dim band moves for **2.4 s** and rests for **1.2 s**.
- Colours: `Ink #D8FFFFFF`, `Blend #9CFFFFFF`, `ClearInk #00FFFFFF`.
- Three stacked copies of the title with horizontal gradient fills and keyframed opacity:
  - `Leading` (Ink → Blend@0.25 → Clear@0.5): 1 @ 0 s, 0.42 @ 0.533 s, 1 @ 1.067 s.
  - `WorkingTitle` (Clear → Blend@0.25 → Ink@0.5 → Blend@0.75 → Clear): 1 @ 0.667 s, 0.42 @ 1.2 s, 1 @ 1.733 s.
  - `Trailing` (Clear@0.5 → Blend@0.75 → Ink): 1 @ 1.333 s, 0.42 @ 1.867 s, 1 @ 2.4 s.
- At overlaps two 61 % layers compose to the same 85 % as one pass. Only the middle pass owns the
  text for accessibility.
- Rebuild formula (`theme.rs::paint_shimmer_text`): `cycle = time mod 3.6`; no sweep when
  `cycle > 2.4`; otherwise a clipped white band of width `max(0.36 × text_width, 44)` travels
  from one band-width left of the text to one band-width right of it over 2.4 s. This is a
  one-band approximation of the three-layer gradient, not a pixel copy.

### 2.3 Composer (`Skydive.xaml`, `ComposerMaterial.xaml`)

| Item | Original value |
| --- | --- |
| Composer rim | Corner radius 18, `ComposerMaterial` background = `ComposerFieldFill` (Transparent in dark), border from `FlyoutBorderThemeBrush` |
| Hover layer | Corner radius 17, fill `ComposerHover` = `#06FFFFFF` |
| Focus ring | Corner radius 18, border thickness 2, brush `ComposerFocus` = SystemAccentColorLight2 at opacity 0.8 |
| Rest button | Margin 8,8,8,0, transparent, accessible name "Control computer" |
| Text box | Font size 13, height 24, margin 12,8,0,0, wrap, accepts Return, padding 2,0,2,0, selection `#3F638B`, caret White |
| Top hint | `Hint` text "Control computer", margin 15,0,40,0, font size 13, weight Medium, secondary text brush, single line |
| Stop hint | `Esc` key cap (radius 3, padding 3,0,3,1, font size 10 SemiBold) + "to stop" (font size 13 SemiBold), spacing 4, margin 14,0,40,0 |
| Submission glow | Bottom centre, margin bottom 1, 120×2, radius 1, horizontal gradient `#00FFFFFF` → `#94FFFFFF` @ 0.5 → `#00FFFFFF`, opacity transition 0.16 s |
| Toolbar | Bottom right, margin 0,0,6,6, horizontal |
| Reasoning button | Height 24, font size 12, name "Reasoning" |
| Mic button | 24×24, corner radius 12; 16×16 glyph box; name/tooltip "Speak to Skydive, Share your screen" |
| Stop button | 24×24, corner radius 12, left margin 6, glyph 9×9 radius 1.75, name "Stop Skydive" |
| Starting-voice spinner | 12×12 box, artwork scaled 1.125 around (6,6), ring opacity 0.21, arc opacity 0.7, stroke thickness 1.25 (artwork authored at 56 DIP is scaled to 28 DIP; `SpinnerStrokeThickness` = 2) |
| Voice waveform | 4 bars, each 1.5×16, corner radius 0.75, spacing 2.5, rest `ScaleY` = 0.1875, transform origin centre Y=8; fill = primary text brush |
| Blossom / orb | 56×56, margin 0,0,-56,-56 (overlaps the composer's bottom-left corner), stroke thickness 1, petal rotation centre 28,28 |
| Close button | 20×20, radius 10, alignment top-right, margin 0,-6,-6,0, tooltip/name "Stop and hide composer", X mark stroke 1.5 (#FFFFFF at 0.85), hover disc `ComposerHover` radius 10 |
| Text help | "Enter to share your screen and send. Shift + Enter for a new line. Ctrl + Enter to send and reopen on completion. Escape clears the draft. With an empty draft, Escape leaves the editor." |

Composer text context menu (secondary commands): "Reasoning…", "Model Speed…" (collapsed),
"Settings…" with accelerator "Ctrl+,", "Submit Feedback…", "Quit Skydive".

Rebuild notes (`ui.rs::composer_card`): the editor lives in a child UI at margin (12, 9) so the
outer layout cursor is not pulled back up; card height is `max(68, 16 + text_height + 34)` with
`text_height = clamp(lines × 18 + 6, 24, 128)`. The close button is replaced by the window's
top-right traffic buttons (stop-and-hide, minimize, menu).

### 2.4 Palette (`ComposerMaterial.xaml`, dark dictionary)

| Resource | Value | Resource | Value |
| --- | --- | --- | --- |
| `ComposerFieldFill` | Transparent | `ComposerStopFill` | `#ECECEE` |
| `ComposerHover` | `#06FFFFFF` | `ComposerStopHover` | `#D4D4D8` |
| `ComposerCaret` | `#FFFFFF` | `ComposerStopPressed` | `#BEBEC4` |
| `ComposerSelection` | `#3F638B` | `ComposerStopGlyph` | `#202022` |
| `ComposerActionFill` | `#92C7F9` | `ComposerCloseGlyph` | `#FFFFFF` |
| `ComposerActionHover` | `#A9D4FB` | `CloseFaceFill` | `#D92C2C2C` |
| `ComposerActionPressed` | `#76B5EE` | `BlossomStrokeThickness` | 1 |
| `ComposerActionText` | `#102436` | `SpinnerStrokeThickness` | 2 |

Light dictionary (for reference): field `#C0FCFCFC`, hover `#06000000`, caret `#83000000`,
selection `#416B9B`, action fill `#2967A5`, hover `#1C568F`, pressed `#154779`, action text
`#FFFFFF`, stop fill `#3B3B3D`, hover `#565659`, pressed `#6C6C70`, stop glyph `#FFFFFF`.
The rebuild always uses the dark dictionary.

### 2.5 Orb colours (`Skydive.xaml` `PigmentFill`, `EnergyFill`, `EdgeLight`)

- Pigment (top to bottom): `#C8DEF1` 0, `#A9CBE1` .18, `#98BBD4` .32, `#88A7CB` .5, `#7A96C2` .68, `#93ADD3` .85, `#B4C6DE` 1.
- Energy (top to bottom): `#9BE3FB` 0, `#63D3FB` .18, `#4ECAFB` .32, `#37A7FB` .5, `#2681F5` .68, `#4B9EF8` .85, `#81BCF8` 1.
- Base petal fill `#DDE4EE`; edge light radial `#00FFFFFF` @ 0.54 → `#58FFFFFF` @ 1.
- Highlight strokes scaled 0.9: stroke 5, `#30FFFFFF`, round joins; scaled 0.95: stroke 2.5, `#34FFFFFF`.
- Transitions: pigment opacity 0.15 s, energy opacity 0.1 s (both pigment and fold energy).
- Fold cursor pieces: globe 68×68 at margin -6; ice cursor fill `#051A38` at 0.91 with stroke `#E3FCFF` 0.75; ghost cursor black, scaled around (28,28).
- Rebuild (`theme.rs::paint_orb`): hand-painted seven-petal flower with the same pigment/energy
  colours and highlights; energy level is 0.06 at rest, 0.45 while starting voice, 0.65–0.9 while
  listening and 0.82–1.0 while working (rebuilt animation, **estimated**). Petal spin speed is
  `0.06 rad/s` at rest and `0.35 + 0.45·energy rad/s` when active (rebuilt, **estimated**).

### 2.6 Voice waveform (rebuilt animation over recovered geometry)

Geometry is recovered (4 bars, 1.5×16, radius 0.75, spacing 2.5, rest scale 0.1875, 16 px box).
The motion is a rebuild, **estimated**: bar *i* scale is
`clamp(0.1875 + 0.8125 × wave × amp, 0.1875, 1)` where
`phase = 7.2·t + 0.93·i`, `wave = (0.5·sin(phase) + 0.5) × |sin(0.61·phase + 1.3 + i)|`, and
`amp = 0.35 + 0.65·level` (level 0.72–1.0 while listening). Spinner arc length is 72 % of a
turn at 4.2 rad/s (rebuilt, **estimated**).

### 2.7 Task notes (`TaskNotes.xaml`)

- Grid padding 16,6,16,16, row spacing 6.
- Pin toggle: 32×30, right aligned, glyph `&#xE718;` at font size 14, name and tooltip "Keep on top".
- Inner grid row spacing 8: Directory combo, File combo (placeholder "No files"), file contents scroll viewer.
- Contents: Consolas, wrap, text selection enabled, right margin 14.
- Accessible names: "Directory", "File", "File contents".
- Rebuild: panel title "Task notes" with task count and an "IN PROGRESS" chip for working tasks;
  combos are 28 px tall with 6 px gap (104 px Directory, remainder File); content area uses
  `combos_top + 38` to panel bottom − 8 and Consolas 11.5 pt; header format is
  `NNN · Title`, `Status · time · task NNN`, a 44-character rule, `PROMPT  …` and `ACTIVITY`
  lines (`ui.rs::notes_content`). The "Notes" directory lists notes collected with `note …`
  commands instead of files on disk.

### 2.8 Other recovered original strings and labels

- Brand tooltip / names: "Control computer", "Stop and hide composer", "Stop Skydive", "Speak to Skydive, Share your screen", "Expand voice input", "Reasoning", "Keep on top".
- Settings labels (settings view builder `FUN_1402cf0f0` and key strings): "Keep focus in Skydive", "Type to Skydive while it controls your apps", "Save task recordings", "Include microphone in recordings", "Save recordings to", "Open recordings folder", "Choose folder", "Custom instructions", "Applies next time you stop Skydive."; error strings "Couldn't load model speeds. Try again.", "That shortcut is already in use. Choose another shortcut.", "The launcher shortcut cannot be changed right now.", "This shortcut is unavailable.", "Recording settings changed while the folder picker was open.", "Couldn't open the recordings folder.", "Open in File Explorer", "Disconnect and finish recording to change recording settings."
- Launcher shortcuts: option keys `ControlSpace`, `ControlShiftSpace`, `ControlAltSpace`; exact captions from the table built in `FUN_1402dbca0`: `Ctrl + Space`, `Ctrl + Shift + Space`, `Ctrl + Alt + Space` (captions at `0x140a978a0`, `0x140a978c0`, `0x140a978e0`).
- Backend strings: `https+skydive-v1://chatgpt.com/realtime/sd`, `https://chatgpt.com/backend-api/wham/usage`.
- Original status cues are WAV assets `startUpdated.wav` and `endUpdated.wav` in `resources\skydive` (not the synthesized beeps the free rebuild plays).

### 2.9 Cursor presets, timing and easing (recovered)

**Presets.** `DesktopControl.CursorSpeed` is a 3-entry `Double` table at `0x140b1dc90`:

| Raw | Key | Value (desktop points / s) | Meaning |
| --- | --- | --- | --- |
| 0 | `deliberate` | 2600.0 | timed moves at 2600 pt/s |
| 1 | `balanced` | 5200.0 | timed moves at 5200 pt/s |
| 2 | `fast` | 0.0 | moves immediately |

The keys `deliberate`, `balanced`, `fast` are C strings at `0x140b1f618`, `0x140b1f623`, `0x140b1f62c`
(Swift type name `CursorSpeed` at `0x140b1f5ef`); the active preset is indexed at `0x1407cd7be`
inside `sub_1407ccb40` (`ecx = rawValue << 3`, bit test `0x10000 >> cl`).

**Description text** (`FUN_1407fb560`, Swift `CustomStringConvertible`; numeric literals 5200
(`0x1450`) and 2600 (`0xa28`) formatted into the string):

> Cursor motion
> The Cursor speed preset at session start is deliberate|balanced|fast. Use move X,Y [SPEED]. Omit SPEED to use the current preset. Balanced and deliberate use 5200 and 2600 desktop points per second. Ordinary moves on a local capture target use logarithmic timing calibrated to those rates at 600 points. Fast moves immediately.
> Specify SPEED to override the preset with a finite rate of at least 1 desktop point per second. Timed moves with an explicit SPEED use distance divided by speed. Ordinary pointer moves at rates above 5200 points per second move immediately.
> For a straight drag, hold the mouse button, send one timed move to the destination such as `move X,Y`, then release. Skydive interpolates the path. Use waypoints for curved drags. Keep timing responsive for games and other time-sensitive controls.

With the low flag clear it returns the 91-character remote-drag sentence: "For remote drags,
hold the mouse button, move through intermediate waypoints, then release."

**Timing** (`FUN_14076e2d0`, async move state machine, lines 365–395 of its pseudocode):

1. `dist = hypot(dx, dy) / scale`; `scale = FUN_140773a10(...)` (wraps `FUN_1407913b0`, returns
   `rect.width / indirectValue`, fallback `1.0`). The rebuild uses `scale = 1.0` (desktop points).
2. For an ordinary move on a local capture target (`state+0x9a` set):
   `d = ln(1 + dist / 100.0) × 600.0 / ln(7.0)` — constants `100.0` at `0x140a74188`, `600.0` at
   `0x140a9cb30`, `ln(7) = 1.9459101490553132` (bits `3fff2272ae325a57`) at `0x140b1a4d0`.
   At 600 points this returns exactly 600, so the presets' pt/s rates are calibrated at 600 points.
3. `duration_ns = FUN_1407f36a0(d / speed × 1000.0) × 1e6` where `FUN_1407f36a0(x) = ceil(1e6 × x)`
   (rounds a millisecond value up to whole nanoseconds). Equivalently
   `duration_ns = ceil(d / speed × 1e9)`.
4. Moves are immediate when `state+0x99 == 1` (immediate flag) **or** the effective speed is
   `0`: `FUN_14076e0d0(speed, flag)` returns `0.0` when `flag == 1`, or when `speed > 5200.0`
   (`0x140b1a4c8`) on an ordinary move with zero state (`*(longlong *)(*plVar + 0x10) == 0`), and
   otherwise returns `speed`. The "fast" preset is 0 and therefore jumps. Explicit finite speeds
   below 1 pt/s are rejected by the move parser (description text).

**Easing** (`FUN_14076e2d0`, lines 465–526), selected by `state+0x9e`:

- `state+0x9e == 0`: smoothstep `e = (3.0 - 2p) × p × p` (constants `3.0` at `0x140a72f00`,
  `1.0` at `0x140a73048`).
- `state+0x9e == 1`: exponential `q = p × 7.0` (`0x140ac95e0`),
  `e = (1 - exp(-q) × (q + 1)) / 0.9927049442755639`; denominator `0x140b1a4d8` is `1 - 8·e^-7`.
- The selector is computed at lines 341–351: `state+0x9e = (lVar5 == 0 && lVar34 == 0 && immediate == 0)`.
  Ordinary absolute local moves that are not immediate therefore take the **exponential**
  curve (default); tracked / relative / other modes with `lVar5` or `lVar34` non-zero take
  smoothstep. The exact upstream meaning of `lVar5`/`lVar34` was not fully traced; the rebuild
  treats ordinary absolute moves as exponential and relative moves as smoothstep.
- Position: `round(start + (target - start) × e)` with target tracking/Doppler-like clamping
  present (lines 507–526).
- Second smoothstep helper `FUN_1407fafb0` (called from `sub_14026b4a0` three times and
  `sub_14026ed00`): `t = min(1.0, hypot(dx, dy) / (scale × 64.0))` (`64.0` at `0x140a8af08`), then
  `t²(3 - 2t)`.

**Rebuild implementation** (`win.rs`): `cursor_effective_distance`, `cursor_move_duration_ns`,
`cursor_ease_exponential`, `cursor_ease_smoothstep` implement the formulas above;
`mouse_move_smooth`/`mouse_move_to` interpolate with `Instant` and `SetCursorPos`, sampling every
`CURSOR_SAMPLE_MS = 8` ms (sampling cadence is rebuilt; the original's frame scheduler was not
recovered) and always finish with an exact `SetCursorPos` to the target. `engine::cursor_speed_px_per_sec`
maps `deliberate → 2600.0`, `balanced → 5200.0`, `fast → 0.0`; absent/unknown values fall back to
balanced in the rebuild (the original reads a missing `skydive.cursorSpeed` key as nil).

### 2.10 Settings keys, struct and defaults (recovered)

**Reader `FUN_1400f9260`** (`0x1400f9260`–`0x1400f9756`) reads `UserDefaults` entries in this order:

| Key | Literal header / chars | Stored at |
| --- | --- | --- |
| `skydive.prompt` | referenced in `FUN_1400f9260` | `+0x40` (string) |
| `skydive.virtualKeyboardInput` | header `0x140a862a0`, chars `0x140a862c0` | `+0x50` (string) |
| `skydive.reasoning` | header `0x140a862c0`, chars `0x140a862e0` | `+0x60` (string) |
| `skydive.showReasoningEffort` | header `0x140a862e0`, chars `0x140a86300` | `+0x70` (bool) |
| `skydive.cursorSpeed` | header `0x140a86300`, chars `0x140a86320` | `+0x78` (string) |
| `skydive.modelSpeed` | header `0x140a86320`, chars `0x140a86340` | `+0x88` (string) |
| `skydive.recording` | header `0x140a86280`, chars `0x140a862a0` | Data, JSON-decoded into `+0x198…` |

The resulting struct is `0x1d1` bytes (465): `+0x71 = 0x0202`, `+0x98 = 2`, `+0x198` recording
state bytes, `+0x1c8` double and `+0x1d0` byte; fixed defaults written by the reader include
`+0xc0 = 2`, `+0xe0 = 1`, `+0xf0 = 1`, `+0x100 = 1`, `+0x110 = 0x0201`, `+0x120 = 1`, `+0x130 = 1`,
`+0x140 = 1`, `+0x150 = 0x0201`, `+0x152 = 2`, `+0x160 = 1`, `+0x190 = 1`. There are **no**
string fallback defaults in this function: absent keys stay nil/empty. The import table has no
`register(defaults:)` call (only `UserDefaults(suiteName:)`, `standard`, dynamic getters/setters),
so factory fallbacks live in UI/service code, not registered defaults. The local user plist
`com.openai.skydive.windows.plist` contains no `skydive.cursorSpeed`, `skydive.reasoning`,
`skydive.prompt`, `skydive.modelSpeed` or `skydive.recording` keys, only
`skydive.startupModels = {fetched: 2026-12-22 11:52:04, models: {default: "fast", options: [{caption: "For everyday work", id: "fast", label: "Default", model: "sd-fast"}]}, profile: 32 bytes}`,
`skydive.bundledSetupComplete = true`, `skydive.launcherInput = "voice"`, and onboarding keys.

**Other `skydive.*` keys** found in `.rdata`: `skydive.defaultReplacesSpeed` (header `0x140a86230`,
chars `0x140a86250`, 28), `skydive.replacementSpeed` (header `0x140a86250`, chars `0x140a86270`, 24),
`skydive.launcherShortcut` (`0x140b219b0`), `skydive.launcherInput` (`0x140ac6fe0`),
`skydive.launcherHistory` (`0x140ac6800`), `skydive.servers.v1`, `skydive.roundRobinEngines`,
`skydive.selectedServer`, `skydive.preference.*`, `skydive.sqlite3`, onboarding keys
(`onboardingFlow`, `onboardingRecoveringCompletedLaunch`, `onboardingFlowOwner`,
`onboardingPostSetupRequest`, `onboardingFirstText`, `onboardingStep`, `bundledSetupStep`). No
window-frame/position key was found.

**Model speed fallback = `"fast"`.** `FUN_14034f780` returns a pointer to `0x140aac980`, a Swift
string `"fast"`. `FUN_1400f5a50` returns `skydive.replacementSpeed` when set; otherwise it returns
`FUN_14034f780()` (`"fast"`) when `skydive.defaultReplacesSpeed` is absent or equals the current
`settings.modelSpeed`; otherwise it returns `settings.modelSpeed`. `FUN_1400f5d40` persists
`skydive.replacementSpeed` (0x18 chars) and `skydive.defaultReplacesSpeed` (0x1c chars) via the
UserDefaults setter vtable `+0x118` (called from `FUN_1402b20b0` and `FUN_1402bf990`);
`FUN_1400f5be0` clears `skydive.defaultReplacesSpeed` when the stored default differs. This
matches the cached `startupModels` default `"fast"` / label `"Default"` / model `"sd-fast"`.

**Reasoning keys (9).** Table at `0x140a97048` holds nine 16-byte Swift small-string keys in order:
`none`, `xlow`, `low`, `medium`, `high`, `xhigh`, `2xhigh`, `3xhigh`, `max`. The 8-byte
discriminator table at `0x140a97090` reads `0xe4, 0xe4, 0xe3, 0xe6, 0xe4, 0xe5, 0xe6, 0xe6, 0xe3`.
`FUN_1402c9110` (`0x1402c9110`–`0x1402c99cf`) builds the selected reasoning value into settings
`+0x60..+0x6f` from this table using the option list returned by `FUN_14081da50`/`FUN_14081da90`;
it is the only function that references the table via `lea`. The English captions are not in
the binary (searched; service-supplied), so rebuild captions (`None`, `Extra low`, `Low`, `Medium`,
`High`, `Extra high`, `2× high`, `3× high`, `Max`) are rebuilt labels for recovered keys.

**Launcher shortcut table** built by `FUN_1402dbca0` (`0x1402dbca0`–`0x1402dbddb`):
`ControlSpace → Ctrl + Space`, `ControlShiftSpace → Ctrl + Shift + Space`,
`ControlAltSpace → Ctrl + Alt + Space` (labels at `0x140a978a0`, `0x140a978c0`, `0x140a978e0`;
options array `DAT_140c3f7f0`, element stride 0x38). Readers: `FUN_1402d7840`, `FUN_1402cdbf0`.

**Recording configuration** (`FUN_1400f61a0` + `FUN_1405f1f00`):

- If no recording folder string is stored (empty / length 1), the folder is
  `FileManager.default.url + "Videos"` (small Swift string `0x736f65646956` = `Videos`).
- Microphone inclusion is the byte at settings `+0x1b0` (`bVar1 == 2 || bVar1`); `+0x198` must
  be `1` or `2` and `FUN_1400f6030()` must allow recording, otherwise an empty config is returned.
- `FUN_1405f1f00` normalises two doubles stored at settings `+0x1b8` and `+0x1c8`:
  - **First double** (`param_5`): when flag `param_6` (`+0x1c0`) is not 1: non-finite → `300.0`
    (`0x140a73048`); `< 1.0` → `60.0`; `>= 1440.0` (`0x140aded80`) clamped to `1440.0`; then
    multiplied by `60.0` (`0x140a771d8`), giving a seconds range 60–86 400. When `param_6 == 1`
    it is kept as-is (already-seconds flag).
  - **Second double** (`param_7`, or `0.5` at `0x140a78b30` when settings `+0x1d0 == 1`): if
    finite, `abs(value)` clamped to at most `60.0`; if non-finite → `0.5`.
  The semantic names of these two fields, the container/codec, and the default gain/frame rate
  were not decoded; only the normalisation rules are recovered.

**Defaults status.** Only `model_speed = "fast"` has a static fallback in the binary. Absent
`cursorSpeed`, `reasoning`, `launcherShortcut`, `prompt`, `virtualKeyboardInput`,
`showReasoningEffort` and recording keys yield nil/empty in `FUN_1400f9260`; their first-run
defaults are chosen by UI/service code that was not fully decoded. The rebuild therefore keeps
these fallback choices and marks them **estimated** in `mechanics.json`: `keep_focus = false`,
`type_while_controlling = true`, `save_recordings = false`, `recording_mic = true`,
`reasoning = "medium"`, `cursor_speed = "balanced"`, `launcher_shortcut = "ControlSpace"`,
`keep_on_top = true`, recordings folder `Pictures\SkyDesk Recordings` (the original fallback is
`<FileManager default>\Videos`).

### 2.11 Double-tap Esc / stop evidence (partial)

- `FUN_140343730` (called from `FUN_1403313a0` at `0x140333407`): with a configured key it builds
  `"press " + key + " to stop Skydive from taking actions, listening, and seeing your screen."`;
  with no key it builds `"double-tap Esc outside Skydive’s text box to stop Skydive from taking
  actions, listening, and seeing your screen."` (literal headers `0x140a9c430`, `0x140a9c460`).
- `FUN_14033e0c0` (`0x14033e0c0`–`0x14033e8b9`) builds related notice/UI text from the segment
  `"double-tap Esc outside Skydive’s text box"` (`0x140a9c3c0`).
- Swift enum `EscapeTransition` in module `SkydiveSessions` (`0x140ac4190`): case `DoubleEscape`
  name at `0x140ac41c0`, case `Press` at `0x140ac4218`; witness/metadata helpers at `0x1404f0xxx`.
- Swift reflection field-name blob `0x140cbdb12` contains `"11installedAtACSg11firstEscapetSg"`
  (suggesting detector state fields `installedAt` and `firstEscape`), but the interval value and
  the detector handler were not located in the stripped binary.
- Low-level keyboard hook `FUN_1406aa520` (called from `FUN_1406a85d0`) installs
  `SetWindowsHookExW(WH_KEYBOARD_LL = 13, FUN_1406acc60, hmod, 0)`, runs its own message thread,
  probes five keys (`DAT_140c19f20`) with `GetAsyncKeyState`, and dispatches through
  `FUN_1406aaac0` (key remapping tables at `DAT_140b093f8`, forwarded/injected key handling,
  `CallNextHookEx`). No Escape-timing constant was found in it; it appears to be the
  remote-control key forwarding/blocking hook rather than the double-Esc detector.
- **Rebuild choice (estimated):** with the composer unfocused, two Esc edges within **420 ms**
  stop everything; one Esc shows "Press Esc again to stop." for 1600 ms. Neither duration is
  recovered from the binary.

### 2.12 Window-size evidence (partial)

The original XAML files (`Skydive.xaml`, `Welcome.xaml`, `TaskNotes.xaml`, etc.) contain no
top-level window `Width`/`Height`/`MinWidth`/`MinHeight`; `Welcome.xaml` has a 600-wide
`ExpenseForm` `ContentControl` and a 600×395 hero grid, `TaskNotes.xaml` has padding 16,6,16,16
and row spacing 6. No window-frame key exists in the plist. The rebuild's 600×460 default window
(minimum 560×430) is therefore **estimated**.

## 3. Rules implemented by the rebuild

These rules live in the free rebuild, not in the original binary, unless a source is named above.

1. **Window** (`main.rs`): 600×460 logical px default (minimum 560×430), transparent,
   undecorated, resizable, 1.5 DPI on the build machine → 900×690 physical pixels. The original's
   default size and position were not recovered (**estimated**). The shell paints its own
   rounded dark panel (radius 22), border and layered shadow.
2. **Screenshot test mode** (`--screenshot <file.png>`): opens `with_active(false)`, window level
   `AlwaysOnBottom`, position [18, 6] logical, hidden from the taskbar, ignores saved settings
   and task history, draws 112 frames, requests a screenshot, writes the PNG plus a `.log`
   beside it, and exits (hard stop at 200 frames). Measured: 114 frames, ~2.2 s, 900×690.
   Optional `SKYDESK_SHOT_SCENARIO=working|listening|settings|menu|reasoning|feedback|caption`
   renders those secondary states for visual checks. See `shots/check_*.png`.
3. **Composer keys** (`ui.rs::handle_composer_keys`): Enter sends (the screen-share half of the
   original hint has no free equivalent, so "share your screen" is omitted); Ctrl+Enter sends;
   Shift+Enter inserts a newline (left to the text editor); Escape clears a non-empty draft and
   leaves the editor when the draft is empty; Ctrl+, opens Settings.
4. **Global launcher** (`ui.rs::poll_global_input`): polls `GetAsyncKeyState` for the chosen
   Ctrl+Space family chord; it shows, un-minimizes and focuses the window and, for
   Ctrl+Shift+Space, starts listening. Captions use the recovered table (`Ctrl + Space`,
   `Ctrl + Shift + Space`, `Ctrl + Alt + Space`). The polling limit is one tick (≤ 16 ms while
   animating, ≤ 33 ms idle).
5. **Stopping**: the composer and pill show a stop button while working or listening. With the
   composer unfocused, pressing Esc twice within **420 ms** stops everything (**estimated**; see
   §2.11 for the enum/hint evidence; the original detector interval was not located). One Esc
   shows "Press Esc again to stop." for 1.6 s. Stop clears the running task to `Stopped`, resets
   voice, restores the window and saves tasks.
6. **Tasks**: commands create a `TaskRecord` (id, title, prompt, status, time, log, notes) persisted
   to `%LOCALAPPDATA%\SkyDesk\notes.json` (newest 40 kept, seeded with a sample "Welcome" task).
   Status labels: Working, Done, Needs attention, Stopped. Logs are stamped `HH:MM:SS`.
   Screenshot mode never writes tasks or settings.
7. **Commands** (`engine.rs::parse`, pure function, unit-tested): open/launch (with friendly aliases
   such as calculator, notepad, paint, explorer, browser); searches on Google/YouTube/Bing/Amazon
   (or a named site); `type …` sends literal Unicode text with `SendInput`/`KEYEVENTF_UNICODE`;
   `press <chord>` maps names and modifiers to virtual keys (`keybd_event`); `click`, `double
   click`, `right click`, `middle click`, `click at X,Y`; `move mouse to X,Y` / `by DX,DY` / `up 40`
   style relative moves; `scroll up|down|left|right N`; `volume up|down|mute`; `copy`, `paste`,
   `cut`, `undo`, `select all`, `save`, `close window`, etc.; `take a screenshot` (full primary
   screen PNG via PowerShell `System.Windows.Forms` + `System.Drawing`, written to
   `%USERPROFILE%\Pictures\SkyDesk\capture-<epoch ms>.png` and verified by its PNG signature);
   `note …` / `clear notes`; `what time is it`; `listen`; `stop`; `help`. Unmatched text returns a
   friendly fallback listing the commands.
8. **Cursor motion** (`win.rs`, `engine.rs`; recovered formulas from §2.9): presets map to
   `deliberate = 2600.0`, `balanced = 5200.0`, `fast = 0.0` desktop points/s (unknown/missing key
   falls back to balanced in the rebuild). For an ordinary absolute move, the rebuild computes
   `d = ln(1 + hypot(dx, dy)/100) × 600 / ln(7)`, `duration_ns = ceil(d/speed × 1e9)` and
   interpolates with the exponential curve `(1 - exp(-7p)(7p + 1)) / 0.9927049442755639`.
   `fast` (speed 0), non-finite rates and rates above 5200 pt/s jump straight to
   `SetCursorPos`. Relative moves use the alternate smoothstep curve `(3 - 2p)p²` over the same
   calibrated duration. There is no duration clamp; interpolation is sampled every 8 ms (rebuilt
   cadence) with an exact final `SetCursorPos`. `move mouse` and `click at X,Y` use this path.
9. **Task execution** (`ui.rs::submit_draft` + `engine::execute`): direct actions (`note`,
   `clear notes`, `show …`, time, help, unknown) finish without hiding the window. Actions that need the
   desktop hide/withhold the window for a **360 ms** lead-in (**estimated**, chosen to let window
   animation settle), run on a worker thread, log progress lines through a channel back to the UI,
   then restore the window on completion. Chained commands (`open notepad and type hello`,
   `… then …`) parse into sequential steps with a **450 ms** pause between them
   (`engine::parse_chain`). Sending a new command while a task is working cancels the old task
   and marks it "Steered to a new command". Failures set the task to "Needs attention" and show
   the error in the activity line. `show <text>` / `tell them <text>` / `caption <text>` /
   `display <text>` puts a dismissible caption banner (46 logical px tall) between the status
   line and the task notes. Commands starting with "look at my screen", "read my screen",
   "describe my screen", "what is on my screen" etc. capture a screenshot and, when the
   Gemini provider is selected, ask the vision model about it; otherwise the capture is saved
   and the app explains how to turn on vision.
10. **Voice** (`voice.rs`): free, on-device `System.Speech.Recognition.SpeechRecognitionEngine`
    (en-US recognizer preferred, otherwise the first installed recognizer) with `DictationGrammar`
    and `Recognize(2 s)` in a loop inside a hidden PowerShell child process. Lines: `READY`,
    `TEXT:<words>`, `ERROR:<why>`. A recognized sentence fills the draft and submits immediately
    when idle. **Verified on the build machine**: the script emitted `READY` and a real `TEXT:`
    line from the microphone. No audio is stored or sent anywhere.
11. **Visual states**: lead dot is an accent dot when ready, a pulsing energy dot when listening,
    and a spinner while working. Pill text is `Ready`, `Listening…`, `Starting voice…`, or
    `Working · <task title>`. Orb energy follows the activity as listed in §2.5. Status line shows
    an activity dot, the current message, and a right-aligned key-cap hint (`Ctrl + Space`,
    `Esc`/`to stop`, or `Esc Esc to stop` while working).
12. **Menu and feedback** (`ui.rs::render_overlays`, `render_feedback_modal`): gear button or
    right-click opens the menu with Reasoning…, Model Speed…, Settings… (Ctrl+,), Submit
    Feedback…, Quit SkyDesk; Reasoning opens a 9-item submenu (`none, xlow, low, medium, high,
    xhigh, 2xhigh, 3xhigh, max`, labels rebuilt as None, Extra low, Low, Medium, High, Extra
    high, 2× high, 3× high, Max) and Model Speed an 8-item submenu (`fast` labelled Default, plus
    the existing instant/low/medium/high/extra-high/pro/max list) with check marks; clicking
    outside closes. Feedback is a local modal saving `feedback-<epoch>.txt` under
    `%LOCALAPPDATA%\SkyDesk\` (copied to the clipboard when possible) and says so plainly — there
    is no server to receive it in this free build.
13. **Settings** (`settings.rs`): persisted as JSON at `%LOCALAPPDATA%\SkyDesk\settings.json`
    with keys `keep_focus`, `type_while_controlling`, `save_recordings`, `recording_mic`,
    `recordings_dir`, `reasoning`, `model_speed`, `cursor_speed`, `launcher_shortcut`,
    `custom_instructions`, saved automatically on change. Defaults in the rebuild:
    `keep_focus = false`, `type_while_controlling = true`, `save_recordings = false`,
    `recording_mic = true`, `reasoning = "medium"` (**estimated**), `model_speed = "fast"`
    (**recovered**, labelled "Default"), `cursor_speed = "balanced"` (**estimated**),
    `launcher_shortcut = "ControlSpace"` (**estimated**), recordings folder
    `Pictures\SkyDesk Recordings` (rebuild; original fallback `Videos`), empty custom
    instructions, `keep_on_top = true` (**estimated**), `ai_provider = "off"`, empty AI model /
    key / endpoint. Settings combos expose 9 reasoning keys, model speeds `fast, instant, low,
    medium, high, extra-high, pro, max`, cursor speeds `deliberate, balanced, fast`, and the
    three recovered launcher shortcuts. The launcher shortcut, stop-button visibility,
    keep-on-top pin, cursor speed (§3.8), task recordings (when `save_recordings` is on, each
    finished task is written as a text file in the recordings folder — the original writes a
    media recording whose container was not decoded), reasoning, model speed and custom
    instructions (all three shape the optional AI request below) and settings persistence are
    wired to live behaviour.
14. **Optional free AI brain** (`ai.rs`, rebuilt; not present in the original): when every local
    command fails to match and a provider is enabled, the task is sent to a free/offline AI
    provider chosen in Settings → AI provider: `off`, `ollama` (local CPU endpoint, default
    `http://localhost:11434/api/chat`, default model `qwen2.5:1.5b`), `groq` (free tier, default
    `llama-3.1-8b-instant`), `gemini` (free tier, default `gemini-2.5-flash`, also the only vision
    provider) or `openrouter` (free models, default `meta-llama/llama-3.3-70b-instruct:free`).
    Requests are made with PowerShell `Invoke-RestMethod` (20 s timeout) on a worker thread and
    must return a JSON object `{"reply": "...", "command": "..."}`; a non-empty local `command`
    is then executed as a normal SkyDesk command. The reply appears in the on-screen caption
    banner. Reasoning level sets temperature (Medium 0.25, High 0.15, Extra high and above 0.10)
    and prompt guidance; model speed sets the output token cap (Instant 140, Low 180, Medium 240,
    High 360, Extra high 520, Pro 700, Max 1024, `fast`/unknown 240); custom instructions are
    appended to the system prompt. API keys are stored in plain text in the local settings file
    and sent only to the selected provider. With the provider off (the default) no network
    request is ever made.
15. **Window pin** (`ui.rs`): the pin button in the Task notes header toggles always-on-top
    (`WindowLevel::AlwaysOnTop`) and saves `keep_on_top`. Screenshot mode never pins.
    Local audio cues use `[console]::Beep`: start 660 Hz / 55 ms, done 880 Hz / 70 ms, stop
    390 Hz / 80 ms (rebuilt beeps; the original ships WAV cues `startUpdated.wav` and
    `endUpdated.wav`, §2.8).

## 4. Not recovered (limits, not guesses)

| Topic | Status |
| --- | --- |
| Realtime backend (`https+skydive-v1://chatgpt.com/realtime/sd`, usage endpoint) | Original is a gated WebRTC service. Free rebuild cannot sign in or stream audio/video. Replaced by deterministic local command parsing + free SAPI dictation. The original wire protocol, prompts and models are unknown. |
| "Share your screen" / screen vision | The original's live screen-sharing half of the composer hint is omitted. The rebuild instead takes a single local screenshot on "look at my screen …" commands and sends it only when the person has selected Gemini with their own free key (§3.9, §3.14); with any other provider nothing leaves the PC and the screenshot is just saved. |
| First-run defaults for reasoning / cursor speed / launcher shortcut / behavior booleans | Key names, cursor preset values and the model-speed fallback `"fast"` are recovered; `FUN_1400f9260` has no static fallbacks for the other keys and the local plist never stores them, so their fallback choices (**estimated** in §2.10/§3.13) come from UI/service code that was not fully decoded. |
| Exact original window size, position and shape of the top bar/menu | Not recovered; no top-level XAML size or plist frame key (§2.12). Rebuild uses 600×460, a custom top bar with brand mark, LOCAL chip, gear, minimize and stop-and-hide buttons, and menus sized for the new option counts (**estimated**). |
| Double-tap Esc timing and handler | Hint text, `EscapeTransition` enum (`DoubleEscape`/`Press`), reflection field name `firstEscape` and a low-level keyboard hook were located (§2.11), but not the interval constant or detector handler; 420 ms window / 1600 ms hint are rebuild choices (**estimated**). |
| Task recordings | Original config builder (`FUN_1400f61a0`/`FUN_1405f1f00`) yields a `Videos` folder fallback, microphone flag and two normalised doubles (60–86 400 s / 0–60, non-finite fallbacks 300 s and 0.5). The container/codec, field names and default gain/frame rate were not decoded; rebuild still writes a text transcript per finished task (`save_recordings`). |
| Tuning struct (31 keys: `pointerQuietPeriodMilliseconds`, `keyboardQuietPeriodMilliseconds`, `clickQuietPeriodMilliseconds`, `microphoneVolume`, `opusPacketMilliseconds`, `audioWindowSeconds`, `displayFrameRate`, …) | Decoded by a separate function (`FUN_1400fa0e0`) into its own `0x1d1`-byte struct; defaults were not recovered. |
| Custom instructions / reasoning / model speed | Applied to the optional rebuilt AI request (system prompt suffix, temperature, token cap); the free local command parser ignores them. The original reasoning captions, availability by plan, and backend prompts/tuning remain unknown. |
| Original petal path (`BLOSSOM_PATH`), cursor path, globe image | Not copied; orb, glyphs and icons are hand-painted in `theme.rs`. |
| Internal function boundaries inside `SkydiveRTC.dll` | Only URL strings were read; the RTC implementation was not reverse engineered. |

## 5. Verification performed

- `cargo test` passes 6 tests: core command parsing (including chained commands, `show`,
  screen-vision phrases), clean Unicode titles/help text, live PowerShell helpers (time query +
  real full-screen PNG screenshot verified by signature), cursor preset ordering/values
  (`deliberate = 2600`, `balanced = 5200`, `fast = 0`, fallback balanced), recovered cursor
  timing/easing formulas (`d_eff(600) = 600`, `duration_ns(600, 5200) = 115_384_616`,
  `duration_ns(600, 2600) = 230_769_231`, immediate at 0 or > 5200 pt/s, curve endpoints and
  normaliser `1 - 8·e^-7`), and AI JSON plan parsing (plain, fenced and wrapped replies).
- The optional AI providers require the person's own local Ollama install or free API key and
  were not called live from tests; request building and JSON reply parsing are unit-tested.
- `cargo build --release` succeeds; screenshot mode was re-run for the default state and changed
  scenarios (settings, menu, reasoning) and exited 0 with 900×690 PNGs in `shots/`.
- Voice script executed standalone for 9 s: printed `READY` and one recognized `TEXT:` line from
  the machine's microphone, then was killed.
- Not exercised interactively through the GUI: clicking every control, launching external apps,
  sending synthetic key/mouse input to other windows, and pinning to top. Their code paths were
  compiled and reviewed only.
