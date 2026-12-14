# CP1610 CPU and memory map

Implemented from scratch in `crates/iv-cp1610/src/lib.rs` and `crates/ivemu-core/src/bus.rs`.
The Intellivision uses the General Instrument CP1610 (a cost-reduced CP1600): a 16-bit
microprocessor whose instruction opcodes are 10 bits wide (`$000..$3FF`), matching the 10-bit
width of the Executive ROM and original Mattel cartridge ROMs.

## Registers and flags

- **Eight 16-bit general registers (`R0`..`R7`):**
  - `R0`..`R3`: general-purpose accumulators and scratch registers.
  - `R4`, `R5`: auto-incrementing pointers on indirect memory instructions (`MVI@`, `MVO@`,
    `ADD@`, `SUB@`, `CMP@`, `AND@`, `XOR@`); `R5` is also the standard link register for `JSR`.
  - `R6`: stack pointer (`PSHR` writes at `R6` then increments; `PULR` decrements then reads).
  - `R7`: program counter (`PC`).
- **Status flags (`S`, `Z`, `O`, `C`, `I`, `D`):** Sign, Zero, Overflow, Carry, Interrupt Enable
  (`EIS`/`DIS`), and Double-Byte Data prefix (`D`, set for one instruction by `SDBD`). `GSWD` and
  `RSWD` pack/unpack `S Z O C` in the upper nibble of the low byte (mirrored into the upper byte).

## Notable ISA details

- **`SDBD` (`$0001`):** causes the next immediate or indirect read (`MVII`, `MVI@`, `ADD@`, etc.)
  to read two consecutive low 8-bit words and assemble them into a little-endian 16-bit value,
  advancing `R4`/`R5`/`R7` by 2.
- **No-borrow Carry on `SUB`/`CMP`:** `C = 1` when `dst >= src` (no borrow).
- **Branch displacement:** forward branches (`bit 5 = 0`) compute `PC_after_disp + disp`;
  backward branches (`bit 5 = 1`) compute `PC_after_disp + !disp` (`PC - disp - 1`).
- **Right shifts and `SWAP`:** `SWAP`, `SLR`, `SAR`, `RRC`, and `SARC` set the Sign flag from
  bit 7 of the result (per GI's CP1600 manual).
- **Interruptibility:** `SDBD`, `EIS`, `DIS`, `JSRD`/`JD`, `JSRE`/`JE`, shifts, and `MVO`
  suppress `INTRM` until after the next interruptible instruction completes. Accepting `INTRM`
  pushes `R7` onto `R6`, clears `I`, acknowledges the interrupt (`IAK`), and vectors to `$1004`.

## Console memory map

| Range | Width | Device |
|---|---|---|
| `$0000..$003F` | 14-bit | STIC (AY-3-8900) registers |
| `$0040..$005F` | 16-bit | Intellicart bank-switching registers (write-only when enabled) |
| `$0080..$0081` | 16-bit | Intellivoice (SP0256 `$0080`, SPB640 FIFO `$0081`) |
| `$0100..$01EF` | 8-bit | Scratchpad RAM (240 bytes; ISR vector at `$0100/$0101`, EXEC state) |
| `$01F0..$01FF` | 8-bit | AY-3-8914 PSG registers and controller I/O ports (`$01FE`/`$01FF`) |
| `$0200..$035F` | 16-bit | System RAM (352 words: `$0200..$02EF` BACKTAB, `$02F0..$035F` stack & EXEC RAM) |
| `$1000..$1FFF` | 10-bit | Built-in EXEC ROM (native CP1610 ISR wrapper + trapped Rust routines) |
| `$3000..$37FF` | 8-bit | GROM (256 x 8-byte characters, 2 KB) |
| `$3800..$39FF` | 8-bit | GRAM (64 x 8-byte writable tiles, 512 B; mirrored to `$3FFF`) |
| `$4800..$FFFF` | 10..16-bit | Cartridge ROM and optional 8-bit cart RAM (`$8800..$8FFF`, `$D000..$D3FF`) |

## Step-by-step walkthrough: `SDBD` double-byte read and `INTRM` deferral

1. A cartridge fetches `SDBD` (`$0001`), which sets flag `D = 1` and marks the CPU
   non-interruptible for the next instruction.
2. Even if STIC's `INTRM` is pending, the CPU executes the following `MVII` or `MVI@ R4, R0`
   before checking interrupts. Because `D = 1`, the CPU reads the low 8 bits of the first word
   (`lo`), increments `R7`/`R4`, reads the low 8 bits of the second word (`hi`), combines
   `(hi << 8) | lo`, and clears `D = 0`.
3. Once that interruptible instruction finishes, `Cp1610` checks `I && bus.intrm()`, pushes `R7`
   to `R6`, clears `I`, acknowledges the STIC, and jumps to `$1004`.

## Sources

- **General Instrument Corporation**, *Series 1600 Microprocessor System (CP-1600) Users Manual*
  (May 1975).
- Public Intellivision memory-map documentation.

## Known gaps and guesses

- Instruction cycle counts follow GI's manual, without modeling STIC per-scanline `BUSRQ` DMA
  cycle stealing during active display.
- `SIN` (software interrupt) and external `BUSAK` / `TCI` pins are not used by retail
  Intellivision cartridges.
