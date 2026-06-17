//! Headless command mode. `ltbox-tui <subcommand> …` runs a single operation
//! non-interactively, streaming the engine's `live!` log straight to stdout,
//! and exits with a conventional status code. With no arguments the binary
//! launches the interactive TUI instead. This is what makes the tool
//! scriptable (CI, recovery one-liners, remote SSH) — not just an app.

use std::path::{Path, PathBuf};

use ltbox_patch::root_pipeline::{RootProvider, RootVersion};

use crate::{device, ops};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn usage() {
    println!(
        "ltbox-tui {VERSION} — Lenovo · Qualcomm EDL flash & root, headless.

USAGE:
    ltbox-tui                              launch the interactive TUI
    ltbox-tui <command> [args] [--loader <melf>]

COMMANDS:
    info                                   probe the connected device, print mode + identity
    flash <folder> [--wipe]                firmware flash (keep-data, or --wipe userdata)
    simple-flash <folder>                  verbatim flash, stock-script fidelity (no edits)
    root <provider> [--nightly] [--gki <zip>] [--superkey <k>] [--kpm <a,b>] [--magisk-apk <apk>] [--loader <melf>]
                                           provider: magisk|magiskfork|kernelsu|kernelsunext|sukisu|resukisu|apatch|folkpatch
    reboot <system|recovery|bootloader|edl>  reboot the device via ADB/Fastboot
    scan   [--loader <melf>]               list partitions across LUN 0..5 (printgpt)
    dump   <partition> <out.img> [--loader <melf>]
    write  <partition> <in.img>  [--loader <melf>]
    erase  <partition>           [--loader <melf>]
    decrypt <folder>                       decrypt rawprogram*.x → .xml in place
    version | --version                    print version
    help | -h | --help                     this help

NOTES:
    --loader defaults to an `xbl_s_devprg_ns.melf` / qsahara manifest found in
    the working directory. EDL ops leave the device in EDL for chaining; `flash`
    and `reboot` boot it afterward."
    );
}

/// Extract `--loader <path>` / `--loader=<path>`, returning it plus the args
/// with the flag removed.
fn take_loader(args: &[String]) -> (Option<PathBuf>, Vec<String>) {
    let mut loader = None;
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if let Some(v) = a.strip_prefix("--loader=") {
            loader = Some(PathBuf::from(v));
        } else if a == "--loader" {
            if let Some(v) = args.get(i + 1) {
                loader = Some(PathBuf::from(v));
                i += 1;
            }
        } else {
            rest.push(a.clone());
        }
        i += 1;
    }
    (loader, rest)
}

/// Remove a boolean flag, returning whether it was present + the rest.
fn take_flag(args: &[String], name: &str) -> (bool, Vec<String>) {
    let mut present = false;
    let rest = args
        .iter()
        .filter(|a| {
            if a.as_str() == name {
                present = true;
                false
            } else {
                true
            }
        })
        .cloned()
        .collect();
    (present, rest)
}

/// Remove `--name <value>` / `--name=value`, returning the value + the rest.
fn take_value(args: &[String], name: &str) -> (Option<String>, Vec<String>) {
    let eq = format!("{name}=");
    let mut value = None;
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if let Some(v) = a.strip_prefix(&eq) {
            value = Some(v.to_string());
        } else if a == name {
            if let Some(v) = args.get(i + 1) {
                value = Some(v.clone());
                i += 1;
            }
        } else {
            rest.push(a.clone());
        }
        i += 1;
    }
    (value, rest)
}

fn parse_provider(s: &str) -> Option<RootProvider> {
    Some(match s.to_ascii_lowercase().as_str() {
        "magisk" => RootProvider::Magisk,
        "magiskfork" | "magisk-fork" | "magiskforks" => RootProvider::MagiskFork,
        "kernelsu" | "ksu" => RootProvider::KernelSU,
        "kernelsunext" | "ksunext" | "ksu-next" => RootProvider::KernelSUNext,
        "sukisu" => RootProvider::SukiSU,
        "resukisu" => RootProvider::ReSukiSU,
        "apatch" => RootProvider::APatch,
        "folkpatch" | "folk" => RootProvider::FolkPatch,
        _ => return None,
    })
}

/// Resolve the loader: explicit `--loader`, else scan the working directory.
fn resolve_loader(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        return Ok(p);
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    ops::find_edl_loader(&cwd).ok_or_else(|| {
        "no --loader given and no .melf / qsahara manifest found in the working directory"
            .to_string()
    })
}

fn report(label: &str, r: Result<(), String>) -> i32 {
    match r {
        Ok(()) => {
            println!("[ok] {label}");
            0
        }
        Err(e) => {
            eprintln!("[error] {label}: {e}");
            1
        }
    }
}

fn run_root(args: &[String]) -> i32 {
    let (nightly, a) = take_flag(args, "--nightly");
    let (gki_zip, a) = take_value(&a, "--gki");
    let (superkey, a) = take_value(&a, "--superkey");
    let (kpm, a) = take_value(&a, "--kpm");
    let (magisk_apk, a) = take_value(&a, "--magisk-apk");
    let (loader, a) = take_loader(&a);

    let Some(provider_str) = a.first().cloned() else {
        eprintln!("root: missing <provider>");
        return 2;
    };
    let Some(provider) = parse_provider(&provider_str) else {
        eprintln!("root: unknown provider '{provider_str}'");
        return 2;
    };
    let loader = match resolve_loader(loader) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[error] root: {e}");
            return 2;
        }
    };

    let root_args = ops::RootArgs {
        provider,
        version: if nightly {
            RootVersion::Nightly
        } else {
            RootVersion::Stable
        },
        gki_mode: gki_zip.is_some(),
        gki_zip: gki_zip.map(PathBuf::from),
        superkey: superkey.unwrap_or_default(),
        kpm_paths: kpm
            .map(|s| {
                s.split(',')
                    .filter(|x| !x.is_empty())
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default(),
        magisk_forks_apk: magisk_apk.map(PathBuf::from),
        loader,
    };
    report(&format!("root {provider_str}"), ops::root(root_args))
}

pub fn run(args: &[String]) -> i32 {
    let (cmd, rest) = match args.split_first() {
        Some((c, r)) => (c.as_str(), r),
        None => {
            usage();
            return 2;
        }
    };

    match cmd {
        "help" | "-h" | "--help" => {
            usage();
            0
        }
        "version" | "--version" | "-V" => {
            println!("ltbox-tui {VERSION}");
            0
        }
        "info" => {
            let d = device::probe();
            println!("mode: {}", d.mode.label());
            for (k, v) in d.rows {
                println!("  {k:>8}: {v}");
            }
            0
        }
        "flash" => {
            let (wipe, positional) = take_flag(rest, "--wipe");
            match positional.first() {
                Some(folder) => report(
                    if wipe { "flash --wipe" } else { "flash" },
                    ops::flash_firmware(folder, wipe),
                ),
                None => {
                    eprintln!("flash: missing <folder>");
                    2
                }
            }
        }
        "simple-flash" => match rest.first() {
            Some(folder) => report("simple-flash", ops::simple_flash(folder)),
            None => {
                eprintln!("simple-flash: missing <folder>");
                2
            }
        },
        "root" => run_root(rest),
        "reboot" => match rest.first().map(String::as_str) {
            Some(t @ ("system" | "recovery" | "bootloader" | "edl")) => {
                report(&format!("reboot {t}"), ops::reboot(t))
            }
            _ => {
                eprintln!("reboot: target must be system|recovery|bootloader|edl");
                2
            }
        },
        "decrypt" => match rest.first() {
            Some(folder) => match ops::decrypt_folder(Path::new(folder)) {
                Ok(n) => {
                    println!("[ok] decrypt: {n} file(s)");
                    0
                }
                Err(e) => {
                    eprintln!("[error] decrypt: {e}");
                    1
                }
            },
            None => {
                eprintln!("decrypt: missing <folder>");
                2
            }
        },
        "scan" => {
            let (loader, _) = take_loader(rest);
            match resolve_loader(loader) {
                Ok(l) => report("scan", ops::scan_partitions(&l)),
                Err(e) => {
                    eprintln!("[error] scan: {e}");
                    2
                }
            }
        }
        "dump" => {
            let (loader, positional) = take_loader(rest);
            match (positional.first(), positional.get(1)) {
                (Some(part), Some(out)) => match resolve_loader(loader) {
                    Ok(l) => report(
                        &format!("dump {part}"),
                        ops::dump_partition(&l, part, Path::new(out)),
                    ),
                    Err(e) => {
                        eprintln!("[error] dump: {e}");
                        2
                    }
                },
                _ => {
                    eprintln!("dump: needs <partition> <out.img>");
                    2
                }
            }
        }
        "write" => {
            let (loader, positional) = take_loader(rest);
            match (positional.first(), positional.get(1)) {
                (Some(part), Some(img)) => match resolve_loader(loader) {
                    Ok(l) => report(
                        &format!("write {part}"),
                        ops::write_partition(&l, part, Path::new(img)),
                    ),
                    Err(e) => {
                        eprintln!("[error] write: {e}");
                        2
                    }
                },
                _ => {
                    eprintln!("write: needs <partition> <in.img>");
                    2
                }
            }
        }
        "erase" => {
            let (loader, positional) = take_loader(rest);
            match positional.first() {
                Some(part) => match resolve_loader(loader) {
                    Ok(l) => report(&format!("erase {part}"), ops::erase_partition(&l, part)),
                    Err(e) => {
                        eprintln!("[error] erase: {e}");
                        2
                    }
                },
                None => {
                    eprintln!("erase: needs <partition>");
                    2
                }
            }
        }
        other => {
            eprintln!("unknown command: {other}\n");
            usage();
            2
        }
    }
}
