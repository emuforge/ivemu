# Features

What the emuforge base, Intellivision hardware emulation, and optional extras cover today.

## The base

| Feature | State |
|---|---|
| Standalone app (`forge-app`), menu, 10 savestate slots, JPEG screenshots, audio, gamepads | Done (Linux, macOS, Windows, Android, iOS) |
| Dual-export Libretro and `forge-c` core (`apps/ivemu-libretro`) | Done |
| Zero-import WebAssembly core (`apps/ivemu-wasm`) | Done |
| Compatibility lab (`apps/ivemu-lab`) | Done |
| Developer inspector, verifier, and `forge-firmware` boundary watcher (`apps/ivemu-dev`) | Done |
| Fast forward | Done (`forge-app`) |
| Rewind | Planned (shared in `forge`) |
| System RAM exposure (`Console::system_ram`) | Done |
| Cartridge saves | Not for base retail hardware (volatile cart RAM only; JLP flash planned) |

## Console hardware

| Hardware | State |
|---|---|
| Cartridge formats: `.int`, `.bin` (+ `.cfg`), `.rom` (Intellicart/CC3), and `.zip` | Done |
| NTSC (59.92 Hz, 894.886 kHz CPU) and PAL (50.08 Hz, 1.0 MHz CPU) | Done |
| CP1610 16-bit CPU (`iv-cp1610`: 10-bit opcodes, `SDBD`, auto-increment, interruptibility) | Done |
| STIC (AY-3-8900): Color Stack, FG/BG, Colored Squares, 20x12 BACKTAB, 8 MOBs, collisions, border extension | Done |
| Original 256-card 8x8 GROM and 64-card GRAM | Done |
| AY-3-8914 PSG via `forge-ym2149` (3 square channels, noise, 16-step envelope, controller I/O) | Done |
| Hand controllers: 16-direction disc (D-pad + analog left stick), 3 side action buttons, 12-key keypad, live P1/P2 swap, and `L2`-held 3x4 on-screen keypad overlay | Done |
| Built-in open-source EXEC replacement (no proprietary BIOS dump required) | Done (boot, ISR wrapper, `$5008`/`$1F35` GRAM builder, `$5002` scheduler, 8-object MOB motion/animation/collision engine, 12-TET music and SFX bytecode sequencer, and math/print/input routines) |
| Cartridge memory maps: Mattel standard, 4K to 24K+ structural inference, Atarisoft, INTV Corp, Intellicart banking (`$0040..$005F`), Mattel/ECS `$xFFF` paging, `$8800..$8FFF` & `$D000..$D3FF` cart RAM | Done |
| Intellivoice (SP0256-012 LPC-12 synthesizer + SPB640 64-entry FIFO; proprietary RESROM phrases silent with accurate `LRQ` timing) | Done |
| Entertainment Computer System (ECS: 2 KB RAM, second AY-3-8917 PSG, keyboard, ECS EXEC) | Planned (stage 2) |

## Default-built extras

All extras live in the app layer (`apps/ivemu`, zero dependencies in `crates/ivemu-core`), are
enabled by default in published builds, and carry zero runtime overhead when off:

| Extra feature | Setting | Purpose |
|---|---|---|
| `palettes` | Color Palette | Built-in `Standard NTSC`, `Vibrant`, and `Muted` palettes plus user-supplied 16-color `.pal` files from `<data-dir>/palettes/` |
| `overscan` (`forge-extra-overscan`) | Overscan Crop | Crops outer STIC border pixels (`Off`, `Small`, `Medium`, `Large`) |
| `audio_filter` | Audio Low-Pass Filter | 1-pole fixed-point ~4.5 kHz RC low-pass filter on the 48 kHz stereo output |
