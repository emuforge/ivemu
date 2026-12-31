//! Developer tool for ivemu: headless runs, savestate/determinism checks, library-wide EXEC
//! call-site surveys, and (behind `--features firmware`) boundary watching against a developer's
//! own console dump via `forge-firmware`.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

#[cfg(feature = "firmware")]
mod compare;

use ivemu_core::{Console, Controller, Disc, HEIGHT, Input, Settings, WIDTH};

const USAGE: &str = "\
usage: ivemu-dev <command> [args...]
commands:
  survey <dir> [frames]     run all games in dir and summarize video + EXEC calls
  inspect <rom> [frames]    detailed header, ISR, EXEC call, and screen report for one ROM
  run <rom> [frames]        run frames and report timing (us/frame) and hashes
  reload <rom> [frames]     verify savestate roundtrip determinism
  verify <rom> [frames]     verify stepped vs normal frame execution equality
  core <rom> [frames]       benchmark pure core frame rate
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprint!("{USAGE}");
        return ExitCode::FAILURE;
    }

    match args[0].as_str() {
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        "survey" => cmd_survey(&args[1..]),
        "run" => cmd_run(&args[1..]),
        "reload" => cmd_reload(&args[1..]),
        "verify" => cmd_verify(&args[1..]),
        "core" => cmd_core(&args[1..]),
        "inspect" => cmd_inspect(&args[1..]),
        "calls" => cmd_calls(&args[1..]),
        "callinfo" => cmd_callinfo(&args[1..]),
        "diag" => cmd_diag(&args[1..]),
        "shot" => cmd_shot(&args[1..]),
        #[cfg(feature = "firmware")]
        "identify-firmware" => compare::cmd_identify_firmware(&args[1..]),
        #[cfg(feature = "firmware")]
        "compare" => compare::cmd_compare(&args[1..]),
        #[cfg(feature = "firmware")]
        "fw-sweep" => compare::cmd_fw_sweep(&args[1..]),
        #[cfg(feature = "firmware")]
        "fw-diff" => compare::cmd_fw_diff(&args[1..]),
        #[cfg(feature = "firmware")]
        "fw-grom" => compare::cmd_fw_grom(&args[1..]),
        #[cfg(feature = "firmware")]
        "fw-snap" => compare::cmd_fw_snap(&args[1..]),
        #[cfg(feature = "firmware")]
        "fw-probe-gram" => compare::cmd_fw_probe_gram(&args[1..]),
        _ => {
            eprint!("{USAGE}");
            ExitCode::FAILURE
        }
    }
}

fn script_input(frame: usize) -> Input {
    // Drive through Intellivision title screens, "Players?" / "Level?" / "Speed?" keypad prompts,
    // and into active gameplay with directional inputs.
    let mut left = Controller::default();
    if (15..21).contains(&frame) || (135..141).contains(&frame) {
        left.action_top = true;
    } else if (35..41).contains(&frame) || (60..66).contains(&frame) || (110..116).contains(&frame)
    {
        left.keypad = 1 << 0; // Key 1 (1 player / level 1 / skill 1)
    } else if (85..91).contains(&frame) {
        left.keypad = 1 << 11; // Enter
    } else if (160..195).contains(&frame) {
        left.disc = Disc::E;
    } else if (200..235).contains(&frame) {
        left.disc = Disc::W;
    } else if (240..270).contains(&frame) {
        left.disc = Disc::N;
    } else if (275..295).contains(&frame) {
        left.disc = Disc::S;
    }
    Input { left, right: Controller::default() }
}

/// Parses a comma-separated input script `start-end:tok+tok,...` for frame `frame`.
/// Tokens: `n,s,e,w,ne,nw,se,sw,act,actl,actr,enter,clear,k0..k9`.
pub(crate) fn parse_script_input(spec: &str, frame: usize) -> Input {
    let mut left = Controller::default();
    for segment in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let Some((range, actions)) = segment.split_once(':') else { continue };
        let Some((lo, hi)) = range.split_once('-') else { continue };
        let (Ok(lo), Ok(hi)) = (lo.trim().parse::<usize>(), hi.trim().parse::<usize>()) else {
            continue;
        };
        if !(lo..hi).contains(&frame) {
            continue;
        }
        for tok in actions.split('+').map(str::trim) {
            match tok {
                "n" => left.disc = Disc::N,
                "s" => left.disc = Disc::S,
                "e" => left.disc = Disc::E,
                "w" => left.disc = Disc::W,
                "ne" => left.disc = Disc::Ne,
                "nw" => left.disc = Disc::Nw,
                "se" => left.disc = Disc::Se,
                "sw" => left.disc = Disc::Sw,
                "act" => left.action_top = true,
                "actl" => left.action_left = true,
                "actr" => left.action_right = true,
                "enter" => left.keypad |= 1 << 11,
                "clear" => left.keypad |= 1 << 9,
                "k0" => left.keypad |= 1 << 10,
                "k1" => left.keypad |= 1 << 0,
                "k2" => left.keypad |= 1 << 1,
                "k3" => left.keypad |= 1 << 2,
                "k4" => left.keypad |= 1 << 3,
                "k5" => left.keypad |= 1 << 4,
                "k6" => left.keypad |= 1 << 5,
                "k7" => left.keypad |= 1 << 6,
                "k8" => left.keypad |= 1 << 7,
                "k9" => left.keypad |= 1 << 8,
                _ => {}
            }
        }
    }
    Input { left, right: Controller::default() }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3)
    })
}

fn fnv1a_i16(samples: &[i16]) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    for &s in samples {
        for b in s.to_le_bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    h
}

fn hash_memory(console: &Console) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    for &b in &console.bus.scratch_ram {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3);
    }
    for &w in &console.bus.system_ram {
        for b in w.to_le_bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    for &b in &console.bus.gram {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

struct DevArgs {
    path: String,
    frames: usize,
    out: Option<String>,
}

fn parse_dev_args(args: &[String], default_frames: usize) -> Option<DevArgs> {
    let path = args.first()?.clone();
    let mut frames = default_frames;
    let mut out = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--frames" => {
                i += 1;
                frames = args.get(i)?.parse().ok()?;
            }
            "--out" => {
                i += 1;
                out = Some(args.get(i)?.clone());
            }
            "--headless" => {}
            other => {
                if let Ok(v) = other.parse::<usize>() {
                    frames = v;
                }
            }
        }
        i += 1;
    }
    Some(DevArgs { path, frames, out })
}

fn distinct_colors(fb: &[u8]) -> usize {
    let mut set: HashSet<[u8; 3]> = HashSet::new();
    for px in fb.as_chunks::<4>().0 {
        set.insert([px[0], px[1], px[2]]);
    }
    set.len()
}

fn cmd_survey(args: &[String]) -> ExitCode {
    let Some(dir) = args.first() else {
        eprintln!("survey requires a directory path");
        return ExitCode::FAILURE;
    };
    let frames: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(150);

    let mut entries: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(rd) => rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                !name.contains("[BIOS]")
                    && matches!(
                        p.extension()
                            .and_then(|e| e.to_str())
                            .map(|s| s.to_ascii_lowercase())
                            .as_deref(),
                        Some("zip" | "int" | "bin" | "rom")
                    )
            })
            .collect(),
        Err(e) => {
            eprintln!("cannot read {dir}: {e}");
            return ExitCode::FAILURE;
        }
    };
    entries.sort();

    let mut total = 0usize;
    let mut loaded = 0usize;
    let mut display_on = 0usize;
    let mut multi_color = 0usize;
    let mut custom_isr = 0usize;
    let mut active_motion = 0usize;
    let mut with_mobs = 0usize;
    let mut end_multi_color = 0usize;
    let mut exec_hist: BTreeMap<u16, (usize, u64, String)> = BTreeMap::new();

    for path in &entries {
        total += 1;
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("?").to_string();
        let Ok(bytes) = fs::read(path) else { continue };
        let Ok(mut console) = Console::load(&bytes, &Settings::standard()) else {
            eprintln!("FAIL load: {name}");
            continue;
        };
        loaded += 1;

        let mut prev_hash = 0u64;
        let mut frame_changes = 0usize;
        let mut saw_display = false;
        let mut max_colors = 0usize;
        let mut saw_mobs = false;

        for f in 0..frames {
            console.run_frame(script_input(f));
            if console.bus.stic.is_display_active() {
                saw_display = true;
            }
            if f == 15 || f == 45 || f == 100 || f == 180 || f == frames - 1 {
                let c = distinct_colors(console.framebuffer());
                if c > max_colors {
                    max_colors = c;
                }
            }
            if f >= 140 && f % 10 == 0 {
                let h = fnv1a(console.framebuffer());
                if prev_hash != 0 && h != prev_hash {
                    frame_changes += 1;
                }
                prev_hash = h;
                if (0..8).any(|m| {
                    let xr = console.bus.stic.regs[m];
                    (xr & 0xFF) != 0 && (xr & 0x0200) != 0
                }) {
                    saw_mobs = true;
                }
            }
        }
        let end_colors = distinct_colors(console.framebuffer());
        if saw_mobs {
            with_mobs += 1;
        }
        if end_colors >= 2 {
            end_multi_color += 1;
        }

        if saw_display {
            display_on += 1;
        }
        if max_colors >= 2 {
            multi_color += 1;
        }
        let isr_vec =
            u16::from(console.bus.scratch_ram[0]) | (u16::from(console.bus.scratch_ram[1]) << 8);
        if isr_vec != ivemu_core::exec::DEFAULT_ISR_TRAP && isr_vec != 0 {
            custom_isr += 1;
        }
        if frame_changes > 0 {
            active_motion += 1;
        }

        for &(addr, count) in &console.bus.exec_state.unhandled_calls {
            let entry = exec_hist.entry(addr).or_insert((0, 0, name.clone()));
            entry.0 += 1;
            entry.1 += u64::from(count);
        }
    }

    println!("Surveyed {total} ROMs ({frames} frames each):");
    println!("  loaded:        {loaded}/{total}");
    println!("  display_on:    {display_on}/{loaded}");
    println!("  multi_color:   {multi_color}/{loaded}");
    println!("  custom_isr:    {custom_isr}/{loaded}");
    println!("  active_motion: {active_motion}/{loaded}");
    println!("  with_mobs:     {with_mobs}/{loaded}");
    println!("  end_picture:   {end_multi_color}/{loaded}");
    println!("\nTop unhandled EXEC entry points (by games affected):");
    let mut ranked: Vec<(u16, usize, u64, String)> =
        exec_hist.into_iter().map(|(a, (g, c, ex))| (a, g, c, ex)).collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));
    for (addr, games, calls, example) in ranked.iter().take(40) {
        println!("  ${addr:04X}  games={games:3}  calls={calls:8}  e.g. {example}");
    }
    ExitCode::SUCCESS
}

fn cmd_inspect(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("inspect requires a ROM path");
        return ExitCode::FAILURE;
    };
    let mut frames: usize = 150;
    let mut script_spec: Option<String> = None;
    let mut state_path: Option<String> = None;
    let mut trace_play = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--frames" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|s| s.parse().ok()) {
                    frames = v;
                }
            }
            "--script" => {
                i += 1;
                script_spec = args.get(i).cloned();
            }
            "--state" => {
                i += 1;
                state_path = args.get(i).cloned();
            }
            "--trace-play" => {
                trace_play = true;
            }
            "--backtab" => {}
            other => {
                if let Ok(v) = other.parse::<usize>() {
                    frames = v;
                }
            }
        }
        i += 1;
    }
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("read failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut console = match Console::load(&bytes, &Settings::standard()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("load failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(ref spath) = state_path {
        let sbytes = match fs::read(spath) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("read state failed: {e}");
                return ExitCode::FAILURE;
            }
        };
        if let Err(e) = console.load_state(&sbytes) {
            eprintln!("load_state failed: {e}");
            return ExitCode::FAILURE;
        }
        println!("Loaded savestate: {spath}");
    }
    println!(
        "Layout: {} ({} words)",
        console.cartridge().layout_name(),
        console.cartridge().rom_words()
    );
    let mut prev_state = (0u16, 0u8, 0u16, 0u16);
    let mut prev_mob0 = (0u16, 0u16);
    for f in 0..frames {
        let inp = if let Some(ref spec) = script_spec {
            parse_script_input(spec, f)
        } else {
            script_input(f)
        };
        console.run_frame(inp);
        if trace_play {
            let tbl = console.bus.system_ram[0x015D];
            let s76 = console.bus.scratch_ram[0x76];
            let s73 = console.bus.scratch_ram[0x73];
            let obj0_attr = console.bus.system_ram[0x011D];
            let isr_v = u16::from(console.bus.scratch_ram[0])
                | (u16::from(console.bus.scratch_ram[1]) << 8);
            let cur = (tbl, s76, isr_v, obj0_attr);
            let sp = console.cpu.sp();
            let m0x = console.bus.stic.regs[0] & 0xFF;
            let m0y = console.bus.stic.regs[8] & 0x7F;
            let jumped = m0x.abs_diff(prev_mob0.0) > 6 || m0y.abs_diff(prev_mob0.1) > 6;
            if cur != prev_state || jumped || !(0x02F0..=0x0318).contains(&sp) || f % 60 == 0 {
                let lives = (console.bus.system_ram[11 * 20] >> 3) & 0xFF;
                let sbe = console.bus.scratch_ram[0xBE];
                let sbc = console.bus.scratch_ram[0xBC];
                let se1 = console.bus.scratch_ram[0xE1];
                println!(
                    "  f={f:4} PC=${:04X} SP=${sp:04X} $031D=${obj0_attr:04X} $01BE=${sbe:02X} $01BC=${sbc:02X} $01E1=${se1:02X} $0173=${s73:02X} lives={lives} M0=({m0x:3},{m0y:3})",
                    console.cpu.pc(),
                );
                prev_state = cur;
            }
            prev_mob0 = (m0x, m0y);
        }
    }
    let hdr = console.bus.exec_state.header;
    let isr = u16::from(console.bus.scratch_ram[0]) | (u16::from(console.bus.scratch_ram[1]) << 8);
    println!(
        "Header: mob=${:04X} proc=${:04X} start=${:04X} bg=${:04X} gram=${:04X} title=${:04X} flags=${:04X} mode={}",
        hdr.mob_pic_base,
        hdr.process_table,
        hdr.program_start,
        hdr.bg_pic_base,
        hdr.gram_pic_base,
        hdr.title_ptr,
        hdr.flags,
        hdr.display_mode
    );
    println!(
        "After {frames} frames: PC=${:04X} SP=${:04X} I={} phase={:?} isr=${isr:04X} display={} colors={}",
        console.cpu.pc(),
        console.cpu.sp(),
        console.cpu.flag_i,
        console.bus.exec_state.phase,
        console.bus.stic.is_display_active(),
        distinct_colors(console.framebuffer())
    );
    if args.iter().any(|a| a == "--backtab") {
        let s = &console.bus.stic;
        println!(
            "STIC: fg_bg={} border={} delay=({},{}) ext={} cs={:?}",
            s.fg_bg_mode,
            s.regs[0x2C],
            s.regs[0x30],
            s.regs[0x31],
            s.regs[0x32],
            &s.regs[0x28..0x2C]
        );
        for m in 0..8 {
            println!(
                "  MOB{m}: X={:04X} Y={:04X} A={:04X} C={:04X}",
                s.regs[m],
                s.regs[8 + m],
                s.regs[16 + m],
                s.regs[24 + m]
            );
        }
        println!("BACKTAB (20x12, G=GROM card, R=GRAM card):");
        for row in 0..12usize {
            print!("  r{row:02}:");
            for col in 0..20usize {
                let w = console.bus.system_ram[row * 20 + col];
                if (w & 0x0800) != 0 {
                    let card = (w >> 3) & 0x3F;
                    print!(" R{card:02}");
                } else {
                    let card = (w >> 3) & 0xFF;
                    print!(" {card:3}");
                }
            }
            println!();
        }
    }
    if !console.bus.exec_state.unhandled_calls.is_empty() {
        println!("Unhandled EXEC calls:");
        for &(a, c) in &console.bus.exec_state.unhandled_calls {
            println!("  ${a:04X}: {c}x");
        }
    }
    ExitCode::SUCCESS
}

fn cmd_calls(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("calls requires a ROM path");
        return ExitCode::FAILURE;
    };
    let frames: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(120);
    let Ok(bytes) = fs::read(path) else { return ExitCode::FAILURE };
    let Ok(mut console) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::FAILURE;
    };
    let mut seen: BTreeMap<u16, usize> = BTreeMap::new();
    for f in 0..frames {
        console.run_frame_stepped(script_input(f), &mut |cpu, bus| {
            let pc = cpu.pc();
            if (0x1000..=0x1FFF).contains(&pc)
                && !matches!(pc, 0x1000 | 0x1004..=0x101D | 0x1026 | 0x1030 | 0x1034..=0x103C)
            {
                let cnt = seen.entry(pc).or_insert(0);
                *cnt += 1;
                if *cnt <= 2 {
                    let r5 = cpu.r[5];
                    let w0 = bus.cartridge.read(r5).unwrap_or(0xFFFF);
                    let w1 = bus.cartridge.read(r5.wrapping_add(1)).unwrap_or(0xFFFF);
                    let w2 = bus.cartridge.read(r5.wrapping_add(2)).unwrap_or(0xFFFF);
                    let w3 = bus.cartridge.read(r5.wrapping_add(3)).unwrap_or(0xFFFF);
                    println!(
                        "f={f:3} EXEC ${pc:04X}  R0={:04X} R1={:04X} R2={:04X} R3={:04X} R4={:04X} R5={:04X} SP={:04X}  [R5]: {:04X} {:04X} {:04X} {:04X}",
                        cpu.r[0], cpu.r[1], cpu.r[2], cpu.r[3], cpu.r[4], r5, cpu.r[6], w0, w1, w2, w3
                    );
                }
            }
        });
    }
    ExitCode::SUCCESS
}

fn cmd_callinfo(args: &[String]) -> ExitCode {
    if args.len() < 2 {
        eprintln!("usage: ivemu-dev callinfo <dir> <hex_addr> [max_examples]");
        return ExitCode::FAILURE;
    }
    let dir = &args[0];
    let target = u16::from_str_radix(args[1].trim_start_matches('$').trim_start_matches("0x"), 16)
        .unwrap_or(0);
    let limit: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(8);

    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    let n = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                    !n.contains("[BIOS]") && n.ends_with(".zip")
                })
                .collect()
        })
        .unwrap_or_default();
    entries.sort();

    let mut shown = 0usize;
    for path in &entries {
        if shown >= limit {
            break;
        }
        let Ok(bytes) = fs::read(path) else { continue };
        let Ok(mut console) = Console::load(&bytes, &Settings::standard()) else { continue };
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("?");
        let mut hit = false;
        for f in 0..80 {
            if hit {
                break;
            }
            console.run_frame_stepped(script_input(f), &mut |cpu, bus| {
                if !hit && cpu.pc() == target {
                    hit = true;
                    let r5 = cpu.r[5];
                    let w0 = bus.cartridge.read(r5).unwrap_or(0xFFFF);
                    let w1 = bus.cartridge.read(r5.wrapping_add(1)).unwrap_or(0xFFFF);
                    let w2 = bus.cartridge.read(r5.wrapping_add(2)).unwrap_or(0xFFFF);
                    let w3 = bus.cartridge.read(r5.wrapping_add(3)).unwrap_or(0xFFFF);
                    let r1 = cpu.r[1];
                    let d0 = bus.cartridge.read(r1).unwrap_or(0xFFFF);
                    let d1 = bus.cartridge.read(r1.wrapping_add(1)).unwrap_or(0xFFFF);
                    println!(
                        "{name}: f={f} R0={:04X} R1={:04X}({:04X},{:04X}) R2={:04X} R3={:04X} R4={:04X} R5={:04X} SP={:04X} [R5]={:04X} {:04X} {:04X} {:04X}",
                        cpu.r[0], r1, d0, d1, cpu.r[2], cpu.r[3], cpu.r[4], r5, cpu.r[6], w0, w1, w2, w3
                    );
                }
            });
        }
        if hit {
            shown += 1;
        }
    }
    ExitCode::SUCCESS
}

fn cmd_run(args: &[String]) -> ExitCode {
    let Some(opts) = parse_dev_args(args, 300) else { return ExitCode::FAILURE };
    let Ok(bytes) = fs::read(&opts.path) else { return ExitCode::FAILURE };
    let Ok(mut console) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::from(3);
    };
    let t0 = Instant::now();
    for f in 0..opts.frames {
        console.run_frame(script_input(f));
    }
    let us = t0.elapsed().as_secs_f64() * 1e6 / opts.frames.max(1) as f64;
    let fb_hash = fnv1a(console.framebuffer());
    let ram_hash = hash_memory(&console);
    println!("{{\"us\":{us:.3},\"ram\":\"{ram_hash:016x}\",\"picture\":\"{fb_hash:016x}\"}}");
    ExitCode::SUCCESS
}

fn cmd_core(args: &[String]) -> ExitCode {
    let Some(opts) = parse_dev_args(args, 300) else { return ExitCode::FAILURE };
    let Some(out) = opts.out.as_deref() else {
        return cmd_run(args);
    };
    let Ok(bytes) = fs::read(&opts.path) else { return ExitCode::FAILURE };
    let Ok(mut console) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::from(3);
    };
    let mut buf = Vec::with_capacity(opts.frames * 8);
    for f in 0..opts.frames {
        console.run_frame(script_input(f));
        let mem = hash_memory(&console);
        let snd = fnv1a_i16(console.audio_samples());
        let combined = mem ^ snd.rotate_left(17);
        buf.extend_from_slice(&combined.to_le_bytes());
    }
    if let Err(e) = fs::write(out, buf) {
        eprintln!("{out}: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn cmd_reload(args: &[String]) -> ExitCode {
    let Some(opts) = parse_dev_args(args, 120) else { return ExitCode::FAILURE };
    let Ok(bytes) = fs::read(&opts.path) else { return ExitCode::FAILURE };
    let Ok(mut a) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::from(3);
    };
    let Ok(mut b) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::from(3);
    };
    let mid = (opts.frames / 2).max(1);
    for f in 0..mid {
        a.run_frame(script_input(f));
    }
    let snap = a.save_state();
    if let Err(e) = b.load_state(&snap) {
        eprintln!("load_state failed: {e}");
        return ExitCode::FAILURE;
    }
    for f in mid..opts.frames {
        a.run_frame(script_input(f));
        b.run_frame(script_input(f));
        if a.framebuffer() != b.framebuffer()
            || a.audio_samples() != b.audio_samples()
            || hash_memory(&a) != hash_memory(&b)
        {
            eprintln!("reload diverged at frame {f}");
            return ExitCode::FAILURE;
        }
    }
    println!("reload ok ({} frames, state={} bytes)", opts.frames, snap.len());
    ExitCode::SUCCESS
}

fn cmd_verify(args: &[String]) -> ExitCode {
    let Some(opts) = parse_dev_args(args, 60) else { return ExitCode::FAILURE };
    let Ok(bytes) = fs::read(&opts.path) else { return ExitCode::FAILURE };
    if let Some(out) = opts.out.as_deref() {
        let Ok(mut console) = Console::load(&bytes, &Settings::standard()) else {
            return ExitCode::from(3);
        };
        let mut buf = Vec::with_capacity(opts.frames * 32);
        for f in 0..opts.frames {
            console.run_frame(script_input(f));
            let mem = hash_memory(&console);
            let pic = fnv1a(console.framebuffer());
            let snd = fnv1a_i16(console.audio_samples());
            let st = fnv1a(&console.save_state());
            buf.extend_from_slice(&mem.to_le_bytes());
            buf.extend_from_slice(&pic.to_le_bytes());
            buf.extend_from_slice(&snd.to_le_bytes());
            buf.extend_from_slice(&st.to_le_bytes());
        }
        if let Err(e) = fs::write(out, buf) {
            eprintln!("{out}: {e}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
    let Ok(mut a) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::from(3);
    };
    let Ok(mut b) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::from(3);
    };
    for f in 0..opts.frames {
        a.run_frame(script_input(f));
        b.run_frame_stepped(script_input(f), &mut |_, _| {});
        if a.framebuffer() != b.framebuffer() || a.audio_samples() != b.audio_samples() {
            eprintln!("verify diverged at frame {f}");
            return ExitCode::FAILURE;
        }
    }
    println!("verify ok ({} frames)", opts.frames);
    ExitCode::SUCCESS
}

fn cmd_diag(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else { return ExitCode::FAILURE };
    let frames: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(240);
    let Ok(bytes) = fs::read(path) else { return ExitCode::FAILURE };
    let Ok(mut console) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::FAILURE;
    };
    let mut gram_active_attempts = 0u32;
    let mut gram_vblank_writes = 0u32;
    let mut stic_active_attempts = 0u32;
    let mut max_gram_off = 0u64;
    type GromCtx = Vec<(usize, u16, u16)>;
    let mut grom_hi_seen: BTreeMap<(usize, u16), GromCtx> = BTreeMap::new();
    for f in 0..frames {
        let frame_start_cyc = console.bus.total_cycles;
        console.run_frame_stepped(script_input(f), &mut |cpu, bus| {
            // Check if next instruction is MVO@ (0x248..0x27F) writing to GRAM ($3800..$3FFF)
            // or STIC ($0000..$003F).
            let pc = cpu.pc();
            if pc >= 0x4800
                && let Some(op) = bus.cartridge.read(pc)
            {
                let op = op & 0x03FF;
                let dst = if (0x0248..=0x027F).contains(&op) {
                    let areg = usize::from((op >> 3) & 7);
                    Some(cpu.r[areg])
                } else if (0x0240..=0x0247).contains(&op) {
                    bus.cartridge.read(pc.wrapping_add(1))
                } else {
                    None
                };
                if let Some(a) = dst {
                    let off = bus.total_cycles.saturating_sub(frame_start_cyc);
                    if (0x3800..=0x3FFF).contains(&a) {
                        if off > max_gram_off {
                            max_gram_off = off;
                        }
                        if bus.in_vblank || !bus.stic.is_display_active() {
                            gram_vblank_writes += 1;
                        } else {
                            gram_active_attempts += 1;
                        }
                    } else if a <= 0x003F && !bus.in_vblank && bus.stic.is_display_active() {
                        stic_active_attempts += 1;
                    }
                }
            }
        });
        if f >= 130 && f % 8 == 0 {
            for r in 1..11usize {
                for c in 0..16usize {
                    let w = console.bus.system_ram[r * 20 + c];
                    let is_gram = (w & 0x0800) != 0;
                    let is_csq = !is_gram && (w & 0x1000) != 0;
                    if !is_gram && !is_csq {
                        let card = ((w >> 3) & 0xFF) as usize;
                        if card >= 96 {
                            let above = console.bus.system_ram[(r - 1) * 20 + c];
                            let below = console.bus.system_ram[(r + 1) * 20 + c];
                            let entry = grom_hi_seen.entry((card, w & 0x3FFF)).or_default();
                            if entry.len() < 3 && !entry.contains(&(c, above, below)) {
                                entry.push((c, above, below));
                            }
                        }
                    }
                }
            }
        }
    }
    if !grom_hi_seen.is_empty() {
        println!("GROM >= 96 seen in BACKTAB (card, word) -> [(col, above, below)]:");
        for ((card, w), ctx) in &grom_hi_seen {
            let s: Vec<String> =
                ctx.iter().map(|(c, a, b)| format!("(c={c:2}, ab={a:04X}, bl={b:04X})")).collect();
            println!("  GROM[{card:3}] w={w:04X}: {}", s.join(" "));
        }
    }
    println!(
        "DIAG writes: gram_ok={gram_vblank_writes} gram_dropped={gram_active_attempts} max_gram_cyc={max_gram_off} stic_dropped={stic_active_attempts}"
    );
    let stic = &console.bus.stic;
    println!(
        "STIC fg_bg={} border={} cs={:?} delay=({},{}) ext={}",
        stic.fg_bg_mode,
        stic.regs[0x2C],
        &stic.regs[0x28..0x2C],
        stic.regs[0x30],
        stic.regs[0x31],
        stic.regs[0x32]
    );
    for m in 0..8 {
        println!(
            "  MOB{m}: X={:04X}(x={} vis={} int={} xs={}) Y={:04X}(y={} yr={} y2={} y4={} xf={} yf={}) A={:04X}(card={} gram={} col={} prio={})",
            stic.regs[m],
            stic.regs[m] & 0xFF,
            (stic.regs[m] >> 9) & 1,
            (stic.regs[m] >> 8) & 1,
            (stic.regs[m] >> 10) & 1,
            stic.regs[8 + m],
            stic.regs[8 + m] & 0x7F,
            (stic.regs[8 + m] >> 7) & 1,
            (stic.regs[8 + m] >> 8) & 1,
            (stic.regs[8 + m] >> 9) & 1,
            (stic.regs[8 + m] >> 10) & 1,
            (stic.regs[8 + m] >> 11) & 1,
            stic.regs[16 + m],
            (stic.regs[16 + m] >> 3) & 0xFF,
            (stic.regs[16 + m] >> 11) & 1,
            (stic.regs[16 + m] & 7) | ((stic.regs[16 + m] >> 9) & 8),
            (stic.regs[16 + m] >> 13) & 1,
        );
    }
    println!("BACKTAB rows 0..3 and 8..11:");
    for r in [0usize, 1, 2, 3, 8, 9, 10, 11] {
        print!("  r{r:02}:");
        for c in 0..20 {
            print!(" {:04X}", console.bus.system_ram[r * 20 + c]);
        }
        println!();
    }
    // Test raw single-bit masks and all 16 Disc directions from a saved snapshot.
    let snap = console.save_state();
    // Advance 30 idle frames first so any startup animation settles.
    for _ in 0..30 {
        console.run_frame(Input::default());
    }
    let snap2 = console.save_state();
    let base_xy: Vec<(i32, i32)> = (0..8)
        .map(|m| {
            ((console.bus.stic.regs[m] & 0xFF) as i32, (console.bus.stic.regs[8 + m] & 0x7F) as i32)
        })
        .collect();
    for (name, disc) in [
        ("N(04)", Disc::N),
        ("S(01)", Disc::S),
        ("E(02)", Disc::E),
        ("W(08)", Disc::W),
        ("NE(16)", Disc::Ne),
        ("NW(1C)", Disc::Nw),
        ("SE(13)", Disc::Se),
        ("SW(19)", Disc::Sw),
    ] {
        console.load_state(&snap2).unwrap();
        let ctrl = Controller { disc, ..Controller::default() };
        for _ in 0..25 {
            console.run_frame(Input { left: ctrl, right: Controller::default() });
        }
        let deltas: Vec<String> = (0..8)
            .filter_map(|m| {
                let dx = (console.bus.stic.regs[m] & 0xFF) as i32 - base_xy[m].0;
                let dy = (console.bus.stic.regs[8 + m] & 0x7F) as i32 - base_xy[m].1;
                if dx != 0 || dy != 0 { Some(format!("M{m}:({dx:+},{dy:+})")) } else { None }
            })
            .collect();
        println!("  Hold {name}: {:?}", deltas);
    }
    console.load_state(&snap).unwrap();
    println!("EXEC MOBs ($031D..$035C) + $035D={:04X}:", console.bus.system_ram[0x015D]);
    for m in 0..8 {
        let b = 0x011D + m * 8;
        println!(
            "  OBJ{m}: {:04X} {:04X} {:04X} {:04X} {:04X} {:04X} {:04X} {:04X}",
            console.bus.system_ram[b],
            console.bus.system_ram[b + 1],
            console.bus.system_ram[b + 2],
            console.bus.system_ram[b + 3],
            console.bus.system_ram[b + 4],
            console.bus.system_ram[b + 5],
            console.bus.system_ram[b + 6],
            console.bus.system_ram[b + 7],
        );
    }
    // Print non-zero GRAM card counts and inspect GRAM cards 32..34 and 8..15.
    let nonzero_gram =
        (0..64).filter(|&c| console.bus.gram[c * 8..(c + 1) * 8].iter().any(|&b| b != 0)).count();
    println!("GRAM non-zero cards: {nonzero_gram}/64");
    for card in [10usize, 11, 19, 20, 21, 32, 33, 34, 35, 36] {
        let rows: Vec<String> =
            (0..8).map(|r| format!("{:02X}", console.bus.gram[card * 8 + r])).collect();
        println!("  GRAM[{card:02}]: {}", rows.join(" "));
    }
    // Check framebuffer row 0 (y=16..32) non-black pixel counts per 16px column (cols 0..20).
    let fb = console.framebuffer();
    let mut col_px = [0usize; 20];
    for (c, count) in col_px.iter_mut().enumerate() {
        for y in 16..32 {
            for x in (16 + c * 16)..(16 + (c + 1) * 16) {
                let p = (y * WIDTH + x) * 4;
                if fb[p] != 0 || fb[p + 1] != 0 || fb[p + 2] != 0 {
                    *count += 1;
                }
            }
        }
    }
    println!("FB row0 non-black px per col: {:?}", col_px);
    ExitCode::SUCCESS
}

fn cmd_shot(args: &[String]) -> ExitCode {
    if args.len() < 3 {
        eprintln!("usage: ivemu-dev shot <rom> <frames> <out.ppm>");
        return ExitCode::FAILURE;
    }
    let frames: usize = args[1].parse().unwrap_or(240);
    let Ok(bytes) = fs::read(&args[0]) else { return ExitCode::FAILURE };
    let Ok(mut console) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::FAILURE;
    };
    for f in 0..frames {
        console.run_frame(script_input(f));
    }
    let rgb = console.picture_rgb();
    let mut out = format!("P6\n{WIDTH} {HEIGHT}\n255\n").into_bytes();
    out.extend_from_slice(&rgb);
    if let Err(e) = fs::write(&args[2], &out) {
        eprintln!("write failed: {e}");
        return ExitCode::FAILURE;
    }
    println!("wrote {} ({WIDTH}x{HEIGHT} at frame {frames})", args[2]);
    ExitCode::SUCCESS
}
