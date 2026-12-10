//! Developer-only firmware comparison (`--features firmware`), off by default and excluded from
//! all published builds.
//!
//! Watches the original Intellivision EXEC ROM (from a dump of the developer's own console) only
//! where it meets the game via `forge-firmware` (`guides/firmware.md`), plus library-wide
//! 3000-frame sweep and per-game screenshot/audio diff tools for expanding our built-in EXEC.
#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::thread;

use forge_firmware::{Call, Known, Memory, Options, Register, Watched, Write};
use ivemu_core::{AUDIO_RATE, Bus, Console, Controller, Disc, HEIGHT, Input, Settings, WIDTH};

/// Known-good Intellivision EXEC ROM SHA-1 hashes (facts only, no ROM bytes).
pub const KNOWN_EXEC_DUMPS: &[Known] = &[
    Known {
        sha1: "5a65b922b562cb1f57dab51b73151283f0e20c7a",
        name: "Intellivision Executive ROM (World)",
    },
    Known {
        sha1: "507120a557188022d275478642041f8665f97e29",
        name: "Intellivision II Executive ROM",
    },
    Known {
        sha1: "b7ccb38b881d7f8426cd6f1f8a7aabbd31784fc5",
        name: "Intellivision ECS EXEC-BASIC ROM (24 KB, not base EXEC)",
    },
];

/// Known-good Intellivision GROM SHA-1 hashes (facts only, no ROM bytes).
pub const KNOWN_GROM_DUMPS: &[Known] = &[Known {
    sha1: "f9608bb4ad1cfe3640d02844c7ad8e0bcd974917",
    name: "Intellivision Graphics ROM (GROM)",
}];

/// Known-good Intellivoice SP0256-012 RESROM SHA-1 hashes (facts only, no ROM bytes).
pub const KNOWN_IVOICE_DUMPS: &[Known] = &[Known {
    sha1: "618563e512ff5665183664f52270fa9606c9d289",
    name: "Intellivoice SP0256-012 RESROM",
}];

/// Identifies a firmware dump by SHA-1 without reading or printing its bytes.
pub fn cmd_identify_firmware(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("usage: ivemu-dev identify-firmware <dump.bin>");
        return ExitCode::FAILURE;
    };
    let Ok(bytes) = fs::read(path) else {
        eprintln!("cannot read {path}");
        return ExitCode::FAILURE;
    };
    let all: Vec<Known> = KNOWN_EXEC_DUMPS
        .iter()
        .chain(KNOWN_GROM_DUMPS)
        .chain(KNOWN_IVOICE_DUMPS)
        .copied()
        .collect();
    match forge_firmware::identify(&bytes, &all) {
        Ok(name) => println!("{name} ({} bytes)", bytes.len()),
        Err(sha1) => println!("unknown dump: sha1={sha1} ({} bytes)", bytes.len()),
    }
    ExitCode::SUCCESS
}

/// Loads an 8 KB Intellivision EXEC ROM dump into 4096 10-bit words (auto-detecting big-endian
/// vs little-endian word layout from the unused top 6 bits of each 10-bit word).
fn load_exec_rom(path: &Path) -> Result<Box<[u16; 4096]>, String> {
    let bytes =
        fs::read(path).map_err(|e| format!("cannot read EXEC dump {}: {e}", path.display()))?;
    if bytes.len() != 8192 {
        return Err(format!(
            "EXEC dump {} is {} bytes, expected 8192 bytes (4096 words)",
            path.display(),
            bytes.len()
        ));
    }
    let pairs = bytes.as_chunks::<2>().0;
    let be_clean = pairs.iter().all(|c| (c[0] & 0xFC) == 0);
    let le_clean = pairs.iter().all(|c| (c[1] & 0xFC) == 0);
    let big_endian = be_clean || !le_clean;
    let mut rom = Box::new([0u16; 4096]);
    for (dst, pair) in rom.iter_mut().zip(pairs) {
        let w = if big_endian {
            u16::from_be_bytes([pair[0], pair[1]])
        } else {
            u16::from_le_bytes([pair[0], pair[1]])
        };
        *dst = w & 0x03FF;
    }
    Ok(rom)
}

/// Loads a 2 KB Intellivision GROM dump.
fn load_grom(path: &Path) -> Result<Box<[u8; 2048]>, String> {
    let bytes =
        fs::read(path).map_err(|e| format!("cannot read GROM dump {}: {e}", path.display()))?;
    if bytes.len() != 2048 {
        return Err(format!(
            "GROM dump {} is {} bytes, expected 2048 bytes",
            path.display(),
            bytes.len()
        ));
    }
    let mut grom = Box::new([0u8; 2048]);
    grom.copy_from_slice(&bytes);
    Ok(grom)
}

/// Checks whether `path` is inside any git repository work tree (reports and dumps from runs with
/// original firmware must stay strictly outside all repositories).
fn in_repository(path: &Path) -> bool {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|d| d.join(path)).unwrap_or_else(|_| path.to_path_buf())
    };
    let mut cur = Some(abs.as_path());
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            return true;
        }
        cur = dir.parent();
    }
    false
}

/// Encodes a scripted high-frame Intellivision input sequence covering title skip, player/level/
/// speed keypad prompts, Enter/Clear, multi-directional disc movement, and action buttons across
/// up to 3000+ frames.
pub fn sweep_input(frame: usize) -> Input {
    let mut left = Controller::default();
    let mut right = Controller::default();

    // Phase 1 (frames 0..300): leave title screen and navigate common startup prompts
    // ("Players?", "Level?", "Speed?", "Press Disc/Enter").
    if (20..28).contains(&frame) {
        left.action_top = true;
    } else if (50..58).contains(&frame)
        || (110..118).contains(&frame)
        || (170..178).contains(&frame)
    {
        left.keypad = 1 << 0; // Key 1
    } else if (80..88).contains(&frame) || (140..148).contains(&frame) {
        left.keypad = 1 << 11; // Enter
    } else if (200..215).contains(&frame) {
        left.disc = Disc::E;
    } else if (230..238).contains(&frame) {
        left.action_top = true;
    } else if (255..263).contains(&frame) {
        right.keypad = 1 << 0; // P2 Key 1 (for 2-player startup prompts)
    } else if (275..283).contains(&frame) {
        right.keypad = 1 << 11; // P2 Enter
    } else if frame >= 300 {
        // Repeating 360-frame gameplay/navigation cycle exercising disc directions, action
        // buttons, keypad keys, and periodic game-over restarts.
        let phase = (frame - 300) % 360;
        match phase {
            0..=30 => left.disc = Disc::E,
            31..=38 => {
                left.disc = Disc::E;
                left.action_top = true;
            }
            45..=75 => left.disc = Disc::N,
            76..=83 => {
                left.disc = Disc::N;
                left.action_left = true;
            }
            90..=120 => left.disc = Disc::W,
            121..=128 => {
                left.disc = Disc::W;
                left.action_right = true;
            }
            135..=165 => left.disc = Disc::S,
            166..=173 => left.action_top = true,
            180..=205 => left.disc = Disc::Ne,
            210..=235 => left.disc = Disc::Sw,
            245..=253 => left.keypad = 1 << 0,  // Key 1
            265..=273 => left.keypad = 1 << 11, // Enter
            285..=293 => left.keypad = 1 << 1,  // Key 2
            305..=313 => left.action_top = true,
            320..=340 => {
                left.disc = Disc::Se;
                right.disc = Disc::W;
                right.action_top = true;
            }
            _ => {}
        }
    }

    Input { left, right }
}

/// Packs `Input` into `u32` for `forge-firmware::compare`.
fn pack_input(input: Input) -> u32 {
    let disc_id = match input.left.disc {
        Disc::Neutral => 0u32,
        Disc::S => 1,
        Disc::Sse => 2,
        Disc::Se => 3,
        Disc::Ese => 4,
        Disc::E => 5,
        Disc::Ene => 6,
        Disc::Ne => 7,
        Disc::Nne => 8,
        Disc::N => 9,
        Disc::Nnw => 10,
        Disc::Nw => 11,
        Disc::Wnw => 12,
        Disc::W => 13,
        Disc::Wsw => 14,
        Disc::Sw => 15,
        Disc::Ssw => 16,
    };
    let mut bits = disc_id;
    if input.left.action_top {
        bits |= 1 << 5;
    }
    if input.left.action_left {
        bits |= 1 << 6;
    }
    if input.left.action_right {
        bits |= 1 << 7;
    }
    bits |= u32::from(input.left.keypad & 0x0FFF) << 8;
    // Pack P2 essentials in bits 20..25.
    if input.right.action_top {
        bits |= 1 << 20;
    }
    if input.right.disc == Disc::W {
        bits |= 1 << 21;
    }
    if (input.right.keypad & (1 << 0)) != 0 {
        bits |= 1 << 22;
    }
    if (input.right.keypad & (1 << 11)) != 0 {
        bits |= 1 << 23;
    }
    bits
}

/// Unpacks `u32` back into `Input`.
fn unpack_input(bits: u32) -> Input {
    let disc = match bits & 0x1F {
        1 => Disc::S,
        2 => Disc::Sse,
        3 => Disc::Se,
        4 => Disc::Ese,
        5 => Disc::E,
        6 => Disc::Ene,
        7 => Disc::Ne,
        8 => Disc::Nne,
        9 => Disc::N,
        10 => Disc::Nnw,
        11 => Disc::Nw,
        12 => Disc::Wnw,
        13 => Disc::W,
        14 => Disc::Wsw,
        15 => Disc::Sw,
        16 => Disc::Ssw,
        _ => Disc::Neutral,
    };
    let left = Controller {
        disc,
        action_top: (bits & (1 << 5)) != 0,
        action_left: (bits & (1 << 6)) != 0,
        action_right: (bits & (1 << 7)) != 0,
        keypad: ((bits >> 8) & 0x0FFF) as u16,
    };
    let mut right = Controller::default();
    if (bits & (1 << 20)) != 0 {
        right.action_top = true;
    }
    if (bits & (1 << 21)) != 0 {
        right.disc = Disc::W;
    }
    if (bits & (1 << 22)) != 0 {
        right.keypad |= 1 << 0;
    }
    if (bits & (1 << 23)) != 0 {
        right.keypad |= 1 << 11;
    }
    Input { left, right }
}

/// Wrapper implementing `forge_firmware::Watched` for the Intellivision CP1610 + EXEC.
///
/// The CP1610 stack (`R6`) grows upward in System RAM (`$02F1..=$031C`), while `forge-firmware`
/// expects a downward-growing stack. We expose `sp()` as `(0x0400 - R6) * 2` and present the
/// stack slice `$02F1..=$031C` reversed in byte order so dead stack frames below the game's
/// stack pointer are automatically ignored.
#[derive(Clone)]
pub struct Intellivision {
    /// Underlying console instance.
    pub console: Console,
    /// VBlank end cycle for the active frame.
    vblank_end: u64,
}

impl Intellivision {
    /// Converts CP1610 `R6` into `forge-firmware`'s downward-growing byte-addressed stack space.
    fn inverted_sp(r6: u16) -> u32 {
        0x0400u32.saturating_sub(u32::from(r6)) * 2
    }
}

impl Watched for Intellivision {
    fn begin_frame(&mut self, input: u32) -> u64 {
        let (vblank_end, frame_end) = self.console.begin_frame(unpack_input(input));
        self.vblank_end = vblank_end;
        frame_end
    }

    fn end_frame(&mut self) {
        self.console.end_frame();
    }

    fn step(&mut self) -> bool {
        self.console.step_in_frame(self.vblank_end)
    }

    fn cycles(&self) -> u64 {
        self.console.bus.total_cycles
    }

    fn frame_cycles(&self) -> u64 {
        u64::from(self.console.bus.stic.region.cycles_per_frame())
    }

    fn pc(&self) -> u32 {
        u32::from(self.console.cpu.pc())
    }

    fn sp(&self) -> u32 {
        Self::inverted_sp(self.console.cpu.sp())
    }

    fn in_firmware(&self, address: u32) -> bool {
        (0x1000..=0x1FFF).contains(&address)
    }

    fn entered(&self, from: u32) -> Option<Call> {
        let pc = self.console.cpu.pc();
        if (0x1000..=0x1FFF).contains(&from) || !(0x1000..=0x1FFF).contains(&pc) {
            return None;
        }
        // Ignore the hardware VBlank ISR wrapper ($1004..$101D), which is native CP1610 code.
        if (0x1004..=0x101D).contains(&pc) {
            return None;
        }
        // Only treat explicit calls/jumps from cartridge code (`J`/`JSR`/`MVII #$1xxx, R7`) as
        // entries, not `JR R5` / `PULR R7` returns back into EXEC's dispatch loop.
        let op = self.console.bus.peek(from as u16) & 0x03FF;
        if op != 0x0004 && op != 0x02BF {
            return None;
        }
        let sp = Self::inverted_sp(self.console.cpu.sp());
        // `$17C0` pushes 6 words (12 bytes) and `$17C1` pushes 5 words (10 bytes) before returning
        // via `JR R5`; adjust `back` so `forge-firmware` recognizes their immediate return.
        let back = match pc {
            0x17C0 => sp.saturating_sub(12),
            0x17C1 => sp.saturating_sub(10),
            _ => sp,
        };
        Some(Call { entry: u32::from(pc), from, back })
    }

    fn registers(&self) -> Vec<Register> {
        let cpu = &self.console.cpu;
        let word = |name, value: u16| Register {
            name,
            value: u64::from(value),
            bytes: 2,
            compared: 0xFFFF,
        };
        vec![
            word("R0", cpu.r[0]),
            word("R1", cpu.r[1]),
            word("R2", cpu.r[2]),
            word("R3", cpu.r[3]),
            word("R4", cpu.r[4]),
            word("R5", cpu.r[5]),
            Register { name: "SW", value: u64::from(cpu.status_byte()), bytes: 1, compared: 0xF0 },
            Register { name: "I", value: u64::from(cpu.flag_i), bytes: 1, compared: 0x01 },
        ]
    }

    fn take_registers(&mut self, from: &Self) {
        let src = &from.console.cpu;
        let dst = &mut self.console.cpu;
        dst.r[0..=5].copy_from_slice(&src.r[0..=5]);
        dst.flag_s = src.flag_s;
        dst.flag_z = src.flag_z;
        dst.flag_o = src.flag_o;
        dst.flag_c = src.flag_c;
        dst.flag_i = src.flag_i;
    }

    fn memories(&self) -> Vec<Memory<'_>> {
        let bus = &self.console.bus;
        // BACKTAB ($0200..=$02EF, 240 words = 480 bytes LE).
        let mut backtab = Vec::with_capacity(240 * 2);
        for &w in &bus.system_ram[0..240] {
            backtab.extend_from_slice(&w.to_le_bytes());
        }
        // EXEC & game System RAM variables ($031D..=$035F, 67 words = 134 bytes LE).
        let mut sysvars = Vec::with_capacity(67 * 2);
        for &w in &bus.system_ram[0x011D..0x0160] {
            sysvars.extend_from_slice(&w.to_le_bytes());
        }
        // Reversed CP1610 stack region ($02F1..=$031C, 44 words = 88 bytes) mapped into
        // downward-growing space starting at `(0x0400 - 0x031D) * 2`.
        let mut stack = Vec::with_capacity(44 * 2);
        for addr in (0x02F1..=0x031Cu16).rev() {
            let w = bus.system_ram[usize::from(addr - 0x0200)];
            stack.extend_from_slice(&w.to_le_bytes());
        }
        // STIC registers ($0000..=$003F, 64 words = 128 bytes LE).
        let mut stic = Vec::with_capacity(64 * 2);
        for &w in &bus.stic.regs {
            stic.extend_from_slice(&w.to_le_bytes());
        }
        // PSG registers ($01F0..=$01FF, 16 bytes).
        let mut psg = Vec::with_capacity(16);
        for reg in 0..16u8 {
            psg.push(bus.psg.read(reg));
        }

        vec![
            Memory {
                name: "scratch",
                base: 0x0100,
                bytes: Cow::Borrowed(&bus.scratch_ram),
                stack: false,
                followed: true,
            },
            Memory {
                name: "backtab",
                base: 0x0200,
                bytes: Cow::Owned(backtab),
                stack: false,
                followed: true,
            },
            Memory {
                name: "sysvars",
                base: 0x031D,
                bytes: Cow::Owned(sysvars),
                stack: false,
                followed: true,
            },
            Memory {
                name: "stack",
                base: (0x0400 - 0x031D) * 2,
                bytes: Cow::Owned(stack),
                stack: true,
                followed: false,
            },
            Memory {
                name: "gram",
                base: 0x3800,
                bytes: Cow::Borrowed(&bus.gram),
                stack: false,
                followed: true,
            },
            Memory {
                name: "stic",
                base: 0x0000,
                bytes: Cow::Owned(stic),
                stack: false,
                followed: false,
            },
            Memory {
                name: "psg",
                base: 0x01F0,
                bytes: Cow::Owned(psg),
                stack: false,
                followed: false,
            },
        ]
    }

    fn take_memory(&mut self, name: &str, from: &Self) {
        match name {
            "scratch" => self.console.bus.scratch_ram = from.console.bus.scratch_ram,
            "backtab" => {
                self.console.bus.system_ram[0..240]
                    .copy_from_slice(&from.console.bus.system_ram[0..240]);
            }
            "sysvars" => {
                self.console.bus.system_ram[0x011D..0x0160]
                    .copy_from_slice(&from.console.bus.system_ram[0x011D..0x0160]);
            }
            "gram" => self.console.bus.gram = from.console.bus.gram,
            _ => {}
        }
    }

    fn note_reads(&mut self) {
        self.console.bus.exec_reads = Some(Vec::new());
    }

    fn take_reads(&mut self) -> Vec<u32> {
        let mut out = Vec::new();
        for addr in self.console.bus.exec_reads.take().unwrap_or_default() {
            let word = self.console.bus.exec_rom[usize::from(addr.wrapping_sub(0x1000)) & 0x0FFF];
            out.push(u32::from(addr) * 2);
            if (word >> 8) != 0 {
                out.push(u32::from(addr) * 2 + 1);
            }
        }
        out
    }

    fn note_writes(&mut self) {
        self.console.bus.port_writes = Some(Vec::new());
    }

    fn take_writes(&mut self) -> (Vec<Write>, usize) {
        let raw = self.console.bus.port_writes.take().unwrap_or_default();
        let total = raw.len();
        let writes = raw
            .into_iter()
            .take(64)
            .map(|(address, value)| Write {
                address: u32::from(address),
                value: u32::from(value),
                bytes: if (0x01F0..=0x01FF).contains(&address) || address >= 0x3800 {
                    1
                } else {
                    2
                },
            })
            .collect();
        (writes, total)
    }

    fn firmware_byte(&self, address: u32) -> u8 {
        let word_addr = (address / 2) as u16;
        let idx = usize::from(word_addr.wrapping_sub(0x1000)) & 0x0FFF;
        let word = self.console.bus.exec_rom[idx] & 0x03FF;
        if address.is_multiple_of(2) { (word & 0xFF) as u8 } else { ((word >> 8) & 0x03) as u8 }
    }

    fn use_ours(&mut self) {
        self.console.bus.install_builtin_exec();
    }
}

/// Runs `forge-firmware` call-by-call boundary comparison on one cartridge.
///
/// Usage:
/// `ivemu-dev compare <rom> --firmware <exec.bin> [--grom <grom.bin>] [--frames N] [--only HEX] [--detail N] [--follow N]`
pub fn cmd_compare(args: &[String]) -> ExitCode {
    let mut rom_path: Option<PathBuf> = None;
    let mut fw_path: Option<PathBuf> = None;
    let mut grom_path: Option<PathBuf> = None;
    let mut opts = Options { frames: 600, ..Options::default() };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--firmware" => {
                i += 1;
                fw_path = args.get(i).map(PathBuf::from);
            }
            "--grom" => {
                i += 1;
                grom_path = args.get(i).map(PathBuf::from);
            }
            "--frames" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                    opts.frames = v;
                }
            }
            "--only" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    opts.only =
                        u32::from_str_radix(s.trim_start_matches('$').trim_start_matches("0x"), 16)
                            .ok();
                }
            }
            "--detail" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                    opts.detail = v;
                }
            }
            "--follow" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                    opts.follow = v;
                }
            }
            "--watch" => {
                i += 1;
                if let Some(spec) = args.get(i)
                    && let Some((mem, hex)) = spec.split_once(':')
                    && let Ok(addr) = u32::from_str_radix(
                        hex.trim_start_matches('$').trim_start_matches("0x"),
                        16,
                    )
                {
                    opts.watch = Some((mem.to_string(), addr));
                }
            }
            other if !other.starts_with('-') && rom_path.is_none() => {
                rom_path = Some(PathBuf::from(other));
            }
            other => {
                eprintln!("unknown argument: {other}");
                return ExitCode::FAILURE;
            }
        }
        i += 1;
    }

    let (Some(rom_path), Some(fw_path)) = (rom_path, fw_path) else {
        eprintln!(
            "usage: ivemu-dev compare <rom> --firmware <exec.bin> [--grom <grom.bin>] [--frames N] [--only HEX] [--detail N] [--follow N]"
        );
        return ExitCode::FAILURE;
    };

    let exec_rom = match load_exec_rom(&fw_path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let grom = match grom_path {
        Some(p) => match load_grom(&p) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };

    let Ok(rom_bytes) = fs::read(&rom_path) else {
        eprintln!("cannot read {}", rom_path.display());
        return ExitCode::FAILURE;
    };
    let mut console = match Console::load(&rom_bytes, &Settings::standard()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("load failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    console.bus.install_external_firmware(exec_rom, grom);

    let mut machine = Intellivision { console, vblank_end: 0 };
    let report =
        forge_firmware::compare(&mut machine, &|frame| pack_input(sweep_input(frame - 1)), &opts);
    print!("{}", report.text());
    ExitCode::SUCCESS
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3)
    })
}

fn distinct_colors(fb: &[u8]) -> usize {
    let mut set: HashSet<[u8; 3]> = HashSet::new();
    for px in fb.as_chunks::<4>().0 {
        set.insert([px[0], px[1], px[2]]);
    }
    set.len()
}

fn pixel_diff_pct(a: &[u8], b: &[u8]) -> f64 {
    let mut diff = 0usize;
    let total = WIDTH * HEIGHT;
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0.iter()) {
        if pa[0] != pb[0] || pa[1] != pb[1] || pa[2] != pb[2] {
            diff += 1;
        }
    }
    (diff as f64) * 100.0 / (total as f64)
}

fn audio_rms(samples: &[i16]) -> f64 {
    let n = samples.len() / 2;
    if n == 0 {
        return 0.0;
    }
    let mean: f64 = samples.iter().step_by(2).map(|&s| f64::from(s)).sum::<f64>() / n as f64;
    let var: f64 = samples
        .iter()
        .step_by(2)
        .map(|&s| {
            let d = f64::from(s) - mean;
            d * d
        })
        .sum::<f64>()
        / n as f64;
    var.sqrt() / 32768.0
}

fn has_visible_mobs(console: &Console) -> bool {
    (0..8).any(|m| {
        let xr = console.bus.stic.regs[m];
        (xr & 0xFF) != 0 && (xr & 0x0200) != 0
    })
}

struct SweepGameResult {
    name: String,
    loaded: bool,
    real_display: bool,
    ours_display: bool,
    real_motion: usize,
    ours_motion: usize,
    real_mobs: bool,
    ours_mobs: bool,
    real_colors: usize,
    real_audio_frames: usize,
    ours_audio_frames: usize,
    real_audio_rms: f64,
    ours_audio_rms: f64,
    diff_pcts: Vec<(usize, f64)>,
    mean_diff_pct: f64,
    real_exec_calls: BTreeMap<u16, (u64, u16)>, // entry -> (count, first_caller_pc)
    ours_unhandled: Vec<(u16, u32)>,
}

/// Runs a multi-threaded high-frame sweep comparing the original EXEC against our built-in EXEC
/// across an entire ROM folder, identifying every EXEC entry point games call (including ones
/// currently unreachable under our built-in EXEC) plus visual and audio divergence metrics.
///
/// Usage:
/// `ivemu-dev fw-sweep <rom_dir> --firmware <exec.bin> [--grom <grom.bin>] [--frames 3000] [--jobs 8] [--out /tmp/ivemu-fw/sweep]`
pub fn cmd_fw_sweep(args: &[String]) -> ExitCode {
    let mut dir: Option<PathBuf> = None;
    let mut fw_path: Option<PathBuf> = None;
    let mut grom_path: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut frames: usize = 3000;
    let mut jobs: usize = 8;
    let mut filter: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--firmware" => {
                i += 1;
                fw_path = args.get(i).map(PathBuf::from);
            }
            "--grom" => {
                i += 1;
                grom_path = args.get(i).map(PathBuf::from);
            }
            "--frames" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                    frames = v;
                }
            }
            "--jobs" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|s| s.parse::<usize>().ok()) {
                    jobs = v.max(1);
                }
            }
            "--out" => {
                i += 1;
                out_dir = args.get(i).map(PathBuf::from);
            }
            "--filter" => {
                i += 1;
                filter = args.get(i).cloned();
            }
            other if !other.starts_with('-') && dir.is_none() => {
                dir = Some(PathBuf::from(other));
            }
            other => {
                eprintln!("unknown argument: {other}");
                return ExitCode::FAILURE;
            }
        }
        i += 1;
    }

    let (Some(dir), Some(fw_path)) = (dir, fw_path) else {
        eprintln!(
            "usage: ivemu-dev fw-sweep <rom_dir> --firmware <exec.bin> [--grom <grom.bin>] [--frames 3000] [--jobs 8] [--out DIR] [--filter SUBSTR]"
        );
        return ExitCode::FAILURE;
    };

    if let Some(ref out) = out_dir {
        if in_repository(out) {
            eprintln!("refusing --out {} inside a git repository", out.display());
            return ExitCode::FAILURE;
        }
        if let Err(e) = fs::create_dir_all(out) {
            eprintln!("cannot create {}: {e}", out.display());
            return ExitCode::FAILURE;
        }
    }

    let exec_rom = match load_exec_rom(&fw_path) {
        Ok(r) => Arc::new(r),
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let grom = match grom_path {
        Some(p) => match load_grom(&p) {
            Ok(g) => Some(Arc::new(g)),
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };

    let mut entries: Vec<PathBuf> = match fs::read_dir(&dir) {
        Ok(rd) => rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.contains("[BIOS]") {
                    return false;
                }
                if let Some(ref f) = filter
                    && !name.to_ascii_lowercase().contains(&f.to_ascii_lowercase())
                {
                    return false;
                }
                matches!(
                    p.extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_lowercase())
                        .as_deref(),
                    Some("zip" | "int" | "bin" | "rom")
                )
            })
            .collect(),
        Err(e) => {
            eprintln!("cannot read {}: {e}", dir.display());
            return ExitCode::FAILURE;
        }
    };
    entries.sort();

    let checkpoints: Vec<usize> = if frames >= 3000 {
        vec![300, 900, 1800, 2999]
    } else if frames >= 600 {
        vec![frames / 4, frames / 2, frames - 1]
    } else {
        vec![frames.saturating_sub(1)]
    };

    eprintln!("Running fw-sweep on {} ROMs ({frames} frames, {jobs} threads)...", entries.len());

    let queue = Arc::new(Mutex::new(entries.into_iter()));
    let results = Arc::new(Mutex::new(Vec::<SweepGameResult>::new()));
    let checkpoints = Arc::new(checkpoints);

    let mut handles = Vec::with_capacity(jobs);
    for _ in 0..jobs {
        let queue = Arc::clone(&queue);
        let results = Arc::clone(&results);
        let exec_rom = Arc::clone(&exec_rom);
        let grom = grom.clone();
        let checkpoints = Arc::clone(&checkpoints);
        handles.push(thread::spawn(move || {
            loop {
                let path = {
                    let mut q = queue.lock().unwrap();
                    q.next()
                };
                let Some(path) = path else { break };
                let res = sweep_one_game(
                    &path,
                    &exec_rom,
                    grom.as_deref().map(|v| &**v),
                    frames,
                    &checkpoints,
                );
                results.lock().unwrap().push(res);
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }

    let mut results = Arc::try_unwrap(results).ok().unwrap().into_inner().unwrap();
    results.sort_by(|a, b| a.name.cmp(&b.name));

    // Aggregate EXEC entry points observed under the REAL EXEC across all games.
    let mut exec_hist: BTreeMap<u16, (usize, u64, String, u16)> = BTreeMap::new();
    let mut ours_unhandled_hist: BTreeMap<u16, (usize, u64, String)> = BTreeMap::new();

    let total = results.len();
    let loaded = results.iter().filter(|r| r.loaded).count();
    let real_disp = results.iter().filter(|r| r.real_display).count();
    let ours_disp = results.iter().filter(|r| r.ours_display).count();
    let real_mot = results.iter().filter(|r| r.real_motion > 0).count();
    let ours_mot = results.iter().filter(|r| r.ours_motion > 0).count();
    let real_mobs = results.iter().filter(|r| r.real_mobs).count();
    let ours_mobs = results.iter().filter(|r| r.ours_mobs).count();
    let real_aud = results.iter().filter(|r| r.real_audio_frames > 0).count();
    let ours_aud = results.iter().filter(|r| r.ours_audio_frames > 0).count();
    let close_visual =
        results.iter().filter(|r| r.loaded && r.real_display && r.mean_diff_pct < 2.0).count();
    let exact_visual =
        results.iter().filter(|r| r.loaded && r.real_display && r.mean_diff_pct < 0.05).count();

    for r in &results {
        for (&entry, &(cnt, caller)) in &r.real_exec_calls {
            let e = exec_hist.entry(entry).or_insert((0, 0, r.name.clone(), caller));
            e.0 += 1;
            e.1 += cnt;
        }
        for &(addr, cnt) in &r.ours_unhandled {
            let e = ours_unhandled_hist.entry(addr).or_insert((0, 0, r.name.clone()));
            e.0 += 1;
            e.1 += u64::from(cnt);
        }
    }

    println!("=== fw-sweep summary ({frames} frames, {loaded}/{total} loaded) ===");
    println!("  display_on:    real={real_disp:3}/{loaded}  ours={ours_disp:3}/{loaded}");
    println!("  active_motion: real={real_mot:3}/{loaded}  ours={ours_mot:3}/{loaded}");
    println!("  with_mobs:     real={real_mobs:3}/{loaded}  ours={ours_mobs:3}/{loaded}");
    println!("  audio_active:  real={real_aud:3}/{loaded}  ours={ours_aud:3}/{loaded}");
    println!(
        "  visual <0.05%: {exact_visual:3}/{real_disp}  visual <2.0%: {close_visual:3}/{real_disp}"
    );

    let mut all_entries: Vec<(u16, usize, u64, String, u16, bool)> = exec_hist
        .into_iter()
        .map(|(a, (g, c, ex, caller))| (a, g, c, ex, caller, Bus::is_builtin_exec_handled(a)))
        .collect();
    all_entries.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));

    let unhandled_real: Vec<_> = all_entries.iter().filter(|e| !e.5).collect();
    println!(
        "\n=== UNHANDLED EXEC entry points called under REAL EXEC ({} unique) ===",
        unhandled_real.len()
    );
    for (addr, games, calls, ex, caller, _) in unhandled_real.iter().take(60) {
        println!("  ${addr:04X}  games={games:3}  calls={calls:9}  from=${caller:04X}  e.g. {ex}");
    }

    println!("\n=== ALL top EXEC entry points called under REAL EXEC (top 60) ===");
    for (addr, games, calls, ex, caller, handled) in all_entries.iter().take(60) {
        let tag = if *handled { "HANDLED  " } else { "UNHANDLED" };
        println!(
            "  ${addr:04X} [{tag}]  games={games:3}  calls={calls:9}  from=${caller:04X}  e.g. {ex}"
        );
    }

    // Games that fail even under REAL EXEC (hardware / cartridge / ECS issues).
    let both_broken: Vec<_> =
        results.iter().filter(|r| r.loaded && (!r.real_display || r.real_colors < 2)).collect();
    println!("\n=== Games with no picture even under REAL EXEC ({}) ===", both_broken.len());
    for r in &both_broken {
        println!(
            "  {}  real_disp={} colors={} mot={} aud={}",
            r.name, r.real_display, r.real_colors, r.real_motion, r.real_audio_frames
        );
    }

    // Games where REAL EXEC works but ours diverges most (or has silent audio).
    let mut diverging: Vec<_> = results
        .iter()
        .filter(|r| {
            r.loaded
                && r.real_display
                && (r.mean_diff_pct >= 2.0
                    || (r.real_audio_frames > 20 && r.ours_audio_frames == 0))
        })
        .collect();
    diverging.sort_by(|a, b| {
        b.mean_diff_pct.partial_cmp(&a.mean_diff_pct).unwrap_or(std::cmp::Ordering::Equal)
    });
    println!(
        "\n=== Top diverging games (real works, ours differs visually >=2% or audio missing: {}) ===",
        diverging.len()
    );
    for r in diverging.iter().take(40) {
        println!(
            "  diff={:5.1}%  disp={}/{}  mot={:2}/{:2}  mob={}/{}  aud={:4}/{:4}  rms={:.3}/{:.3}  unh={}  {}",
            r.mean_diff_pct,
            u8::from(r.real_display),
            u8::from(r.ours_display),
            r.real_motion,
            r.ours_motion,
            u8::from(r.real_mobs),
            u8::from(r.ours_mobs),
            r.real_audio_frames,
            r.ours_audio_frames,
            r.real_audio_rms,
            r.ours_audio_rms,
            r.ours_unhandled.len(),
            r.name
        );
    }

    if let Some(ref out) = out_dir {
        let mut tsv = String::from(
            "name\tloaded\treal_disp\tours_disp\treal_mot\tours_mot\treal_mobs\tours_mobs\treal_aud\tours_aud\treal_rms\tours_rms\tmean_diff_pct\tcheckpoints\tours_unhandled\n",
        );
        for r in &results {
            let ck: Vec<String> = r.diff_pcts.iter().map(|(f, p)| format!("{f}:{p:.2}")).collect();
            let unh: Vec<String> =
                r.ours_unhandled.iter().map(|(a, c)| format!("${a:04X}:{c}")).collect();
            tsv.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.4}\t{:.4}\t{:.2}\t{}\t{}\n",
                r.name,
                u8::from(r.loaded),
                u8::from(r.real_display),
                u8::from(r.ours_display),
                r.real_motion,
                r.ours_motion,
                u8::from(r.real_mobs),
                u8::from(r.ours_mobs),
                r.real_audio_frames,
                r.ours_audio_frames,
                r.real_audio_rms,
                r.ours_audio_rms,
                r.mean_diff_pct,
                ck.join(","),
                unh.join(","),
            ));
        }
        let _ = fs::write(out.join("games.tsv"), tsv);

        let mut entries_tsv = String::from("addr\thandled\tgames\tcalls\tfirst_caller\texample\n");
        for (addr, games, calls, ex, caller, handled) in &all_entries {
            entries_tsv.push_str(&format!(
                "${addr:04X}\t{}\t{games}\t{calls}\t${caller:04X}\t{ex}\n",
                u8::from(*handled)
            ));
        }
        let _ = fs::write(out.join("exec_entries.tsv"), entries_tsv);
        println!("\nWrote detailed TSV reports to {}", out.display());
    }

    ExitCode::SUCCESS
}

fn sweep_one_game(
    path: &Path,
    exec_rom: &[u16; 4096],
    grom: Option<&[u8; 2048]>,
    frames: usize,
    checkpoints: &[usize],
) -> SweepGameResult {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("?").to_string();
    let empty = || SweepGameResult {
        name: name.clone(),
        loaded: false,
        real_display: false,
        ours_display: false,
        real_motion: 0,
        ours_motion: 0,
        real_mobs: false,
        ours_mobs: false,
        real_colors: 0,
        real_audio_frames: 0,
        ours_audio_frames: 0,
        real_audio_rms: 0.0,
        ours_audio_rms: 0.0,
        diff_pcts: Vec::new(),
        mean_diff_pct: 100.0,
        real_exec_calls: BTreeMap::new(),
        ours_unhandled: Vec::new(),
    };

    let Ok(bytes) = fs::read(path) else { return empty() };
    let Ok(mut real) = Console::load(&bytes, &Settings::standard()) else { return empty() };
    let Ok(mut ours) = Console::load(&bytes, &Settings::standard()) else { return empty() };

    real.bus.install_external_firmware(Box::new(*exec_rom), grom.map(|g| Box::new(*g)));
    if let Some(g) = grom {
        *ours.bus.grom = *g;
    }

    let mut real_exec_calls: BTreeMap<u16, (u64, u16)> = BTreeMap::new();
    let mut real_display = false;
    let mut ours_display = false;
    let mut real_mobs = false;
    let mut ours_mobs = false;
    let mut real_colors = 0usize;
    let mut real_motion = 0usize;
    let mut ours_motion = 0usize;
    let mut prev_real_h = 0u64;
    let mut prev_ours_h = 0u64;
    let mut real_audio_frames = 0usize;
    let mut ours_audio_frames = 0usize;
    let mut real_rms_sum = 0.0f64;
    let mut ours_rms_sum = 0.0f64;
    let mut diff_pcts = Vec::with_capacity(checkpoints.len());

    let mut prev_pc = real.cpu.pc();

    for f in 0..frames {
        let inp = sweep_input(f);
        // Step real EXEC with lightweight PC transition watcher (never logging instructions inside
        // EXEC, only recording cartridge -> EXEC boundary calls).
        real.run_frame_stepped(inp, &mut |cpu, bus| {
            let pc = cpu.pc();
            if (0x1000..=0x1FFF).contains(&pc)
                && !(0x1000..=0x1FFF).contains(&prev_pc)
                && !(0x1004..=0x101D).contains(&pc)
            {
                let op = bus.peek(prev_pc) & 0x03FF;
                if op == 0x0004 || op == 0x02BF {
                    let e = real_exec_calls.entry(pc).or_insert((0, prev_pc));
                    e.0 += 1;
                }
            }
            prev_pc = pc;
        });
        ours.run_frame(inp);

        if real.bus.stic.display_enabled {
            real_display = true;
        }
        if ours.bus.stic.display_enabled {
            ours_display = true;
        }

        let r_rms = audio_rms(real.audio_samples());
        let o_rms = audio_rms(ours.audio_samples());
        real_rms_sum += r_rms;
        ours_rms_sum += o_rms;
        if r_rms > 0.002 {
            real_audio_frames += 1;
        }
        if o_rms > 0.002 {
            ours_audio_frames += 1;
        }

        if f >= 180 && f % 30 == 0 {
            let rh = fnv1a(real.framebuffer());
            let oh = fnv1a(ours.framebuffer());
            if prev_real_h != 0 && rh != prev_real_h {
                real_motion += 1;
            }
            if prev_ours_h != 0 && oh != prev_ours_h {
                ours_motion += 1;
            }
            prev_real_h = rh;
            prev_ours_h = oh;
            if has_visible_mobs(&real) {
                real_mobs = true;
            }
            if has_visible_mobs(&ours) {
                ours_mobs = true;
            }
        }

        if checkpoints.contains(&f) {
            real_colors = real_colors.max(distinct_colors(real.framebuffer()));
            diff_pcts.push((f, pixel_diff_pct(real.framebuffer(), ours.framebuffer())));
        }
    }

    let mean_diff_pct = if diff_pcts.is_empty() {
        100.0
    } else {
        diff_pcts.iter().map(|(_, p)| *p).sum::<f64>() / diff_pcts.len() as f64
    };

    SweepGameResult {
        name,
        loaded: true,
        real_display,
        ours_display,
        real_motion,
        ours_motion,
        real_mobs,
        ours_mobs,
        real_colors,
        real_audio_frames,
        ours_audio_frames,
        real_audio_rms: real_rms_sum / frames.max(1) as f64,
        ours_audio_rms: ours_rms_sum / frames.max(1) as f64,
        diff_pcts,
        mean_diff_pct,
        real_exec_calls,
        ours_unhandled: ours.bus.exec_state.unhandled_calls.clone(),
    }
}

/// Runs one game side-by-side (original EXEC vs built-in EXEC) and writes side-by-side BMP
/// screenshots, stereo WAV audio files, and PSG/BACKTAB/MOB/waveform diagnostics to `--out`.
///
/// Usage:
/// `ivemu-dev fw-diff <rom> --firmware <exec.bin> [--grom <grom.bin>] [--frames 900] [--shots 300,600,899] --out /tmp/ivemu-fw/diff`
pub fn cmd_fw_diff(args: &[String]) -> ExitCode {
    let mut rom_path: Option<PathBuf> = None;
    let mut fw_path: Option<PathBuf> = None;
    let mut grom_path: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut frames: usize = 900;
    let mut shots: Vec<usize> = vec![150, 300, 600, 899];
    let mut builtin_grom_on_ours = false;
    let mut psg_trace = false;
    let mut gram_diff = false;
    let mut mob_diff = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--firmware" => {
                i += 1;
                fw_path = args.get(i).map(PathBuf::from);
            }
            "--grom" => {
                i += 1;
                grom_path = args.get(i).map(PathBuf::from);
            }
            "--frames" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                    frames = v;
                }
            }
            "--shots" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    shots = s.split(',').filter_map(|p| p.parse().ok()).collect();
                }
            }
            "--out" => {
                i += 1;
                out_dir = args.get(i).map(PathBuf::from);
            }
            "--builtin-grom" => {
                builtin_grom_on_ours = true;
            }
            "--psg-trace" => {
                psg_trace = true;
            }
            "--gram-diff" => {
                gram_diff = true;
            }
            "--mob-diff" => {
                mob_diff = true;
            }
            other if !other.starts_with('-') && rom_path.is_none() => {
                rom_path = Some(PathBuf::from(other));
            }
            other => {
                eprintln!("unknown argument: {other}");
                return ExitCode::FAILURE;
            }
        }
        i += 1;
    }

    let (Some(rom_path), Some(fw_path)) = (rom_path, fw_path) else {
        eprintln!(
            "usage: ivemu-dev fw-diff <rom> --firmware <exec.bin> [--grom <grom.bin>] [--frames N] [--shots F1,F2] [--out DIR] [--builtin-grom]"
        );
        return ExitCode::FAILURE;
    };

    if let Some(ref out) = out_dir {
        if in_repository(out) {
            eprintln!("refusing --out {} inside a git repository", out.display());
            return ExitCode::FAILURE;
        }
        if let Err(e) = fs::create_dir_all(out) {
            eprintln!("cannot create {}: {e}", out.display());
            return ExitCode::FAILURE;
        }
    }

    let exec_rom = match load_exec_rom(&fw_path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let grom = match grom_path {
        Some(p) => match load_grom(&p) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };

    let Ok(bytes) = fs::read(&rom_path) else {
        eprintln!("cannot read {}", rom_path.display());
        return ExitCode::FAILURE;
    };
    let mut real = match Console::load(&bytes, &Settings::standard()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("load failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut ours = Console::load(&bytes, &Settings::standard()).unwrap();

    real.bus.install_external_firmware(exec_rom, grom.clone());
    if let Some(g) = grom
        && !builtin_grom_on_ours
    {
        ours.bus.grom = g;
    }

    let mut real_wav: Vec<i16> = Vec::new();
    let mut ours_wav: Vec<i16> = Vec::new();
    let mut psg_diff_frames = 0usize;
    let mut real_exec_calls: BTreeMap<u16, u64> = BTreeMap::new();
    let mut prev_pc = real.cpu.pc();
    let mut prev_psg = [0u8; 14];
    let mut prev_snd_ptr = 0u16;
    let mut prev_ours_psg = [0u8; 14];
    let mut prev_ours_ptr = 0u16;

    for f in 0..frames {
        let inp = sweep_input(f);
        real.run_frame_stepped(inp, &mut |cpu, bus| {
            let pc = cpu.pc();
            if (0x1000..=0x1FFF).contains(&pc)
                && !(0x1000..=0x1FFF).contains(&prev_pc)
                && !(0x1004..=0x101D).contains(&pc)
            {
                let op = bus.peek(prev_pc) & 0x03FF;
                if op == 0x0004 || op == 0x02BF {
                    *real_exec_calls.entry(pc).or_insert(0) += 1;
                }
            }
            prev_pc = pc;
        });
        ours.run_frame(inp);

        if psg_trace {
            let mut cur_psg = [0u8; 14];
            for (r, slot) in cur_psg.iter_mut().enumerate() {
                *slot = real.bus.psg.read(r as u8);
            }
            let snd_ptr = real.bus.system_ram[0x015F];
            if cur_psg != prev_psg || snd_ptr != prev_snd_ptr {
                let mut diffs = Vec::new();
                for r in 0..14 {
                    if cur_psg[r] != prev_psg[r] {
                        diffs.push(format!("R{r}={:02X}", cur_psg[r]));
                    }
                }
                let s = &real.bus.scratch_ram;
                println!(
                    "REAL f={f:3} ptr=${snd_ptr:04X} [$46={:02X} $48={:02X} $49={:02X} $4A={:02X} $4B={:02X} $4E={:02X} $50={:02X} $51={:02X}] PSG: {}",
                    s[0x46],
                    s[0x48],
                    s[0x49],
                    s[0x4A],
                    s[0x4B],
                    s[0x4E],
                    s[0x50],
                    s[0x51],
                    diffs.join(" ")
                );
                prev_psg = cur_psg;
                prev_snd_ptr = snd_ptr;
            }
            let mut cur_ours_psg = [0u8; 14];
            for (r, slot) in cur_ours_psg.iter_mut().enumerate() {
                *slot = ours.bus.psg.read(r as u8);
            }
            let ours_ptr = ours.bus.system_ram[0x015F];
            if cur_ours_psg != prev_ours_psg || ours_ptr != prev_ours_ptr {
                let mut diffs = Vec::new();
                for r in 0..14 {
                    if cur_ours_psg[r] != prev_ours_psg[r] {
                        diffs.push(format!("R{r}={:02X}", cur_ours_psg[r]));
                    }
                }
                let s = &ours.bus.scratch_ram;
                println!(
                    "OURS f={f:3} ptr=${ours_ptr:04X} [$46={:02X} $48={:02X} $49={:02X} $4A={:02X} $4B={:02X} $4E={:02X} $50={:02X} $51={:02X}] PSG: {}",
                    s[0x46],
                    s[0x48],
                    s[0x49],
                    s[0x4A],
                    s[0x4B],
                    s[0x4E],
                    s[0x50],
                    s[0x51],
                    diffs.join(" ")
                );
                prev_ours_psg = cur_ours_psg;
                prev_ours_ptr = ours_ptr;
            }
        }

        real_wav.extend_from_slice(real.audio_samples());
        ours_wav.extend_from_slice(ours.audio_samples());

        // Compare PSG sound registers 0..14 (skipping I/O ports 14..15).
        let psg_same = (0..14u8).all(|r| real.bus.psg.read(r) == ours.bus.psg.read(r));
        if !psg_same {
            psg_diff_frames += 1;
        }

        if shots.contains(&f) {
            let diff = pixel_diff_pct(real.framebuffer(), ours.framebuffer());
            let backtab_diffs =
                (0..240).filter(|&k| real.bus.system_ram[k] != ours.bus.system_ram[k]).count();
            let gram_diffs = (0..512).filter(|&k| real.bus.gram[k] != ours.bus.gram[k]).count();
            println!(
                "frame {f:4}: pixel_diff={diff:5.2}%  backtab_diff={backtab_diffs:3}/240  gram_diff={gram_diffs:3}/512  disp={}/{}  real_rms={:.3} ours_rms={:.3}",
                u8::from(real.bus.stic.display_enabled),
                u8::from(ours.bus.stic.display_enabled),
                audio_rms(real.audio_samples()),
                audio_rms(ours.audio_samples())
            );
            if let Some(ref out) = out_dir {
                // Write side-by-side PNG (left = real, right = ours, bottom = diff highlight).
                let side_path = out.join(format!("frame_{f:04}_side.png"));
                let _ = write_side_by_side_png(&side_path, real.framebuffer(), ours.framebuffer());
            }
        }
    }

    // Audio waveform summary.
    let min_len = real_wav.len().min(ours_wav.len());
    let mut abs_diff_sum = 0.0f64;
    for k in (0..min_len).step_by(2) {
        abs_diff_sum += (f64::from(real_wav[k]) - f64::from(ours_wav[k])).abs() / 32768.0;
    }
    let mean_wave_diff = abs_diff_sum / (min_len / 2).max(1) as f64;
    println!(
        "\nAudio summary ({frames} frames): real_rms={:.4} ours_rms={:.4} mean_wave_diff={:.4} psg_diff_frames={psg_diff_frames}/{frames}",
        audio_rms(&real_wav),
        audio_rms(&ours_wav),
        mean_wave_diff
    );

    println!("\nFinal PSG registers (0..13): real vs ours:");
    for r in 0..14u8 {
        let rv = real.bus.psg.read(r);
        let ov = ours.bus.psg.read(r);
        if rv != ov {
            println!("  PSG[{r:2}]: real=${rv:02X} ours=${ov:02X}");
        }
    }

    println!(
        "\nFinal STIC mode: real(fg_bg={} border={} ext={} cs={:?}) ours(fg_bg={} border={} ext={} cs={:?})",
        real.bus.stic.fg_bg_mode,
        real.bus.stic.regs[0x2C],
        real.bus.stic.regs[0x32],
        &real.bus.stic.regs[0x28..0x2C],
        ours.bus.stic.fg_bg_mode,
        ours.bus.stic.regs[0x2C],
        ours.bus.stic.regs[0x32],
        &ours.bus.stic.regs[0x28..0x2C],
    );

    println!("\nFinal STIC MOBs (real vs ours):");
    for m in 0..8 {
        let rx = real.bus.stic.regs[m];
        let ry = real.bus.stic.regs[8 + m];
        let ra = real.bus.stic.regs[16 + m];
        let ox = ours.bus.stic.regs[m];
        let oy = ours.bus.stic.regs[8 + m];
        let oa = ours.bus.stic.regs[16 + m];
        if (rx, ry, ra) != (ox, oy, oa) {
            println!(
                "  MOB{m}: real=({rx:04X},{ry:04X},{ra:04X}) ours=({ox:04X},{oy:04X},{oa:04X})"
            );
        }
    }

    if gram_diff {
        let hdr = ours.bus.exec_state.header;
        println!(
            "\nCart header: bg_pic=${:04X} gram_tbl=${:04X} mob_pic=${:04X}",
            hdr.bg_pic_base, hdr.gram_pic_base, hdr.mob_pic_base
        );
        if hdr.gram_pic_base >= 0x4800 && ours.bus.cartridge.is_mapped(hdr.gram_pic_base) {
            let n = ours.bus.peek(hdr.gram_pic_base) & 0x03FF;
            print!("GRAM table (n={n}):");
            for k in 1..=36u16 {
                let w = ours.bus.peek(hdr.gram_pic_base.wrapping_add(k)) & 0x03FF;
                print!(" {w:03X}");
            }
            println!();
        }
        println!("\nDiffering GRAM cards (0..63): real vs ours:");
        for c in 0..64usize {
            let r = &real.bus.gram[c * 8..c * 8 + 8];
            let o = &ours.bus.gram[c * 8..c * 8 + 8];
            if r != o {
                println!(
                    "  card {c:2}: real={:02X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X} ours={:02X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
                    r[0],
                    r[1],
                    r[2],
                    r[3],
                    r[4],
                    r[5],
                    r[6],
                    r[7],
                    o[0],
                    o[1],
                    o[2],
                    o[3],
                    o[4],
                    o[5],
                    o[6],
                    o[7]
                );
            }
        }
    }

    if mob_diff {
        println!("\nEXEC object records ($031D..$035C): real vs ours:");
        for m in 0..8usize {
            let b = 0x011D + m * 8;
            let r = &real.bus.system_ram[b..b + 8];
            let o = &ours.bus.system_ram[b..b + 8];
            println!(
                "  OBJ{m} real=[{:04X} {:04X} {:04X} {:04X} {:04X} {:04X}] ours=[{:04X} {:04X} {:04X} {:04X} {:04X} {:04X}]",
                r[0], r[1], r[2], r[3], r[4], r[5], o[0], o[1], o[2], o[3], o[4], o[5]
            );
        }
    }

    println!("\nEXEC calls observed under REAL EXEC:");
    for (addr, cnt) in &real_exec_calls {
        let tag = if Bus::is_builtin_exec_handled(*addr) { "HANDLED  " } else { "UNHANDLED" };
        println!("  ${addr:04X} [{tag}] {cnt}x");
    }
    if !ours.bus.exec_state.unhandled_calls.is_empty() {
        println!("\nUnhandled EXEC calls under OURS:");
        for &(addr, cnt) in &ours.bus.exec_state.unhandled_calls {
            println!("  ${addr:04X} {cnt}x");
        }
    }

    if let Some(ref out) = out_dir {
        let _ = write_wav(&out.join("real.wav"), &real_wav, AUDIO_RATE);
        let _ = write_wav(&out.join("ours.wav"), &ours_wav, AUDIO_RATE);
        println!("\nWrote screenshots and WAVs to {}", out.display());
    }

    ExitCode::SUCCESS
}

/// Writes stereo 16-bit PCM WAV file.
fn write_wav(path: &Path, samples: &[i16], rate: u32) -> std::io::Result<()> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes()); // stereo
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 4).to_le_bytes()); // byte rate
    out.extend_from_slice(&4u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(path, out)
}

/// Writes an uncompressed 24-bit RGB PNG showing `real` (left), `ours` (middle), and red pixel
/// diff overlay (right) so visual differences can be inspected directly without external tools.
fn write_side_by_side_png(path: &Path, real_rgba: &[u8], ours_rgba: &[u8]) -> std::io::Result<()> {
    let w = WIDTH * 3;
    let h = HEIGHT;
    let mut raw = Vec::with_capacity(h * (1 + w * 3));
    for y in 0..h {
        raw.push(0); // filter = None
        for x in 0..WIDTH {
            let p = (y * WIDTH + x) * 4;
            raw.extend_from_slice(&real_rgba[p..p + 3]);
        }
        for x in 0..WIDTH {
            let p = (y * WIDTH + x) * 4;
            raw.extend_from_slice(&ours_rgba[p..p + 3]);
        }
        for x in 0..WIDTH {
            let p = (y * WIDTH + x) * 4;
            let same = real_rgba[p] == ours_rgba[p]
                && real_rgba[p + 1] == ours_rgba[p + 1]
                && real_rgba[p + 2] == ours_rgba[p + 2];
            if same {
                raw.push(ours_rgba[p] / 3);
                raw.push(ours_rgba[p + 1] / 3);
                raw.push(ours_rgba[p + 2] / 3);
            } else {
                raw.extend_from_slice(&[255, 40, 40]);
            }
        }
    }

    // Wrap raw scanlines in a valid zlib stream using uncompressed DEFLATE stored blocks.
    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut pos = 0;
    while pos < raw.len() {
        let len = (raw.len() - pos).min(65535);
        let last = pos + len == raw.len();
        zlib.push(u8::from(last));
        let l16 = len as u16;
        zlib.extend_from_slice(&l16.to_le_bytes());
        zlib.extend_from_slice(&(!l16).to_le_bytes());
        zlib.extend_from_slice(&raw[pos..pos + len]);
        pos += len;
    }
    let adler = adler32(&raw);
    zlib.extend_from_slice(&adler.to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 128);
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    push_png_chunk(&mut png, *b"IHDR", &ihdr);
    push_png_chunk(&mut png, *b"IDAT", &zlib);
    push_png_chunk(&mut png, *b"IEND", &[]);
    fs::write(path, png)
}

fn push_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let crc = crc32(&kind, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn crc32(kind: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in kind.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}
