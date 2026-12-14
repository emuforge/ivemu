# STIC video chip (AY-3-8900)

Implemented in `crates/ivemu-core/src/stic.rs`, `grom.rs`, and `palette.rs`. The Standard
Television Interface Chip (AY-3-8900) generates the Intellivision's `160x96` logical playfield,
rendered at `320x192` active pixels inside a `352x224` RGBA8 framebuffer (16 px border on all four
sides) so half-card MOB vertical resolution and horizontal smooth scrolling render accurately.

## Register map (`$0000..$003F`)

| Address | R/W | Name | Function |
|---|---|---|---|
| `$0000..$0007` | R/W | `MOB0..7 X` | X coordinate (`0..255`), `INTR` interaction (`bit 8`), `VISB` visibility (`bit 9`), `XSIZE` 2x width (`bit 10`) |
| `$0008..$000F` | R/W | `MOB0..7 Y` | Y coordinate (`0..127`), `YRES` 16-row double-card (`bit 7`), `YSIZE2` (`bit 8`), `YSIZE4` (`bit 9`), `XFLIP` (`bit 10`), `YFLIP` (`bit 11`) |
| `$0010..$0017` | R/W | `MOB0..7 A` | Foreground color (`bits 2:0` + `bit 12`), `GRAM` select (`bit 11`), card index (`bits 10:3`), behind-BG priority (`PRIO`, `bit 13`) |
| `$0018..$001F` | R/W | `MOB0..7 C` | Collision flags: MOB-to-MOB (`bits 7:0`, self bit always `0`), MOB-to-BG (`bit 8`), MOB-to-Border (`bit 9`) |
| `$0020` | R/W | `DISP_EN` | Writing any value during VBlank enables active display for the upcoming frame |
| `$0021` | R / W | `MODE` | Reading selects **Color Stack** mode; writing selects **Foreground/Background** mode |
| `$0028..$002B` | R/W | `CS0..CS3` | 4-entry Color Stack background colors (4-bit color `0..15`) |
| `$002C` | R/W | `BORDER` | 4-bit border color (`0..15`) |
| `$0030..$0031` | R/W | `DELAY_X`, `DELAY_Y` | Smooth playfield scroll offset (`0..7` logical pixels) |
| `$0032` | R/W | `BORDER_EXT` | Bit 0 masks left 8 logical columns; bit 1 masks top 8 logical rows into border color |

## Display modes

- **Color Stack mode** (read `$0021`, EXEC boot default): each 20x12 BACKTAB word (`$0200..$02EF`)
  selects a GROM (0..255) or GRAM (0..63) card, a 4-bit foreground color (`0..15`), and `bit 13`
  to advance the 4-entry Color Stack pointer (`CS0..CS3`). When `bit 12 = 1` and `bit 11 = 0`, the
  card renders in **Colored Squares** sub-mode (four 4x4 quadrants, each color `0..6` or `7` for
  the current Color Stack color).
- **Foreground/Background mode** (write `$0021`): each BACKTAB word carries a 3-bit foreground
  color (`0..7`), a 4-bit background color (`0..15`), and a 6-bit card index (GROM 0..63 or GRAM
  0..63).

## Step-by-step walkthrough: VBlank handshake, rendering, and collisions

1. At frame cycle `0`, `Stic::start_vblank()` raises `INTRM` and clears `display_enabled_next`.
2. During VBlank Period 1 (`0..2,900` cycles), the game's ISR updates MOB registers (`$0000..$0017`),
   clears collision latches (`$0018..$001F`), and writes `$0020` to keep the screen on. During
   VBlank Period 2 (`0..3,796` cycles), it updates GRAM tiles (`$3800..$39FF`).
3. At cycle `3,796`, `Stic::end_vblank()` snapshots STIC registers and commits
   `display_enabled_next`. If `$0020` was written, active display locks out CPU reads/writes to
   STIC, GROM, and GRAM until the next VBlank; if `$0020` was not written (blanked screen), CPU
   access remains unrestricted (used by loaders writing large GRAM batches).
4. At frame end, `render_stic_frame()` draws BACKTAB with `DELAY_X`/`DELAY_Y` and `BORDER_EXT`,
   evaluates all 8 MOBs (honoring half-card vertical resolution, `YSIZE2`/`YSIZE4`/`YRES`, flips,
   and `PRIO`), and accumulates pixel-accurate MOB-MOB, MOB-BG, and MOB-Border collision bits into
   `$0018..$001F` for the next VBlank ISR.

## Palette and original 256-card GROM

- 16-color standard palette (`crates/ivemu-core/src/palette.rs`) derived from the GI AY-3-8915
  color specification; `apps/ivemu` adds `Vibrant`, `Muted`, and custom `.pal` file overrides.
- Original 256-card 8x8 GROM (`crates/ivemu-core/src/grom.rs`): cards `0..95` provide ASCII text,
  and cards `96..255` provide clean geometric, line, slope, corner, and sprite tiles authored from
  scratch in Rust.

## Sources

- **General Instrument Corporation**, *AY-3-8900 STIC Data Sheet* and public Intellivision STIC
  hardware documentation.

## Known gaps and guesses

- Frame rendering runs once per frame from VBlank-latched registers rather than per-scanline
  (safe while display is enabled because hardware locks STIC registers during active display).
- Upper GROM cards (`96..255`) are original artwork matched to documented geometric/sprite roles
  rather than Mattel's copyrighted bitmaps.
