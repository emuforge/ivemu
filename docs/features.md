# Features

ivemu has the
[base](https://github.com/emuforge/harness/blob/main/guides/commandments.md#the-base)
that every emuforge core has, and emulates the Intellivision's hardware. **State** is
*done*, *planned*, *in progress*, or *not for this console* with the reason.

## The base

| Feature | State |
|---|---|
| One binary with standard wrapping: standalone, `--core`, C API, libretro, and WebAssembly | planned |
| A game from its file on the command line, and the base's options | planned |
| The menu overlay, from forge: pause, savestates, controls, settings, reset and quit | planned |
| Window and fullscreen, aspect ratio, VSync, frame rate on screen, screenshots | planned |
| Sound and volume | planned |
| Gamepads on every port, plugged in at any time, and the keyboard | planned |
| Standard button mapping, with every control able to be mapped again | planned |
| The console's own saves | not for this console (base cartridges have volatile RAM only; JLP flash is planned) |
| Ten savestate slots for each game, with pictures, and starting from a state | planned |
| Settings kept between runs, and changed while a game runs | planned |
| Rewind and fast forward, from forge | planned |
| 3D picture options, widescreen, rumble, disc speed, CPU choice, host performance | not for this console |

## The console's hardware

| Hardware | State |
|---|---|
| Cartridge formats: `.int`, `.bin` (+ `.cfg`), `.rom` (Intellicart/CC3), and `.zip` | planned |
| NTSC (60 Hz, 894.886 kHz CPU) and PAL (50 Hz, 1.0 MHz CPU) | planned |
| CP1610 16-bit CPU (10-bit opcodes, `SDBD`, interruptibility) | planned |
| STIC (AY-3-8900): Color Stack & FG/BG modes, 20×12 BACKTAB, 8 MOBs, collisions, border extension | planned |
| Original 256-card 8×8 GROM and 64-card GRAM | planned |
| AY-3-8914 PSG via `forge-ym2149` (3 square channels, noise, 16-step envelope, controller I/O) | planned |
| Hand controllers: 16-direction disc, 3 side action buttons, 12-key keypad (2 ports) | planned |
| Built-in open-source EXEC replacement (no proprietary BIOS required) | planned |
| Cartridge memory maps: Mattel standard, 8K/16K/24K/32K+, Mattel/ECS bank switching, cart RAM | planned |
| Intellivoice (SP0256 LPC-12 synthesizer + SPB640 FIFO; proprietary RESROM phrases silent) | planned |
| Entertainment Computer System (ECS): 2 KB RAM, second AY-3-8917 PSG, keyboard, ECS EXEC | planned (stage 2) |

## Extras

Everything else is an
[extra](https://github.com/emuforge/harness/blob/main/guides/commandments.md#extras):
an optional crate that plugs in. There are none yet.
