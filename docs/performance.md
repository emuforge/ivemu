# Performance

How `ivemu-core` was optimized for 2.21x faster frame execution without changing a single bit of
emulated output, while keeping the EXEC replacement, GROM, and audio sampling path completely
untouched.

## Methodology

Every change follows the emuforge optimization loop:

1. Build the baseline `ivemu-dev` release binary (`f74a022`, which adds `forge/tools/builds.py`
   support to `apps/ivemu-dev` with `ivemu-core` untouched from `6535e63`).
2. Compare every frame of the candidate build against the baseline with
   `forge/tools/builds.py compare` (hashing console RAM, RGBA framebuffer, audio samples, and full
   savestate on every frame) plus `builds.py reload` (mid-run savestate reload determinism).
3. Time both builds on an idle pinned CPU (`AMD Ryzen 9 5950X`, `taskset -c 4`, 3 alternating
   rounds, `--quiet`, self-check noise floor `1.001x`) across 10 diverse Mattel EXEC and
   custom-ISR titles (3,600 frames per title), plus `perf stat -e instructions:u`.

## What helped (all verified 100% bit-exact)

| Commit | Change | Why output cannot change |
|---|---|---|
| `06672dd` | **STIC packed playfield, border-only fill, single-decode card rows, doubled RGBA blit** in `crates/ivemu-core/src/stic.rs`: packs `color | FG_BIT | MOB_DRAWN_BIT` into one 30 KB playfield buffer (down from 153.6 KB across 5 buffers), allocates `mob_interact` only when at least 2 MOBs can interact, fills only the 4 border bands instead of the full 315 KB framebuffer before overwriting active pixels, masks only the border extension strips, decodes each 8x8 card row once and copies across both half-lines, and blits doubled horizontal pixels via a 16-entry `[[u8; 8]; 16]` LUT. | Every playfield pixel retains its exact 4-bit color, BACKTAB foreground bit, and MOB-drawn priority bit; border strips and blanked frames receive the exact border RGBA; MOB collision evaluation is identical because 1 or 0 interacting MOBs cannot collide with another MOB. |
| `bd2862d` | **Non-EXEC/non-GROM cartridge fetch fast path and `paged_block_mask`** in `crates/ivemu-core/src/{bus.rs,cartridge.rs}`: fast-paths `addr >= 0x4000` in `Bus::fetch` and `Bus::read` before STIC/GRAM blanking checks, guards Mattel/ECS `$xFFF` paged-slot lookups with a 16-bit `paged_block_mask`, and backs flat 64K-word cartridge storage with `Box<[u16; 65536]>`. | No console device (STIC, Intellivoice, RAM, PSG, EXEC ROM, GROM, or GRAM) resides at or above `$4000`; `< $4000` decoding is untouched; `paged_block_mask` has bit `block` set for every slot added via `add_paged_block`. |

## Scope and intentional exclusions

EXEC ROM (`try_exec_trap`), GROM, and per-instruction `tick_audio` were intentionally left
untouched to avoid any EXEC/GROM behavior risk or audio-sampling phase shift.

## Measured results

Measured on Linux x86-64 (`AMD Ryzen 9 5950X`, `taskset -c 4`, release build, `--quiet`, 3
alternating rounds, 3,600 frames per title; bit-exact `compare` and `reload` verified over 2,400
frames per title with 0 diffs across all 10 titles):

| Game | Baseline (`f74a022`) | Optimized (`bd2862d`) | Speedup | Ratio |
|---|---:|---:|---:|---:|
| Astrosmash | 85.2 us/f | 40.6 us/f | 2.100x | 0.476x |
| Night Stalker | 88.9 us/f | 40.2 us/f | 2.213x | 0.452x |
| TRON Deadly Discs | 80.7 us/f | 34.0 us/f | 2.375x | 0.421x |
| BurgerTime | 83.7 us/f | 37.2 us/f | 2.248x | 0.445x |
| Utopia | 72.4 us/f | 24.9 us/f | 2.907x | 0.344x |
| Bump 'n' Jump | 93.5 us/f | 45.8 us/f | 2.043x | 0.490x |
| Shark! Shark! | 84.0 us/f | 36.5 us/f | 2.304x | 0.434x |
| Demon Attack | 120.8 us/f | 65.0 us/f | 1.858x | 0.538x |
| River Raid | 108.9 us/f | 58.0 us/f | 1.876x | 0.533x |
| Space Battle | 81.9 us/f | 34.9 us/f | 2.345x | 0.426x |
| **Summary (10 titles)** | **min 1.858x** | **median 2.231x / max 2.907x** | **2.210x geomean** | **0.4526x (-54.74%)** |

Hardware counters (`perf stat -e instructions:u`): **-53.22% user instructions (geometric mean)**
across the 10-title suite.

The gain is universal across the library (every measured title gained at least 1.86x with zero
regressions).
