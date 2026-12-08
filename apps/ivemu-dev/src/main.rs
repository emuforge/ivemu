//! Developer tool for ivemu: headless runs, savestate/determinism checks, library-wide EXEC
//! call-site surveys, and (behind `--features firmware`) boundary watching against a developer's
//! own console dump via `forge-firmware`.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use ivemu_core::{Console, Controller, Disc, HEIGHT, Input, Settings, WIDTH};

#[cfg(feature = "firmware")]
const KNOWN_EXEC_DUMPS: &[forge_firmware::Known] = &[
    forge_firmware::Known {
        sha1: "5a65b922b562cb1f57dab51b73151283f0e20c7a",
        name: "Intellivision Executive ROM (World)",
    },
    forge_firmware::Known {
        sha1: "507120a557188022d275478642041f8665f97e29",
        name: "Intellivision II Executive ROM",
    },
    forge_firmware::Known {
        sha1: "b7ccb38b881d7f8426cd6f1f8a7aabbd31784fc5",
        name: "Intellivision ECS EXEC-BASIC ROM (24 KB, not base EXEC)",
    },
];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
        return ExitCode::FAILURE;
    }

    match args[0].as_str() {
        "survey" => cmd_survey(&args[1..]),
        "run" => cmd_run(&args[1..]),
        "reload" => cmd_reload(&args[1..]),
        "verify" => cmd_verify(&args[1..]),
        "core" => cmd_core(&args[1..]),
        "inspect" => cmd_inspect(&args[1..]),
        "calls" => cmd_calls(&args[1..]),
        "callinfo" => cmd_callinfo(&args[1..]),
        #[cfg(feature = "firmware")]
        "identify-firmware" => cmd_identify_firmware(&args[1..]),
        _ => {
            usage();
            ExitCode::FAILURE
        }
    }
}

fn usage() {
    eprintln!(
        "usage: ivemu-dev <command> [args...]\n\
         commands:\n\
         \x20 survey <dir> [frames]     run all games in dir and summarize video + EXEC calls\n\
         \x20 inspect <rom> [frames]    detailed header, ISR, EXEC call, and screen report for one ROM\n\
         \x20 run <rom> [frames]        run frames and report timing (us/frame) and hashes\n\
         \x20 reload <rom> [frames]     verify savestate roundtrip determinism\n\
         \x20 verify <rom> [frames]     verify stepped vs normal frame execution equality\n\
         \x20 core <rom> [frames]       benchmark pure core frame rate"
    );
}

fn script_input(frame: usize) -> Input {
    // Press top action button / key 1 / Enter periodically to advance title screens and menus.
    let mut left = Controller::default();
    if (20..26).contains(&frame) || (60..66).contains(&frame) {
        left.action_top = true;
    } else if (35..41).contains(&frame) || (80..86).contains(&frame) {
        left.keypad = 1 << 11; // Enter
    } else if (48..54).contains(&frame) {
        left.keypad = 1 << 0; // Key 1
    } else if (95..110).contains(&frame) {
        left.disc = Disc::E;
    }
    Input { left, right: Controller::default() }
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

        for f in 0..frames {
            console.run_frame(script_input(f));
            if console.bus.stic.display_enabled {
                saw_display = true;
            }
            if f == 15 || f == 45 || f == 90 || f == frames - 1 {
                let c = distinct_colors(console.framebuffer());
                if c > max_colors {
                    max_colors = c;
                }
            }
            if f >= 70 && f % 10 == 0 {
                let h = fnv1a(console.framebuffer());
                if prev_hash != 0 && h != prev_hash {
                    frame_changes += 1;
                }
                prev_hash = h;
            }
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
    let frames: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(150);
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
    println!(
        "Layout: {} ({} words)",
        console.cartridge().layout_name(),
        console.cartridge().rom_words()
    );
    for f in 0..frames {
        console.run_frame(script_input(f));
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
        console.bus.stic.display_enabled,
        distinct_colors(console.framebuffer())
    );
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
    let Some(path) = args.first() else { return ExitCode::FAILURE };
    let frames: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(300);
    let Ok(bytes) = fs::read(path) else { return ExitCode::FAILURE };
    let Ok(mut console) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::FAILURE;
    };
    let t0 = Instant::now();
    for f in 0..frames {
        console.run_frame(script_input(f));
    }
    let us = t0.elapsed().as_micros() as f64 / frames.max(1) as f64;
    let fb_hash = fnv1a(console.framebuffer());
    let ram_hash = fnv1a(&console.bus.scratch_ram);
    println!(
        "frames={frames} us={us:.2} fb={fb_hash:016x} ram={ram_hash:016x} size={WIDTH}x{HEIGHT}"
    );
    ExitCode::SUCCESS
}

fn cmd_core(args: &[String]) -> ExitCode {
    cmd_run(args)
}

fn cmd_reload(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else { return ExitCode::FAILURE };
    let frames: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(120);
    let Ok(bytes) = fs::read(path) else { return ExitCode::FAILURE };
    let Ok(mut a) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::FAILURE;
    };
    let Ok(mut b) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::FAILURE;
    };
    let mid = frames / 2;
    for f in 0..mid {
        a.run_frame(script_input(f));
    }
    let snap = a.save_state();
    if let Err(e) = b.load_state(&snap) {
        eprintln!("load_state failed: {e}");
        return ExitCode::FAILURE;
    }
    for f in mid..frames {
        a.run_frame(script_input(f));
        b.run_frame(script_input(f));
        if a.framebuffer() != b.framebuffer() || a.audio_samples() != b.audio_samples() {
            eprintln!("reload diverged at frame {f}");
            return ExitCode::FAILURE;
        }
    }
    println!("reload ok ({frames} frames, state={} bytes)", snap.len());
    ExitCode::SUCCESS
}

fn cmd_verify(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else { return ExitCode::FAILURE };
    let frames: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(60);
    let Ok(bytes) = fs::read(path) else { return ExitCode::FAILURE };
    let Ok(mut a) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::FAILURE;
    };
    let Ok(mut b) = Console::load(&bytes, &Settings::standard()) else {
        return ExitCode::FAILURE;
    };
    for f in 0..frames {
        a.run_frame(script_input(f));
        b.run_frame_stepped(script_input(f), &mut |_, _| {});
        if a.framebuffer() != b.framebuffer() || a.audio_samples() != b.audio_samples() {
            eprintln!("verify diverged at frame {f}");
            return ExitCode::FAILURE;
        }
    }
    println!("verify ok ({frames} frames)");
    ExitCode::SUCCESS
}

#[cfg(feature = "firmware")]
fn cmd_identify_firmware(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else { return ExitCode::FAILURE };
    let Ok(bytes) = fs::read(path) else {
        eprintln!("cannot read {path}");
        return ExitCode::FAILURE;
    };
    match forge_firmware::identify(&bytes, KNOWN_EXEC_DUMPS) {
        Ok(name) => println!("{name} ({} bytes)", bytes.len()),
        Err(sha1) => println!("unknown dump: sha1={sha1} ({} bytes)", bytes.len()),
    }
    ExitCode::SUCCESS
}
