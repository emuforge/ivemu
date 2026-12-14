# Savestates

ivemu supports deterministic full-console savestates through `Console::save_state` and
`Console::load_state` (`crates/ivemu-core/src/lib.rs`). The standalone app provides ten slots per
game (`F2` save, `F4` load, `F6`/`F7` select slot) with thumbnail pictures and `--state N|FILE`
startup loading.

## File envelope and encoding

All state serialization uses forge's `forge-state` crate (`StateIo` and `Stateful`): values are
little-endian and unpadded, sequences carry their length, and section framing records a 4-byte
ASCII tag, a version number, and a byte length.

- **Raw core state (`Console::save_state` / libretro / Wasm):** returns the uncompressed
  `StateIo` section stream directly.
- **Standalone `.state` slot files (`forge-app`):** wrapped by `forge_state::pack` with the
  8-byte magic `EMUFORG\x01`, followed by a `FILE` (v1) header section naming `"ivemu"`, the
  game's SHA-1 ID, and a 64-bit FNV-1a integrity checksum of the core payload.
  `forge_state::unpack` rejects files belonging to another emulator, another game, or damaged
  bytes before passing the payload to `Console::load_state`.

## Ordered section contents (`IVEM`, version 2)

`Console::save_state` writes one top-level `IVEM` section (`STATE_VERSION = 2`) containing nine
ordered state blocks:

| Order | Block / Type | Owning crate | Contents |
|---|---|---|---|
| 0 | Section header `IVEM` (v2) | `ivemu-core` | Framed `forge-state` section envelope |
| 1 | `Cp1610` | `iv-cp1610` | `R0..R7`, status flags (`S`, `Z`, `O`, `C`, `I`, `D`), interruptibility flag, halted state |
| 2 | `Cartridge` | `ivemu-core` | Intellicart bank registers (`$0040..$005F`), Mattel/ECS page registers, 8-bit cart RAM (`$8800..$8FFF` / `$D000..$D3FF`) |
| 3 | `Stic` | `ivemu-core` | Active region (`NTSC`/`PAL`), STIC registers (`$0000..$003F`), latched display registers, display-enable latch, `INTRM` state, Color Stack / FG-BG mode, border/delay latches |
| 4 | `Psg` (`Chip::Ay38914`) | `forge-ym2149` | PSG registers `R0..R15`, tone/noise/envelope counters, noise LFSR, envelope step, port A/B latches |
| 5 | `Intellivoice` | `ivemu-core` | SPB640 64-entry 10-bit FIFO, SP0256-012 LPC-12 filter state, pitch/noise excitation state, `LRQ` busy counter |
| 6 | Console RAM & GRAM | `ivemu-core` | 240 B Scratchpad RAM (`$0100..$01EF`), 352 words System RAM (`$0200..$035F`, including BACKTAB), 512 B GRAM (`$3800..$39FF`) |
| 7 | `ExecState` | `ivemu-core` | Built-in EXEC boot phase, parsed header state, RNG state, sound/music sequencer state, timer/scheduler state |
| 8 | `Input` | `ivemu-core` | Latched left and right hand-controller states |
| 9 | Bus timing | `ivemu-core` | `in_vblank1`, `in_vblank`, `total_cycles`, `audio_accum` |

Not stored in a savestate: cartridge ROM bytes, built-in EXEC ROM and GROM tables, host gamepad
bindings, and app-level extras (`Color Palette`, `Overscan Crop`, `Audio Low-Pass Filter`,
`Swap Controllers`, `Keypad Opacity`).

## Save and load protocol

1. **Transactional load:** `Console::load_state` clones the live `Console` into `probe`, reads
   `IVEM` (v2) into `probe`, and checks `io.failed()`. If any field or section header fails, the
   live console is left untouched.
2. **Header MOB-offset refresh:** Inside `Bus::state`, loading re-reads the 8 per-MOB GRAM offset
   words (`hdr_base + $14..$1B`) from the live cartridge header so `ExecState` stays synchronized
   with the loaded cartridge.
3. **Immediate re-render:** On a successful load, `Console::load_state` calls
   `self.bus.render_stic_frame()` so the `352x224` framebuffer immediately reflects restored STIC,
   BACKTAB, and GRAM contents before the next frame executes.
4. **App state reset:** `apps/ivemu` resets both on-screen keypad overlays and the audio low-pass
   filter state after loading a state.

## Versioning and testing

- `STATE_VERSION` is currently `2` (`crates/ivemu-core/src/lib.rs`). Any layout change bumps
  `STATE_VERSION` (and should retain compatibility or split sub-sections).
- Unit tests in `crates/ivemu-core/src/lib.rs` verify save/load roundtrips, while
  `ivemu-dev reload GAME N` and `ivemu-lab steady GAME --seconds 10` verify bit-for-bit
  determinism across mid-run reloads.

## Limitations

- `IVEM` currently packs all subsystems into one section rather than independent per-subsystem
  versioned sections, and does not yet have a `shape_hash` snapshot unit test (tracked in
  [Status](status.md#commandments-not-kept-yet)).
- States saved with a different `Region` (`NTSC` vs `PAL`) or `Intellivoice` configuration should
  match the active console settings.
