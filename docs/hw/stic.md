# STIC video chip (AY-3-8900)

The Standard Television Interface Chip (AY-3-8900) generates the Intellivision's `160×96` logical
playfield (rendered at `320×192` active pixels inside a `352×224` RGBA8 framebuffer with a 16-pixel
border so half-card MOB vertical resolution and horizontal smooth scrolling render accurately).

## Display modes

- **Color Stack mode** (selected by reading `$0021`, EXEC boot default):
  - Each BACKTAB word (`$0200–$02EF`, 20 columns × 12 rows) selects a 6-bit GROM/GRAM card (256
    GROM or 64 GRAM), a 4-bit foreground color (`0–15`), and bit 13 (`advance`) to increment the
    4-entry Color Stack pointer (`$0028–$002B`).
  - **Colored Squares sub-mode** (`bit 12 = 1`, `bit 11 = 0`): divides the 8×8 card into four 4×4
    quadrants, each with a 3-bit color (`0–6`, or `7` for the current Color Stack color).
- **Foreground/Background mode** (selected by writing `$0021`):
  - Each BACKTAB word specifies a 3-bit foreground color (`0–7`), a 4-bit background color (`0–15`),
    and a 6-bit card index (GROM 0–63 or GRAM 0–63).

## Moving Objects (MOBs)

Eight hardware sprites (`MOB 0–7`), configured via `$0000–$0017`:

- **X register (`$0000–$0007`):** X coordinate (`0–255`), visibility (`VISB`, bit 9), interaction
  enable (`INTR`, bit 8), and 2× horizontal stretch (`XSIZE`, bit 10).
- **Y register (`$0008–$000F`):** Y coordinate (`0–127`), half-card vertical resolution (`YRES`,
  bit 7), 2×/4× vertical scaling (`YSIZE2` bit 8, `YSIZE4` bit 9), and `XFLIP`/`YFLIP` (bits
  10–11).
- **Attribute register (`$0010–$0017`):** 4-bit color, GROM/GRAM select, card number, and behind-BG
  priority (`PRIO`, bit 13).
- **Collision registers (`$0018–$001F`):** 10-bit flags for MOB-to-MOB (`bits 0–7`, self-bit
  always 0), MOB-to-Background (`bit 8`), and MOB-to-Border (`bit 9`), accumulated during frame
  rendering for interacting (`INTR = 1`) MOBs.

## Display enable, delay, and blanked-screen access

- Games must write `$0020` during VBlank every frame to enable active display.
- Horizontal/vertical scroll delays (`$0030–$0031`, 0–7 pixels) and Border Extension (`$0032`, left
  column and top row masking) shift and clip the playfield cleanly.
- When active display is enabled (`$0020` written on the previous VBlank), STIC registers, GROM,
  and GRAM are locked out during active display. When the screen is blanked, the STIC does not
  fetch video memory and CPU access to STIC registers, GROM, and GRAM is unrestricted.

## Palette and GROM

- 16-color palette (`crates/ivemu-core/src/palette.rs`) derived from the GI AY-3-8915 color
  specification.
- 256-card 8×8 GROM (`crates/ivemu-core/src/grom.rs`) drawn from scratch in Rust: cards 0–95
  cover standard ASCII, and cards 96–255 provide clean geometric, line, and sprite tiles matched
  to their documented roles.

## Sources and gaps

- Implemented in `crates/ivemu-core/src/stic.rs` from General Instrument's AY-3-8900 datasheet
  and public Intellivision hardware documentation.
- Frame rendering occurs once per frame from VBlank-latched registers rather than per-scanline.
