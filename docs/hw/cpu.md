# CP1610 CPU and memory map

The Intellivision uses the General Instrument CP1610 (a cost-reduced CP1600): a 16-bit
microprocessor whose instruction opcodes are 10 bits wide (`$000–$3FF`), matching the 10-bit
width of the Executive ROM and original Mattel cartridge ROMs.

## Registers and flags

- Eight 16-bit general registers `R0`–`R7`:
  - `R4`, `R5`: auto-incrementing pointers on indirect memory instructions (`@R4`, `@R5`).
  - `R6`: stack pointer (`PSHR` writes at `R6` then increments; `PULR` decrements then reads).
  - `R7`: program counter (`PC`).
- Status flags: Sign (`S`), Zero (`Z`), Overflow (`O`), Carry (`C`), Interrupt Enable (`I`), and
  Double-Byte Data prefix (`D`, set for one instruction by `SDBD`).

## Notable ISA details

- **`SDBD` (`$0001`):** causes the next indirect or immediate memory read to fetch two sequential
  low bytes (little-endian 16-bit value, advancing `R4`/`R5`/`R7` by 2).
- **No-borrow Carry on `SUB`/`CMP`:** `C = 1` when `dst >= src` (no borrow).
- **Backward branches:** target is `PC_after_disp + !disp` (`PC - disp - 1`), whereas forward
  branches compute `PC_after_disp + disp`.
- **Right shifts and `SWAP`:** `SWAP`, `SLR`, `SAR`, `RRC`, and `SARC` set the Sign flag from
  bit 7 of the result (matching GI's CP1600 manual).
- **Interruptibility:** `SDBD`, `EIS`, `DIS`, `JSRD`/`JD`, `JSRE`/`JE`, shifts, and `MVO`
  suppress interrupt acceptance until after the following interruptible instruction completes.
  Taking `INTRM` pushes `R7` onto `R6`, clears `I`, and jumps to `$1004`.

## Console memory map

| Range | Width | Device |
|---|---|---|
| `$0000–$003F` | 14-bit | STIC (AY-3-8900) registers |
| `$0040–$005F` | 16-bit | Intellicart bank-switching registers (write-only when enabled) |
| `$0080–$0081` | 16-bit | Intellivoice (SP0256 `$0080`, SPB640 FIFO `$0081`) |
| `$0100–$01EF` | 8-bit | Scratchpad RAM (240 bytes) |
| `$01F0–$01FF` | 8-bit | AY-3-8914 PSG registers and controller I/O ports |
| `$0200–$035F` | 16-bit | System RAM (352 words: `$0200–$02EF` BACKTAB, `$02F0–$035F` stack/EXEC RAM) |
| `$1000–$1FFF` | 10-bit | Executive ROM (our built-in open-source EXEC replacement) |
| `$3000–$37FF` | 8-bit | GROM (256 × 8-byte characters, 2 KB) |
| `$3800–$39FF` | 8-bit | GRAM (64 × 8-byte writable tiles, 512 B; mirrored to `$3FFF`) |
| `$4800–$FFFF` | 10–16-bit | Cartridge ROM and optional 8-bit cart RAM (`$8800–$8FFF`) |

## Sources and gaps

- Implemented in `crates/iv-cp1610/src/lib.rs` and `crates/ivemu-core/src/bus.rs` from General
  Instrument's *Series 1600 Microprocessor Data Manual* (1975) and public Intellivision memory-map
  documentation.
- Cycle counts follow GI's manual, without modeling STIC per-scanline `BUSRQ` cycle stealing.
