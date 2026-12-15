//! Intellivision cartridge loader, memory map, and bank switching.
//!
//! Supports:
//! - Intellicart / Cuttle Cart 3 `.rom` format (detected by magic byte `0xA8`, `0x41`, or `0x61`
//!   regardless of file extension), including 256-word memory-attribute flags and `$0040`–`$005F`
//!   Intellicart bank-switching.
//! - Raw big-endian 16-bit `.int` and `.bin` images, optionally paired with a `.cfg` file
//!   (`[mapping]` and `[memattr]` sections).
//! - `.zip` archives containing any of the above (preferring an Intellicart `.rom` or `.bin`+`.cfg`
//!   pair when an archive has multiple files).
//! - Structural PCB map selection for raw `.int`/`.bin` images without a `.cfg`: scores standard
//!   Mattel/INTV PCB layouts by checking how many `$5000`-segment `J`/`JSR` target addresses and
//!   header pointers land inside mapped ROM.
//! - Mattel/ECS `$xFFF` page-flipping bank switching (`write($xFFF, $xA5p)` selects 4K page `p`
//!   for block `$x000`–`$xFFF`) and optional cartridge RAM (`$8800`–`$8FFF` / `$D000`–`$D3FF` when
//!   declared or left unmapped by ROM).
#![forbid(unsafe_code)]

use forge_state::{StateIo, Stateful};

/// Errors returned while loading a cartridge image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The file is empty, too short, or not a valid Intellivision cartridge.
    InvalidFormat(String),
    /// A ZIP archive could not be read or contained no cartridge image.
    Archive(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidFormat(msg) => write!(f, "invalid Intellivision cartridge: {msg}"),
            Self::Archive(msg) => write!(f, "invalid archive: {msg}"),
        }
    }
}

impl std::error::Error for Error {}

/// Memory access flags for a 256-word (`$0100`) page of the 64K address space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PageAttr {
    readable: bool,
    writable: bool,
    narrow8: bool,
    banked: bool,
}

/// A Mattel/ECS `$xFFF`-paged 4K block (`page -> [u16; 4096]`).
#[derive(Clone, Debug)]
struct PagedSlot {
    /// High nibble `0..=15` (`$x000..=$xFFF`).
    block: u8,
    /// Currently selected page index (`0..=15`).
    active_page: u8,
    /// Pages present (up to 16 pages of 4096 words each).
    pages: Vec<(u8, Vec<u16>)>,
}

/// Loaded Intellivision cartridge.
#[derive(Clone, Debug)]
pub struct Cartridge {
    /// Flat 64K-word storage backing fixed ROM, Intellicart bank image, and cartridge RAM.
    mem: Box<[u16; 65536]>,
    /// Per-256-word-page attributes (`256` pages covering `$0000..=$FFFF`).
    attrs: [PageAttr; 256],
    /// Intellicart bank-switch registers (`$0040..=$005F`, 32 × 2K-word regions).
    icart_banks: [u8; 32],
    /// Whether Intellicart bank-switching registers (`$0040..=$005F`) are active.
    icart_enabled: bool,
    /// Optional Mattel/ECS `$xFFF` page-switched 4K blocks.
    paged_slots: Vec<PagedSlot>,
    /// Bitmask of 4K blocks (`1 << (addr >> 12)`) that have Mattel/ECS page switching.
    paged_block_mask: u16,
    /// Number of 16-bit ROM words loaded from the image (for diagnostics).
    rom_words: usize,
    /// Human-readable description of the detected memory layout.
    layout_name: &'static str,
}

impl Cartridge {
    /// Loads a cartridge from raw file bytes (`.int`, `.bin`, `.rom`, or `.zip`).
    ///
    /// # Errors
    /// Returns [`Error`] if the image is malformed or unsupported.
    pub fn load(data: &[u8]) -> Result<Self, Error> {
        Self::load_with_cfg(data, None)
    }

    /// Loads a cartridge from raw file bytes with an optional `.cfg` text string.
    ///
    /// # Errors
    /// Returns [`Error`] if the image or configuration is malformed.
    pub fn load_with_cfg(data: &[u8], cfg: Option<&str>) -> Result<Self, Error> {
        if data.len() >= 4 && &data[..4] == b"PK\x03\x04" {
            return Self::load_zip(data);
        }
        if is_intellicart_rom(data) {
            return Self::load_intellicart(data);
        }
        Self::load_raw_bin(data, cfg)
    }

    /// Loads the best cartridge entry from a `.zip` archive (plus optional `.cfg`).
    fn load_zip(data: &[u8]) -> Result<Self, Error> {
        let archive = forge_zip::Archive::open(data).map_err(Error::Archive)?;

        let mut cfg_text: Option<String> = None;
        let mut rom_entry: Option<Vec<u8>> = None;
        let mut bin_entry: Option<Vec<u8>> = None;

        for (i, entry) in archive.entries().iter().enumerate() {
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().to_ascii_lowercase();
            // Reject absurdly large entries (> 2 MiB) before allocating.
            if entry.size() > 2 * 1024 * 1024 {
                continue;
            }
            let buf = archive.read_entry(i, 2 * 1024 * 1024).map_err(Error::Archive)?;

            if name.ends_with(".cfg") {
                if let Ok(s) = String::from_utf8(buf) {
                    cfg_text = Some(s);
                }
            } else if name.ends_with(".rom") || is_intellicart_rom(&buf) {
                rom_entry = Some(buf);
            } else if (name.ends_with(".int") || name.ends_with(".bin") || name.ends_with(".itv"))
                && bin_entry.is_none()
            {
                bin_entry = Some(buf);
            }
        }

        if let Some(rom) = rom_entry {
            return Self::load_intellicart(&rom);
        }
        if let Some(bin) = bin_entry {
            return Self::load_raw_bin(&bin, cfg_text.as_deref());
        }
        Err(Error::Archive("no .int, .bin, or .rom file found in archive".into()))
    }

    /// Parses an Intellicart / Cuttle Cart 3 `.rom` image (`0xA8`, `0x41`, or `0x61`).
    fn load_intellicart(data: &[u8]) -> Result<Self, Error> {
        if data.len() < 3 {
            return Err(Error::InvalidFormat("truncated .rom header".into()));
        }
        let seg_count = usize::from(data[1]);
        if data[2] != !data[1] {
            return Err(Error::InvalidFormat("segment count complement mismatch in .rom".into()));
        }

        let mut cart = Self::empty("Intellicart .rom");
        let mut pos = 3usize;
        let mut total_words = 0usize;

        for _ in 0..seg_count {
            if pos + 2 > data.len() {
                return Err(Error::InvalidFormat("truncated .rom segment header".into()));
            }
            let lo_page = usize::from(data[pos]);
            let hi_page = usize::from(data[pos + 1]);
            pos += 2;
            if hi_page < lo_page {
                return Err(Error::InvalidFormat("inverted .rom segment bounds".into()));
            }
            let pages = hi_page - lo_page + 1;
            let words = pages * 256;
            let bytes = words * 2;
            if pos + bytes + 2 > data.len() {
                return Err(Error::InvalidFormat("truncated .rom segment payload".into()));
            }
            let base = lo_page * 256;
            for w in 0..words {
                let hi = data[pos + w * 2];
                let lo = data[pos + w * 2 + 1];
                cart.mem[base + w] = u16::from_be_bytes([hi, lo]);
            }
            for attr in &mut cart.attrs[lo_page..=hi_page] {
                attr.readable = true;
            }
            total_words += words;
            // Skip 2-byte segment CRC16.
            pos += bytes + 2;
        }

        // Optional 16-byte access-attribute table (2 bits per 2K region = 32 regions? Actually
        // 16 bytes = 64 nibble pairs for 2K regions: 4 flags per 2K region -> 32 regions * 4 bits
        // = 16 bytes) + 32-byte fine-address table + 2-byte CRC.
        if pos + 16 <= data.len() {
            // 16 bytes: 4-bit access flags for each of the 32 2K-word regions ($0000..$FFFF).
            // Bit 0 = Read, Bit 1 = Write, Bit 2 = Narrow (8-bit), Bit 3 = Bank-switched.
            for region in 0..32usize {
                let byte = data[pos + (region / 2)];
                let nib = if region % 2 == 0 { byte & 0x0F } else { byte >> 4 };
                let readable = (nib & 0x01) != 0;
                let writable = (nib & 0x02) != 0;
                let narrow8 = (nib & 0x04) != 0;
                let banked = (nib & 0x08) != 0;
                if banked {
                    cart.icart_enabled = true;
                }
                let start_page = region * 8;
                for attr in &mut cart.attrs[start_page..start_page + 8] {
                    *attr = PageAttr { readable, writable, narrow8, banked };
                }
            }
            // Initialize default bank registers so each 2K region maps to itself at power-on.
            for (r, reg) in cart.icart_banks.iter_mut().enumerate() {
                *reg = (r * 8) as u8;
            }
        }

        cart.rom_words = total_words;
        Ok(cart)
    }

    /// Loads a raw big-endian `.int` / `.bin` image, using `.cfg` if given or structural PCB map
    /// inference otherwise.
    fn load_raw_bin(data: &[u8], cfg: Option<&str>) -> Result<Self, Error> {
        if data.len() < 512 || !data.len().is_multiple_of(2) {
            return Err(Error::InvalidFormat(format!(
                "unexpected binary length {} bytes",
                data.len()
            )));
        }
        let words: Vec<u16> =
            data.as_chunks::<2>().0.iter().map(|&c| u16::from_be_bytes(c)).collect();

        if let Some(cfg_str) = cfg
            && let Ok(cart) = Self::apply_cfg(&words, cfg_str)
        {
            return Ok(cart);
        }

        Ok(Self::infer_pcb_map(&words))
    }

    /// Applies an explicit `.cfg` `[mapping]` and `[memattr]` specification.
    fn apply_cfg(words: &[u16], cfg: &str) -> Result<Self, Error> {
        let mut cart = Self::empty("CFG mapped");
        let mut section = "";
        let mut mapped_any = false;

        for raw_line in cfg.lines() {
            let line = raw_line.split(';').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = &line[1..line.len() - 1];
                continue;
            }
            if section.eq_ignore_ascii_case("mapping") {
                // Format: $src_lo - $src_hi = $dst [PAGE $p]
                let Some((lhs, rhs)) = line.split_once('=') else { continue };
                let Some((s_lo, s_hi)) = lhs.split_once('-') else { continue };
                let (Some(src_lo), Some(src_hi)) = (parse_hex_u32(s_lo), parse_hex_u32(s_hi))
                else {
                    continue;
                };
                let rhs_parts: Vec<&str> = rhs.split_whitespace().collect();
                let Some(dst) = rhs_parts.first().and_then(|s| parse_hex_u32(s)) else {
                    continue;
                };
                let page = if rhs_parts.len() >= 3 && rhs_parts[1].eq_ignore_ascii_case("PAGE") {
                    parse_hex_u32(rhs_parts[2]).map(|p| p as u8)
                } else {
                    None
                };
                let len = (src_hi.saturating_sub(src_lo) + 1) as usize;
                let src_start = src_lo as usize;
                if src_start >= words.len() {
                    continue;
                }
                let avail = len.min(words.len() - src_start);
                if let Some(p) = page {
                    let block = ((dst >> 12) & 0x0F) as u8;
                    let mut buf = vec![0xFFFFu16; 4096];
                    let off = (dst as usize) & 0x0FFF;
                    let copy_len = avail.min(4096 - off);
                    buf[off..off + copy_len]
                        .copy_from_slice(&words[src_start..src_start + copy_len]);
                    cart.add_paged_block(block, p, buf);
                } else {
                    cart.map_rom_slice(dst as u16, &words[src_start..src_start + avail]);
                }
                mapped_any = true;
            } else if section.eq_ignore_ascii_case("memattr") {
                // Format: $lo - $hi = RAM 8 | RAM 16 | ROM 16
                let Some((lhs, rhs)) = line.split_once('=') else { continue };
                let Some((a_lo, a_hi)) = lhs.split_once('-') else { continue };
                let (Some(lo), Some(hi)) = (parse_hex_u32(a_lo), parse_hex_u32(a_hi)) else {
                    continue;
                };
                let upper = rhs.to_ascii_uppercase();
                let is_ram = upper.contains("RAM");
                let is_narrow = upper.contains('8');
                let p0 = ((lo >> 8) as usize).min(255);
                let p1 = ((hi >> 8) as usize).min(255);
                for page in p0..=p1 {
                    if is_ram && !cart.attrs[page].readable {
                        let base = page * 256;
                        cart.mem[base..base + 256].fill(0);
                    }
                    let attr = &mut cart.attrs[page];
                    attr.readable = true;
                    attr.writable = is_ram;
                    attr.narrow8 = is_narrow;
                }
            }
        }

        if !mapped_any {
            return Err(Error::InvalidFormat("empty [mapping] in .cfg".into()));
        }
        cart.rom_words = words.len();
        Ok(cart)
    }

    /// Infers the standard Intellivision PCB memory map purely from ROM length and CP1610
    /// `J`/`JSR` target addresses in the image (no game names or hashes).
    fn infer_pcb_map(words: &[u16]) -> Self {
        let len = words.len();

        type PcbCandidate<'a> = (&'a str, &'a [(usize, u16, usize)]);
        // Candidate PCB layouts: (name, list of (file_word_offset, cpu_addr, max_words)).
        let candidates: &[PcbCandidate<'_>] = if len <= 4096 {
            &[
                ("4K Mattel ($5000)", &[(0x0000, 0x5000, 0x1000)]),
                ("4K ($7000-$7FFF)", &[(0x0000, 0x7000, 0x1000)]),
            ]
        } else if len <= 6144 {
            &[
                ("6K Linear ($5000-$67FF)", &[(0x0000, 0x5000, 0x1800)]),
                ("6K Split ($5000, $D000)", &[(0x0000, 0x5000, 0x1000), (0x1000, 0xD000, 0x0800)]),
            ]
        } else if len <= 8192 {
            &[
                ("8K Mattel ($5000-$6FFF)", &[(0x0000, 0x5000, 0x2000)]),
                ("8K Split ($5000, $D000)", &[(0x0000, 0x5000, 0x1000), (0x1000, 0xD000, 0x1000)]),
                ("8K Split ($5000, $9000)", &[(0x0000, 0x5000, 0x1000), (0x1000, 0x9000, 0x1000)]),
                (
                    "8K Atarisoft ($5000, $7000)",
                    &[(0x0000, 0x5000, 0x1000), (0x1000, 0x7000, 0x1000)],
                ),
                (
                    "8K Diagnostic ($7000, $5000)",
                    &[(0x0000, 0x7000, 0x1000), (0x1000, 0x5000, 0x1000)],
                ),
                (
                    "8K Atarisoft ($D000, $7000)",
                    &[(0x0000, 0xD000, 0x1000), (0x1000, 0x7000, 0x1000)],
                ),
                ("8K Atarisoft ($6000-$7FFF)", &[(0x0000, 0x6000, 0x2000)]),
                ("8K 4800 ($4800-$67FF)", &[(0x0000, 0x4800, 0x2000)]),
            ]
        } else if len <= 12288 {
            &[
                (
                    "12K Mattel ($5000-$6FFF, $D000-$DFFF)",
                    &[(0x0000, 0x5000, 0x2000), (0x2000, 0xD000, 0x1000)],
                ),
                (
                    "12K ($5000-$6FFF, $8000-$8FFF)",
                    &[(0x0000, 0x5000, 0x2000), (0x2000, 0x8000, 0x1000)],
                ),
                (
                    "12K ($5000-$6FFF, $9000-$9FFF)",
                    &[(0x0000, 0x5000, 0x2000), (0x2000, 0x9000, 0x1000)],
                ),
                (
                    "12K ($5000-$6FFF, $F000-$FFFF)",
                    &[(0x0000, 0x5000, 0x2000), (0x2000, 0xF000, 0x1000)],
                ),
                (
                    "12K ($5000-$6FFF, $7000-$7FFF)",
                    &[(0x0000, 0x5000, 0x2000), (0x2000, 0x7000, 0x1000)],
                ),
                (
                    "12K Atarisoft ($D000-$EFFF, $7000-$7FFF)",
                    &[(0x0000, 0xD000, 0x2000), (0x2000, 0x7000, 0x1000)],
                ),
            ]
        } else if len <= 16384 {
            &[
                (
                    "16K Mattel ($5000-$6FFF, $D000-$DFFF, $F000-$FFFF)",
                    &[(0x0000, 0x5000, 0x2000), (0x2000, 0xD000, 0x1000), (0x3000, 0xF000, 0x1000)],
                ),
                (
                    "16K ($5000-$6FFF, $9000-$AFFF)",
                    &[(0x0000, 0x5000, 0x2000), (0x2000, 0x9000, 0x2000)],
                ),
                (
                    "16K ($5000-$6FFF, $D000-$EFFF)",
                    &[(0x0000, 0x5000, 0x2000), (0x2000, 0xD000, 0x2000)],
                ),
                (
                    "16K ($5000-$6FFF, $9000-$9FFF, $D000-$DFFF)",
                    &[(0x0000, 0x5000, 0x2000), (0x2000, 0x9000, 0x1000), (0x3000, 0xD000, 0x1000)],
                ),
                (
                    "16K ($5000-$6FFF, $7000-$7FFF, $D000-$DFFF)",
                    &[(0x0000, 0x5000, 0x2000), (0x2000, 0x7000, 0x1000), (0x3000, 0xD000, 0x1000)],
                ),
                (
                    "16K Atarisoft ($D000-$EFFF, $7000-$7FFF, $9000-$9FFF)",
                    &[(0x0000, 0xD000, 0x2000), (0x2000, 0x7000, 0x1000), (0x3000, 0x9000, 0x1000)],
                ),
                (
                    "16K Atarisoft ($D000-$EFFF, $7000-$7FFF, $F000-$FFFF)",
                    &[(0x0000, 0xD000, 0x2000), (0x2000, 0x7000, 0x1000), (0x3000, 0xF000, 0x1000)],
                ),
                (
                    "16K ($4800-$67FF, $D000-$DFFF, $F000-$FFFF)",
                    &[(0x0000, 0x4800, 0x2000), (0x2000, 0xD000, 0x1000), (0x3000, 0xF000, 0x1000)],
                ),
            ]
        } else {
            &[
                (
                    "24K ($5000-$6FFF, $9000-$BFFF, $D000-$DFFF)",
                    &[(0x0000, 0x5000, 0x2000), (0x2000, 0x9000, 0x3000), (0x5000, 0xD000, 0x1000)],
                ),
                (
                    "24K ($5000-$6FFF, $D000-$DFFF, $F000-$FFFF, $9000-$AFFF)",
                    &[
                        (0x0000, 0x5000, 0x2000),
                        (0x2000, 0xD000, 0x1000),
                        (0x3000, 0xF000, 0x1000),
                        (0x4000, 0x9000, 0x2000),
                    ],
                ),
                (
                    "24K ($5000-$6FFF, $9000-$AFFF, $D000-$DFFF, $F000-$FFFF)",
                    &[
                        (0x0000, 0x5000, 0x2000),
                        (0x2000, 0x9000, 0x2000),
                        (0x4000, 0xD000, 0x1000),
                        (0x5000, 0xF000, 0x1000),
                    ],
                ),
                (
                    "24K ($5000-$6FFF, $D000-$FFFF, $9000-$9FFF)",
                    &[(0x0000, 0x5000, 0x2000), (0x2000, 0xD000, 0x3000), (0x5000, 0x9000, 0x1000)],
                ),
            ]
        };

        let mut best_idx = 0usize;
        let mut best_score = i64::MIN;

        for (idx, &(_, segs)) in candidates.iter().enumerate() {
            // Small canonical tie-breaker for the primary Mattel standard layout (idx 0).
            let score = score_layout(words, segs) + if idx == 0 { 10 } else { 0 };
            if score > best_score {
                best_score = score;
                best_idx = idx;
            }
        }

        let (name, segs) = candidates[best_idx];
        let mut cart = Self::empty(name);
        for &(src_off, dst, max_words) in segs {
            if src_off >= words.len() {
                continue;
            }
            let count = max_words.min(words.len() - src_off);
            cart.map_rom_slice(dst, &words[src_off..src_off + count]);
        }

        // Standard Mattel / INTV cartridges that do not map ROM at $8800-$8FFF may use 2 KB of
        // 8-bit cartridge RAM there (Super Pro series, ECS carts), and Mattel Chess-PCB cartridges
        // (USCF Chess, Triple Challenge, Slap Shot) use 1 KB of 8-bit RAM at $D000-$D3FF when
        // $D000 is unmapped by ROM. Zero-initialize mapped RAM so power-on reads return $00.
        if !cart.attrs[0x88].readable {
            cart.mem[0x8800..0x9000].fill(0);
            for attr in &mut cart.attrs[0x88..=0x8F] {
                *attr = PageAttr { readable: true, writable: true, narrow8: true, banked: false };
            }
        }
        if !cart.attrs[0xD0].readable && references_addr_range(words, 0xD000, 0xD3FF) >= 2 {
            cart.mem[0xD000..0xD400].fill(0);
            for attr in &mut cart.attrs[0xD0..=0xD3] {
                *attr = PageAttr { readable: true, writable: true, narrow8: true, banked: false };
            }
        }

        cart.rom_words = words.len();
        cart
    }

    /// Creates an empty unmapped cartridge.
    fn empty(layout_name: &'static str) -> Self {
        let mem: Box<[u16; 65536]> =
            vec![0xFFFFu16; 65536].into_boxed_slice().try_into().expect("65536 words");
        Self {
            mem,
            attrs: [PageAttr::default(); 256],
            icart_banks: [0; 32],
            icart_enabled: false,
            paged_slots: Vec::new(),
            paged_block_mask: 0,
            rom_words: 0,
            layout_name,
        }
    }

    /// Maps a contiguous ROM slice starting at `base_addr`.
    fn map_rom_slice(&mut self, base_addr: u16, slice: &[u16]) {
        let base = usize::from(base_addr);
        for (i, &w) in slice.iter().enumerate() {
            let addr = base + i;
            if addr >= 65536 {
                break;
            }
            self.mem[addr] = w;
            self.attrs[addr >> 8].readable = true;
        }
    }

    /// Adds a Mattel/ECS `$xFFF`-paged 4K block.
    fn add_paged_block(&mut self, block: u8, page: u8, data: Vec<u16>) {
        if block < 16 {
            self.paged_block_mask |= 1u16 << block;
        }
        if let Some(slot) = self.paged_slots.iter_mut().find(|s| s.block == block) {
            slot.pages.push((page, data));
        } else {
            self.paged_slots.push(PagedSlot { block, active_page: 0, pages: vec![(page, data)] });
        }
    }

    /// Returns the number of 16-bit ROM words loaded.
    #[must_use]
    pub fn rom_words(&self) -> usize {
        self.rom_words
    }

    /// Returns the human-readable layout description.
    #[must_use]
    pub fn layout_name(&self) -> &'static str {
        self.layout_name
    }

    /// Returns `true` if the cartridge provides readable ROM or RAM at `addr`.
    #[inline]
    #[must_use]
    pub fn is_mapped(&self, addr: u16) -> bool {
        let block = (addr >> 12) as u8;
        if (self.paged_block_mask & (1u16 << block)) != 0
            && let Some(slot) = self.paged_slots.iter().find(|s| s.block == block)
        {
            return slot.pages.iter().any(|(p, _)| *p == slot.active_page);
        }
        self.attrs[usize::from(addr >> 8)].readable
    }

    #[cold]
    fn read_paged(&self, block: u8, addr: u16) -> Option<u16> {
        if let Some(slot) = self.paged_slots.iter().find(|s| s.block == block) {
            if let Some((_, data)) = slot.pages.iter().find(|(p, _)| *p == slot.active_page) {
                return Some(data[usize::from(addr & 0x0FFF)]);
            }
            return None;
        }
        None
    }

    /// Reads a 16-bit word from the cartridge, returning `None` if unmapped.
    #[inline]
    #[must_use]
    pub fn read(&self, addr: u16) -> Option<u16> {
        let block = (addr >> 12) as u8;
        if (self.paged_block_mask & (1u16 << block)) != 0 {
            return self.read_paged(block, addr);
        }
        let attr = self.attrs[usize::from(addr >> 8)];
        if !attr.readable {
            return None;
        }
        let target = if self.icart_enabled && attr.banked {
            let reg = self.icart_banks[usize::from(addr >> 11)];
            ((usize::from(reg) << 8) + usize::from(addr & 0x07FF)) & 0xFFFF
        } else {
            usize::from(addr)
        };
        let val = self.mem[target];
        Some(if attr.narrow8 { val & 0x00FF } else { val })
    }

    /// Writes a 16-bit word to cartridge RAM or bank-switch registers.
    pub fn write(&mut self, addr: u16, value: u16) {
        // Intellicart bank-switch registers at $0040-$005F.
        if self.icart_enabled && (0x0040..=0x005F).contains(&addr) {
            // $0040..$004F control even 2K regions (0, 2, ..., 30); $0050..$005F control odd.
            let nibble = usize::from(addr & 0x000F);
            let odd = usize::from((addr & 0x0010) != 0);
            self.icart_banks[nibble * 2 + odd] = (value & 0x00FF) as u8;
            return;
        }

        // Mattel/ECS page-flipping at $xFFF: write $xA5p selects page p for block $x000..$xFFF.
        if (addr & 0x0FFF) == 0x0FFF && !self.paged_slots.is_empty() {
            let block = (addr >> 12) as u8;
            if (value & 0xFFF0) == ((u16::from(block) << 12) | 0x0A50) {
                let page = (value & 0x000F) as u8;
                if let Some(slot) = self.paged_slots.iter_mut().find(|s| s.block == block) {
                    slot.active_page = page;
                }
                return;
            }
        }

        let attr = self.attrs[usize::from(addr >> 8)];
        if !attr.writable {
            return;
        }
        let target = if attr.banked && self.icart_enabled {
            let reg = self.icart_banks[usize::from(addr >> 11)];
            ((usize::from(reg) << 8) + usize::from(addr & 0x07FF)) & 0xFFFF
        } else {
            usize::from(addr)
        };
        self.mem[target] = if attr.narrow8 { value & 0x00FF } else { value };
    }
}

impl Stateful for Cartridge {
    fn state(&mut self, io: &mut StateIo) {
        // Save mutable cartridge state: bank registers, paged active pages, and writable RAM pages.
        self.icart_banks.state(io);
        for slot in &mut self.paged_slots {
            slot.active_page.state(io);
        }
        for page in 0..256usize {
            if self.attrs[page].writable {
                let base = page * 256;
                for w in &mut self.mem[base..base + 256] {
                    w.state(io);
                }
            }
        }
    }
}

/// Checks if raw file bytes start with an Intellicart / CC3 `.rom` header.
fn is_intellicart_rom(data: &[u8]) -> bool {
    data.len() >= 5 && matches!(data[0], 0xA8 | 0x41 | 0x61) && data[2] == !data[1]
}

/// Parses a hex integer with optional `$` or `0x` prefix.
fn parse_hex_u32(s: &str) -> Option<u32> {
    let t = s.trim().trim_start_matches('$').trim_start_matches("0x").trim_start_matches("0X");
    u32::from_str_radix(t, 16).ok()
}

/// Scores how well a candidate PCB layout fits `words` by checking:
/// 1. Whether `$5000` header pointers (`$5004–$5005` start, `$500A–$500B` title) land in mapped ROM.
/// 2. How many CP1610 `J`/`JSR` (`0x0004`) instructions across the image target addresses in
///    mapped upper ROM segments (`addr >= 0x4800`) versus unmapped space.
fn score_layout(words: &[u16], segs: &[(usize, u16, usize)]) -> i64 {
    let mut mapped = [false; 256];
    let mut img = vec![0xFFFFu16; 65536];
    for &(src_off, dst, max_words) in segs {
        if src_off >= words.len() {
            continue;
        }
        let count = max_words.min(words.len() - src_off);
        let base = usize::from(dst);
        for i in 0..count {
            let a = base + i;
            if a < 65536 {
                img[a] = words[src_off + i];
                mapped[a >> 8] = true;
            }
        }
    }

    let mut score: i64 = 0;

    // Check for a $7000 direct-boot entry sequence (e.g. `DIS` = 0x0003 followed by a non-DIS
    // instruction, avoiding false positives on repeated 0x03 graphics data at $7000).
    if mapped[0x70] && (img[0x7000] & 0x03FF) == 0x0003 && (img[0x7001] & 0x03FF) != 0x0003 {
        score += 120;
    }

    // Check EXEC cartridge header at $5000: all 6 bidecle pointers ($5000..$500B).
    let mut has_valid_5000_title = false;
    if mapped[0x50] {
        for &(hdr_addr, weight) in &[
            (0x5000usize, 15i64), // MOB pic base
            (0x5002, 15),         // Process table
            (0x5004, 60),         // Program start address (MAIN)
            (0x5006, 15),         // BG pic base
            (0x5008, 15),         // GRAM pic base
            (0x500A, 40),         // Title string
        ] {
            let ptr = (img[hdr_addr] & 0xFF) | ((img[hdr_addr + 1] & 0xFF) << 8);
            if ptr >= 0x4800 {
                if mapped[usize::from(ptr >> 8)] {
                    score += weight;
                } else {
                    score -= weight;
                }
            }
        }
        // Check that the title string at $500A starts with a plausible copyright year (70..=110)
        // and printable ASCII characters.
        let title = usize::from((img[0x500A] & 0xFF) | ((img[0x500B] & 0xFF) << 8));
        if title >= 0x4800 && title + 3 < 65536 && mapped[title >> 8] {
            let yr = img[title] & 0xFF;
            let c1 = img[title + 1] & 0xFF;
            if (70..=110).contains(&yr) && (c1 == 0 || (0x20..=0x7E).contains(&c1)) {
                score += 50;
                has_valid_5000_title = true;
            }
        }
    }

    // Real EXEC jumps directly to $7000 before checking $5000 whenever $7000 is mapped. A ROM with
    // a valid Mattel $5000 title header must not accidentally map non-boot data (such as speech or
    // graphics banks) at $7000 unless $7000 genuinely begins with a direct-boot `DIS` sequence.
    if has_valid_5000_title && mapped[0x70] && (img[0x7000] & 0x03FF) != 0x0003 {
        score -= 150;
    }

    // Scan all mapped ROM words for CP1610 3-word J/JSR (0x0004) targets and `SDBD; MVII`
    // 16-bit data pointers >= $4800, rewarding both global mapping and local self-references
    // within the containing segment (which disambiguates permuted multi-block ROMs).
    for &(src_off, dst, max_words) in segs {
        if src_off >= words.len() {
            continue;
        }
        let count = max_words.min(words.len() - src_off);
        let end = src_off + count;
        let seg_start = usize::from(dst);
        let seg_end = seg_start + count;
        let mut i = src_off;
        while i + 2 < end {
            let w0 = words[i] & 0x03FF;
            if w0 == 0x0004 {
                let w1 = words[i + 1] & 0x03FF;
                let w2 = words[i + 2] & 0x03FF;
                let target = ((w1 & 0x00FC) << 8) | w2;
                if target >= 0x4800 {
                    if mapped[usize::from(target >> 8)] {
                        score += 3;
                        let t = usize::from(target);
                        if (seg_start..seg_end).contains(&t) {
                            score += 2;
                        }
                    } else {
                        score -= 4;
                    }
                }
                i += 3;
            } else if w0 == 0x0001
                && i + 3 < end
                && (0x02B8..=0x02BF).contains(&(words[i + 1] & 0x03FF))
            {
                let ptr = (words[i + 2] & 0x00FF) | ((words[i + 3] & 0x00FF) << 8);
                if ptr >= 0x4800 {
                    if mapped[usize::from(ptr >> 8)] {
                        score += 2;
                    } else {
                        score -= 1;
                    }
                }
                i += 4;
            } else {
                i += 1;
            }
        }
    }

    score
}

/// Counts structural CP1610 code references (`SDBD; MVII #imm16`, direct `MVO`, or direct `MVI`)
/// targeting `[lo, hi]` across a raw cartridge ROM image.
fn references_addr_range(words: &[u16], lo: u16, hi: u16) -> usize {
    let mut hits = 0usize;
    let mut i = 0usize;
    while i < words.len() {
        let w0 = words[i] & 0x03FF;
        if w0 == 0x0001
            && i + 3 < words.len()
            && (0x02B8..=0x02BF).contains(&(words[i + 1] & 0x03FF))
        {
            let ptr = (words[i + 2] & 0x00FF) | ((words[i + 3] & 0x00FF) << 8);
            if (lo..=hi).contains(&ptr) {
                hits += 1;
            }
            i += 4;
        } else if ((0x0240..=0x0247).contains(&w0) || (0x0280..=0x0287).contains(&w0))
            && i + 1 < words.len()
        {
            let addr = words[i + 1];
            if (lo..=hi).contains(&addr) {
                hits += 1;
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_4k_cart_maps_at_5000() {
        let mut raw = vec![0u8; 8192];
        raw[0] = 0x01;
        raw[1] = 0x23;
        let cart = Cartridge::load(&raw).unwrap();
        assert_eq!(cart.read(0x5000), Some(0x0123));
        assert_eq!(cart.read(0x4000), None);
    }

    #[test]
    fn cfg_maps_custom_segments_and_ram() {
        let raw = [0x00, 0x42].repeat(4096);
        let cfg = "[mapping]\n$0000 - $0FFF = $5000\n[memattr]\n$8800 - $8FFF = RAM 8\n";
        let mut cart = Cartridge::load_with_cfg(&raw, Some(cfg)).unwrap();
        assert_eq!(cart.read(0x5000), Some(0x0042));
        cart.write(0x8805, 0x12AB);
        assert_eq!(cart.read(0x8805), Some(0x00AB));
    }

    #[test]
    fn intellicart_rom_parses_segments() {
        // 1 segment at page 0x50..=0x50 (256 words = 512 bytes)
        let mut rom = vec![0xA8, 1, !1, 0x50, 0x50];
        for i in 0u16..256 {
            rom.extend_from_slice(&i.to_be_bytes());
        }
        rom.extend_from_slice(&[0x00, 0x00]); // CRC placeholder
        let cart = Cartridge::load(&rom).unwrap();
        assert_eq!(cart.read(0x5000), Some(0));
        assert_eq!(cart.read(0x50FF), Some(255));
        assert_eq!(cart.read(0x6000), None);
    }

    #[test]
    fn pcb_inference_maps_7000_diag_8000_ecs_and_avoids_false_7000_on_mattel_carts() {
        // 4K diagnostic ROM jumping inside $7000-$7FFF maps at $7000.
        let mut diag = vec![0u16; 4096];
        for i in 0..10 {
            diag[i * 3] = 0x0004;
            diag[i * 3 + 1] = 0x0170;
            diag[i * 3 + 2] = 0x0010;
        }
        let diag_bytes: Vec<u8> = diag.iter().flat_map(|w| w.to_be_bytes()).collect();
        let diag_cart = Cartridge::load(&diag_bytes).unwrap();
        assert!(diag_cart.is_mapped(0x7000));
        assert!(!diag_cart.is_mapped(0x5000));

        // 12K ROM with valid Mattel $5000 title header and $8000 calls in chunk 2 maps $8000.
        let mut ecs12 = vec![0u16; 12288];
        ecs12[0x0004] = 0x20;
        ecs12[0x0005] = 0x50;
        ecs12[0x000A] = 0x30;
        ecs12[0x000B] = 0x50;
        ecs12[0x0030] = 82; // 1982
        ecs12[0x0031] = u16::from(b'M');
        for i in 0..12 {
            ecs12[0x2000 + i * 3] = 0x0004;
            ecs12[0x2000 + i * 3 + 1] = 0x0180;
            ecs12[0x2000 + i * 3 + 2] = 0x0010;
        }
        let ecs12_bytes: Vec<u8> = ecs12.iter().flat_map(|w| w.to_be_bytes()).collect();
        let ecs12_cart = Cartridge::load(&ecs12_bytes).unwrap();
        assert!(ecs12_cart.is_mapped(0x5000));
        assert!(ecs12_cart.is_mapped(0x8000));
        assert!(!ecs12_cart.is_mapped(0x7000));

        // 12K Mattel ROM whose speech data chunk has stray $7000 jump-like words stays on $D000.
        let mut mattel12 = vec![0u16; 12288];
        mattel12[0x0004] = 0x20;
        mattel12[0x0005] = 0x50;
        mattel12[0x000A] = 0x30;
        mattel12[0x000B] = 0x50;
        mattel12[0x0030] = 82; // 1982
        mattel12[0x0031] = u16::from(b'B');
        for i in 0..4 {
            mattel12[0x0100 + i * 3] = 0x0004;
            mattel12[0x0100 + i * 3 + 1] = 0x0170;
            mattel12[0x0100 + i * 3 + 2] = 0x0010;
        }
        let mattel12_bytes: Vec<u8> = mattel12.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mattel12_cart = Cartridge::load(&mattel12_bytes).unwrap();
        assert!(mattel12_cart.is_mapped(0xD000));
        assert!(!mattel12_cart.is_mapped(0x7000));
    }

    #[test]
    fn pcb_inference_maps_zeroed_8800_and_d000_cart_ram() {
        // Plain 8K cart without $D000 references gets zero-initialized $8800 RAM, not $D000 RAM.
        let plain = vec![0u16; 8192];
        let plain_bytes: Vec<u8> = plain.iter().flat_map(|w| w.to_be_bytes()).collect();
        let plain_cart = Cartridge::load(&plain_bytes).unwrap();
        assert_eq!(plain_cart.read(0x8800), Some(0x0000));
        assert_eq!(plain_cart.read(0xD000), None);

        // 8K cart with direct MVO/MVI and SDBD MVII references to $D000-$D3FF gets 1 KB 8-bit RAM.
        let mut chess = vec![0u16; 8192];
        chess[0x0100] = 0x0240; // MVO R0, $D008
        chess[0x0101] = 0xD008;
        chess[0x0102] = 0x0001; // SDBD
        chess[0x0103] = 0x02B9; // MVII #$D30D, R1
        chess[0x0104] = 0x000D;
        chess[0x0105] = 0x00D3;
        let chess_bytes: Vec<u8> = chess.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut chess_cart = Cartridge::load(&chess_bytes).unwrap();
        assert_eq!(chess_cart.read(0xD008), Some(0x0000));
        chess_cart.write(0xD008, 0x125A);
        assert_eq!(chess_cart.read(0xD008), Some(0x005A));
        assert_eq!(chess_cart.read(0xD400), None);
    }

    #[test]
    fn paged_block_mask_routes_paged_blocks_and_preserves_unpaged_fast_path() {
        let mut cart = Cartridge::empty("paged-test");
        cart.map_rom_slice(0x5000, &[0x1234, 0x5678]);
        let mut page0 = vec![0x0000u16; 4096];
        let mut page1 = vec![0x0000u16; 4096];
        page0[0x0010] = 0x0AAA;
        page1[0x0010] = 0x0BBB;
        cart.add_paged_block(0xF, 0, page0);
        cart.add_paged_block(0xF, 1, page1);

        assert_eq!(cart.paged_block_mask, 1u16 << 0xF);
        assert_eq!(cart.read(0x5000), Some(0x1234));
        assert_eq!(cart.read(0x6000), None);
        assert!(cart.is_mapped(0xF010));
        assert_eq!(cart.read(0xF010), Some(0x0AAA));

        // Flip block $F to page 1 via $FA51 write to $FFFF.
        cart.write(0xFFFF, 0xFA51);
        assert_eq!(cart.read(0xF010), Some(0x0BBB));
        // Unmapped page 2 returns None.
        cart.write(0xFFFF, 0xFA52);
        assert!(!cart.is_mapped(0xF010));
        assert_eq!(cart.read(0xF010), None);
    }
}
