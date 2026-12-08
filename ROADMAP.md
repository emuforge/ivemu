# Roadmap

Where ivemu is going. `docs/status.md` says where it is.

1. **Shared AY-3-8914 in forge:** extend `forge-ym2149` with AY-3-8910 /
   AY-3-8914 / AY-3-8917 support (16-step envelope, GI DAC curve, 8914 register
   map, and controller I/O ports).
2. **The CP1610 CPU (`crates/iv-cp1610`):** all instructions, 10-bit opcodes,
   `SDBD` prefix, auto-increment addressing, interruptibility, cycle timings,
   and unit tests.
3. **Core hardware, GROM, and Intellivoice (`crates/ivemu-core`):** memory map,
   STIC (AY-3-8900) Color Stack and Foreground/Background modes, 8 MOBs and
   collisions, original 256-card 8×8 GROM, hand controllers, cartridge formats
   (`.int`/`.bin`+`.cfg`/`.rom`, bank switching, cart RAM), and SP0256/SPB640
   Intellivoice hardware (cart-streamed LPC; proprietary RESROM phrases silent).
4. **First playable games and EXEC replacement:** boot EXEC-bypassing third-party
   cartridges, then build out our clean EXEC game-engine replacement (header
   parsing, title screen, 20/60 Hz scheduler, object motion/collision dispatch,
   controller/timer/sound routines) with `ivemu-dev` (`forge-firmware`) and full
   library testing.
5. **One binary and lab:** standalone app, `--core`, C API, libretro, WebAssembly,
   and `ivemu-lab` determinism/savestate/compatibility sweeps.
6. **Stage 2 — ECS and movies:** Entertainment Computer System (2 KB RAM,
   second AY-3-8917 PSG, keyboard/synth, ECS EXEC replacement) and TAS movie
   testing.

It is complete when it keeps all of
[the commandments](https://github.com/emuforge/harness/blob/main/guides/commandments.md).
`docs/status.md` lists those it does not keep yet.
