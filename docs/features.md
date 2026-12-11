# Features

ivemu has the
[base](https://github.com/emuforge/harness/blob/main/guides/commandments.md#the-base)
that every emuforge core has, and emulates the Intellivision's hardware. **State** is
*done*, *planned*, *in progress*, or *not for this console* with the reason.

## The base

| Feature | State |
|---|---|
| One binary with standard wrapping: standalone, `--core`, C API, libretro, and WebAssembly | in progress (standalone, libretro, and WebAssembly built; C API planned) |
| A game from its file on the command line, and the base's options | done |
| The menu overlay, from forge: pause, savestates, controls, settings, reset and quit | done |
| Window and fullscreen, aspect ratio, VSync, frame rate on screen, screenshots | done |
| Sound and volume | done |
| Gamepads on every port, plugged in at any time, and the keyboard | done |
| Standard button mapping, with every control able to be mapped again | done |
| The console's own saves | not for this console (base cartridges have volatile RAM only; JLP flash is planned) |
| Ten savestate slots for each game, with pictures, and starting from a state | done |
| Settings kept between runs, and changed while a game runs | done |
| Rewind and fast forward, from forge | in progress (fast forward done; rewind pending in forge) |
| 3D picture options, widescreen, rumble, disc speed, CPU choice, host performance | not for this console |

## The console's hardware

| Hardware | State |
|---|---|
| Cartridge formats: `.int`, `.bin` (+ `.cfg`), `.rom` (Intellicart/CC3), and `.zip` | done |
| NTSC (59.92 Hz, 894.886 kHz CPU) and PAL (50 Hz, 1.0 MHz CPU) | done |
| CP1610 16-bit CPU (10-bit opcodes, `SDBD`, interruptibility) | done |
| STIC (AY-3-8900): Color Stack & FG/BG & Colored Squares, 20×12 BACKTAB, 8 MOBs, collisions, border extension | done |
| Original 256-card 8×8 GROM and 64-card GRAM | done |
| AY-3-8914 PSG via `forge-ym2149` (3 square channels, noise, 16-step envelope, controller I/O) | done |
| Hand controllers: 16-direction disc (D-pad + analog stick), 3 side action buttons, 12-key keypad + `L2`/`LT` on-screen gamepad keypad overlay (2 ports) | done |
| Built-in open-source EXEC replacement (no proprietary BIOS required) | done (boot, ISR wrapper, `$5008`/`$1F35` GRAM builder, `$5002` scheduler, 8-object MOB motion/animation/collision engine, 12-TET music and SFX bytecode sequencer, and math/print/input routines; ECS EXEC deferred to stage 2) |
| Cartridge memory maps: Mattel standard, 8K/12K/16K/24K, Atarisoft, INTV Corp, Intellicart banking, Mattel/ECS paging, cart RAM | done |
| Intellivoice (SP0256 LPC-12 synthesizer + SPB640 FIFO; proprietary RESROM phrases silent) | done |
| Entertainment Computer System (ECS): 2 KB RAM, second AY-3-8917 PSG, keyboard, ECS EXEC | planned (stage 2) |

## Extras

Everything else is an
[extra](https://github.com/emuforge/harness/blob/main/guides/commandments.md#extras):
an optional crate that plugs in. There are none yet.
