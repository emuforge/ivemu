# Cartridges and memory maps

Implemented in `crates/ivemu-core/src/cartridge.rs`. Raw Intellivision `.int`/`.bin` cartridge
images carry no file header; different PCB types map 4K/8K ROM slices across `$4800..$FFFF`.

## Supported formats

| Format | Detection | How memory segments are mapped |
|---|---|---|
| `.rom` (Intellicart / Cuttle Cart 3) | Header magic `$A8`, `$41`, or `$61` (regardless of extension) | Explicit segment table, page read/write/8-bit/bank-switched attributes, and header CRCs |
| `.bin` / `.int` + `.cfg` | Companion `.cfg` alongside ROM or inside `.zip` | Parses `[mapping]` (including `PAGE n` Mattel/ECS paged blocks) and `[memattr]` (`RAM 8` / `RAM 16`) |
| Raw `.int` / `.bin` (bare or in `.zip`) | No `.rom` header or `.cfg` | Structural PCB layout inference (no game title or hash lookup) |

### Structural PCB layout inference

For headerless `.int`/`.bin` images, `Cartridge::load` scores candidate standard PCB layouts
(Mattel 4K/6K/8K/12K/16K, Atarisoft `$6000..$7FFF` / `$D000..$EFFF + $7000..$7FFF`, INTV Corp
`$5000..$6FFF + $9000..$AFFF`, and 24K `$5000..$6FFF + $9000..$AFFF + $D000..$DFFF + $F000..$FFFF`)
purely from ROM structure:

- `$5000` EXEC header pointer validity and plausible copyright year.
- `$7000` direct-boot `DIS` entry (rejecting repeated `0x0003` graphics data).
- CP1610 `J`/`JSR` (`$0004`) target coverage with per-segment self-reference weighting.
- `SDBD; MVII` 16-bit data pointer coverage into mapped segments.

## Bank switching and cartridge RAM

- **Intellicart banking (`$0040..$005F`):** 32 write-only registers setting per-2K bank offsets.
- **Mattel / ECS page flipping (`$xFFF`):** writing `$xA5y` to the top word of a 4K block
  (`$4FFF`, `$5FFF`, ..., `$FFFF`) switches that 4K block to page `y`.
- **8-bit Cartridge RAM (`$8800..$8FFF` and `$D000..$D3FF`):** 2 KB at `$8800..$8FFF` (and 1 KB at
  `$D000..$D3FF`) automatically enabled on raw cartridges whose ROM does not occupy those ranges
  (used by *USCF Chess*, *Triple Challenge*, and INTV Super Pro / late titles).

## Step-by-step walkthrough: Mattel/ECS `$xFFF` page flip

1. A multi-page cartridge executes `MVII #$FA51, R0; MVO R0, $FFFF` to switch the `$F000..$FFFF`
   4K block from page `0` to page `1`.
2. `Bus::write` forwards `$FFFF` to `Cartridge::write`. Seeing `(addr & 0x0FFF) == 0x0FFF` and
   `(value & 0xFFF0) == ((addr & 0xF000) | 0x0A50)`, `Cartridge` updates the active page number
   for slot `$F` to `value & 0x000F` (`1`).
3. Subsequent instruction fetches and reads from `$F000..$FFFF` read page `1` until another
   `$FA5y` write occurs. Active page numbers are saved inside the `IVEM` savestate section.

## Title identification

`ivemu-core::lab::identify` and `apps/ivemu-libretro` hash the unpacked `.int`/`.bin`/`.rom`
payload bytes with lowercase SHA-1.

## Sources

- Public Intellivision cartridge, `.cfg`, and Intellicart `.rom` format documentation.

## Known gaps and guesses

- JLP flash save cartridges and ECS-specific paged multi-bank layouts are deferred to stage 2.
- Raw headerless homebrew ROMs with non-standard custom memory maps should ship with a `.cfg` or
  be packaged as `.rom`.
