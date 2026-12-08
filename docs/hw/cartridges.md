# Cartridges and memory maps

Intellivision cartridges do not carry a standardized file header when dumped as raw `.int` / `.bin`
16-bit big-endian ROM images; different PCBs map 4K/8K ROM blocks across `$4800–$FFFF`.

## Supported formats

Implemented in `crates/ivemu-core/src/cartridge.rs`:

- **`.rom` (Intellicart / Cuttle Cart 3):** detected automatically by header magic (`$A8`, `$41`,
  or `$61`) regardless of filename extension; parses explicit segment tables, page attributes
  (readable, writable, 8-bit narrow, bank-switched), and CRC fields.
- **`.bin` / `.int` with companion `.cfg`:** parses `[mapping]` (including `PAGE n` Mattel/ECS
  banked slots) and `[memattr]` (`RAM 8` / `RAM 16`) sections.
- **Raw `.int` / `.bin` (and `.zip` containing one):** uses structural PCB layout inference with
  zero game titles or hashes:
  - Evaluates standard 4K, 6K, 8K, 12K, 16K, and 24K+ Intellivision PCB candidates (Mattel,
    Atarisoft `$6000–$7FFF` / `$D000–$EFFF + $7000–$7FFF`, INTV Corp `$5000–$6FFF + $9000–$AFFF`,
    and 24K `$5000–$6FFF + $9000–$AFFF + $D000–$DFFF + $F000–$FFFF`).
  - Scores each candidate strictly from ROM structure: `$5000` header pointer validity and title
    copyright year, `$7000` `DIS` direct-boot entry (rejecting repeated `0x0003` graphics data),
    CP1610 `J`/`JSR` (`$0004`) target coverage with per-segment self-reference bonuses, and
    `SDBD; MVII` 16-bit data pointer coverage.

## Bank switching and cartridge RAM

- **Intellicart banking (`$0040–$005F`):** 32 write-only bank-offset registers mapping 2K slices.
- **Mattel / ECS page flipping (`$xFFF`):** writing `$xA5y` to the top word of a 4K block (`$xFFF`)
  selects page `y` for that block.
- **Cartridge RAM (`$8800–$8FFF`):** 2 KB of 8-bit RAM enabled automatically on raw cartridges
  whose ROM does not occupy `$8800–$8FFF` (used by *USCF Chess*, *Triple Challenge*, and INTV
  Super Pro titles).

## Sources and gaps

- Format specifications from public Intellivision cartridge and Intellicart documentation.
- JLP flash save support and ECS-specific paged multi-bank layouts are planned for stage 2.
