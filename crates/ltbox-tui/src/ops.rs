//! Orchestration glue — the thin helpers the GUI keeps private (`find_edl_loader`,
//! `transition_to_edl`, `open_edl_session`) reimplemented against the public
//! `ltbox-device` / `ltbox-patch` APIs, plus the operation entry points the TUI
//! spawns on a worker thread. Every step streams through the `live!` macro into
//! `ltbox_core::live_sink`, which the UI loop drains each frame.

use std::path::{Path, PathBuf};

use ltbox_core::live;
use ltbox_patch::root_pipeline::{self as rp, RootFamily, RootProvider, RootVersion};

/// Result of a worker operation, sent back to the UI thread.
pub struct OpResult {
    pub title: String,
    pub outcome: Result<(), String>,
}

/// Locate an EDL programmer loader inside `dir`: a `*.melf` / `*.mbn` / `*.elf`
/// single blob (preferring one whose name carries the `devprg` marker), or the
/// `qsahara_device_programmer.{xml,x}` multi-image manifest.
pub fn find_edl_loader(dir: &Path) -> Option<PathBuf> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut blobs: Vec<PathBuf> = Vec::new();
    let mut manifest: Option<PathBuf> = None;
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".melf") || lower.ends_with(".mbn") || lower.ends_with(".elf") {
            blobs.push(p.clone());
        }
        if lower == "qsahara_device_programmer.xml" || lower == "qsahara_device_programmer.x" {
            manifest = Some(p.clone());
        }
    }
    blobs
        .iter()
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.to_ascii_lowercase().contains("devprg"))
                .unwrap_or(false)
        })
        .cloned()
        .or(manifest)
        .or_else(|| blobs.into_iter().next())
}

/// Simple verbatim flash — the stock-script-fidelity path. No fingerprint /
/// signing-key / region / rollback / country edits; wipe is decided solely by
/// the firmware package. Mirrors the GUI `simple_flash_worker`.
pub fn simple_flash(folder: &str) -> Result<(), String> {
    let mut log: Vec<String> = Vec::new();
    let dir = Path::new(folder);
    if !dir.exists() {
        return Err(format!("Firmware folder not found: {folder}"));
    }
    live!(log, "[SimpleFlash] Firmware folder: {folder}");

    // Decrypt the firmware's own `rawprogram*.x` pack to `.xml`. The encrypted
    // Sahara manifest is a loader, not a flash image — left for `EdlSession`.
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
        let p = entry.path();
        let is_x = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.eq_ignore_ascii_case("x"))
            .unwrap_or(false);
        if is_x && p.is_file() && !ltbox_core::sahara_xml::is_encrypted_manifest_filename(&p) {
            let stem = p.file_stem().unwrap_or_default();
            let out = dir.join(stem).with_extension("xml");
            ltbox_core::crypto::decrypt_file(&p, &out)
                .map_err(|e| format!("decrypt {}: {e}", p.display()))?;
            live!(log, "[Crypto] decrypted {}", p.display());
        }
    }

    let loader = find_edl_loader(dir)
        .or_else(|| dir.parent().and_then(find_edl_loader))
        .ok_or_else(|| "EDL loader (.melf / qsahara manifest) not found".to_string())?;
    live!(log, "[EDL] loader: {}", loader.display());

    let (raw_xmls, patch_xmls) = ltbox_device::edl::collect_firmware_xmls_for_flash(dir, false)
        .map_err(|e| format!("rawprogram selection: {e}"))?;
    if raw_xmls.is_empty() {
        return Err(format!("no rawprogram*.xml found in {folder}"));
    }
    live!(
        log,
        "[SimpleFlash] {} rawprogram / {} patch XML(s)",
        raw_xmls.len(),
        patch_xmls.len()
    );

    live!(log, "[EDL] transitioning to EDL...");
    let mut ctl = ltbox_device::controller::DeviceController::new();
    ctl.ensure_edl().map_err(|e| format!("ensure EDL: {e}"))?;

    let mut session = ltbox_device::edl::EdlSession::open(&loader, true, &mut log)
        .map_err(|e| format!("open EDL session: {e}"))?;
    session
        .flash_rawprogram_verbatim(&raw_xmls, &patch_xmls, &mut log)
        .map_err(|e| format!("flash rawprogram: {e}"))?;
    session
        .set_active_slot_a(&mut log)
        .map_err(|e| format!("set active slot: {e}"))?;
    session.reset_tolerant(&mut log);

    live!(log, "[SimpleFlash] complete — device rebooting");
    ltbox_core::app_paths::clean_work_dirs();
    Ok(())
}

/// Reboot the connected device to `target` (`system` / `recovery` /
/// `bootloader` / `edl`) via whichever transport is live.
pub fn reboot(target: &str) -> Result<(), String> {
    let mut log: Vec<String> = Vec::new();
    live!(log, "[Reboot] target: {target}");

    if let Some(mut adb) = ltbox_device::adb::AdbManager::new_if_connected() {
        adb.reboot(target).map_err(|e| format!("adb reboot: {e}"))?;
        live!(log, "[Reboot] sent via ADB");
        return Ok(());
    }

    if ltbox_device::fastboot::FastbootDevice::check_device() {
        let mut dev = ltbox_device::fastboot::FastbootDevice::open()
            .map_err(|e| format!("fastboot open: {e}"))?;
        match target {
            "bootloader" => dev.reboot_bootloader().map_err(|e| e.to_string())?,
            "edl" => dev.oem_edl().map_err(|e| e.to_string())?,
            _ => dev.reboot().map_err(|e| e.to_string())?,
        }
        live!(log, "[Reboot] sent via Fastboot");
        return Ok(());
    }

    Err("no ADB/Fastboot device available to send a reboot".to_string())
}

/// Ensure the device is in EDL and open a Firehose session on `loader`.
fn ensure_and_open(
    loader: &Path,
    log: &mut Vec<String>,
) -> Result<ltbox_device::edl::EdlSession, String> {
    if !loader.is_file() {
        return Err(format!("EDL loader not found: {}", loader.display()));
    }
    live!(log, "[EDL] transitioning to EDL...");
    ltbox_device::controller::DeviceController::new()
        .ensure_edl()
        .map_err(|e| format!("ensure EDL: {e}"))?;
    ltbox_device::edl::EdlSession::open(loader, true, log).map_err(|e| format!("open EDL: {e}"))
}

/// `printgpt`-style scan: list every named partition across LUN 0..=5. Leaves
/// the device in EDL (`reset_to_edl`) so a follow-up op reuses the session.
pub fn scan_partitions(loader: &Path) -> Result<(), String> {
    let mut log: Vec<String> = Vec::new();
    let mut session = ensure_and_open(loader, &mut log)?;
    let parts = session
        .scan_partitions(0u8..=5, &mut log)
        .map_err(|e| format!("scan: {e}"))?;
    live!(log, "[EDL] {} partitions:", parts.len());
    for p in &parts {
        live!(
            log,
            "  LUN{} {:<26} start={:<10} sectors={:<10} {} MiB",
            p.lun,
            p.name,
            p.start_sector,
            p.num_sectors,
            p.size_bytes / (1024 * 1024)
        );
    }
    let _ = session.reset_to_edl(&mut log);
    Ok(())
}

/// Dump a partition by name (LUN resolved from the static map / device GPT).
pub fn dump_partition(loader: &Path, part: &str, out: &Path) -> Result<(), String> {
    let mut log: Vec<String> = Vec::new();
    let mut session = ensure_and_open(loader, &mut log)?;
    let lun = session
        .lun_for(part, &mut log)
        .map_err(|e| format!("resolve LUN for {part}: {e}"))?;
    session
        .dump_partition(part, out, 0, lun, &mut log)
        .map_err(|e| format!("dump {part}: {e}"))?;
    let _ = session.reset_to_edl(&mut log);
    Ok(())
}

/// Flash an image to a partition by name (oversized images are rejected by the
/// device layer before any write — no spill into the next partition).
pub fn write_partition(loader: &Path, part: &str, image: &Path) -> Result<(), String> {
    let mut log: Vec<String> = Vec::new();
    if !image.is_file() {
        return Err(format!("image not found: {}", image.display()));
    }
    let mut session = ensure_and_open(loader, &mut log)?;
    let lun = session
        .lun_for(part, &mut log)
        .map_err(|e| format!("resolve LUN for {part}: {e}"))?;
    session
        .flash_partition(part, image, 0, lun, &mut log)
        .map_err(|e| format!("flash {part}: {e}"))?;
    let _ = session.reset_to_edl(&mut log);
    Ok(())
}

/// Erase a whole partition by name.
pub fn erase_partition(loader: &Path, part: &str) -> Result<(), String> {
    let mut log: Vec<String> = Vec::new();
    let mut session = ensure_and_open(loader, &mut log)?;
    let lun = session
        .lun_for(part, &mut log)
        .map_err(|e| format!("resolve LUN for {part}: {e}"))?;
    session
        .erase_partition_by_name(part, 0, lun, &mut log)
        .map_err(|e| format!("erase {part}: {e}"))?;
    let _ = session.reset_to_edl(&mut log);
    Ok(())
}

/// Decrypt every `rawprogram*.x` in `folder` to a sibling `.xml` (the encrypted
/// Sahara manifest is left for the loader). Returns the count decrypted.
pub fn decrypt_folder(folder: &Path) -> Result<usize, String> {
    let mut log: Vec<String> = Vec::new();
    let mut n = 0usize;
    for entry in std::fs::read_dir(folder)
        .map_err(|e| format!("read {}: {e}", folder.display()))?
        .flatten()
    {
        let p = entry.path();
        let is_x = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.eq_ignore_ascii_case("x"))
            .unwrap_or(false);
        if is_x && p.is_file() && !ltbox_core::sahara_xml::is_encrypted_manifest_filename(&p) {
            let stem = p.file_stem().unwrap_or_default();
            let out = folder.join(stem).with_extension("xml");
            ltbox_core::crypto::decrypt_file(&p, &out)
                .map_err(|e| format!("decrypt {}: {e}", p.display()))?;
            live!(log, "[Crypto] {} → {}", p.display(), out.display());
            n += 1;
        }
    }
    Ok(n)
}

/// Full firmware flash with keep-data / wipe policy (the device layer erases
/// `userdata`/`metadata`(/`frp` on wipe) per LTBox's wipe rules). Unlike
/// [`simple_flash`] this is not pure stock-script fidelity — it honours the
/// keep-data skip set. Region/ARB/country edits are not applied here (TB322FC,
/// the common case, has no rollback protection and is PRC-only).
pub fn flash_firmware(folder: &str, wipe: bool) -> Result<(), String> {
    let mut log: Vec<String> = Vec::new();
    let dir = Path::new(folder);
    if !dir.exists() {
        return Err(format!("Firmware folder not found: {folder}"));
    }
    live!(
        log,
        "[Flash] {} ({})",
        folder,
        if wipe { "WIPE" } else { "keep data" }
    );
    let _ = decrypt_folder(dir).map_err(|e| format!("decrypt: {e}"))?;
    let loader = find_edl_loader(dir)
        .or_else(|| dir.parent().and_then(find_edl_loader))
        .ok_or_else(|| "EDL loader not found".to_string())?;
    let (raw_xmls, patch_xmls) = ltbox_device::edl::collect_firmware_xmls_for_flash(dir, false)
        .map_err(|e| format!("rawprogram selection: {e}"))?;
    if raw_xmls.is_empty() {
        return Err(format!("no rawprogram*.xml in {folder}"));
    }
    let mut session = ensure_and_open(&loader, &mut log)?;
    session
        .flash_rawprogram_with_wipe(&raw_xmls, &patch_xmls, wipe, &mut log)
        .map_err(|e| format!("flash: {e}"))?;
    session
        .set_active_slot_a(&mut log)
        .map_err(|e| format!("set active slot: {e}"))?;
    session.reset_tolerant(&mut log);
    live!(log, "[Flash] complete — device rebooting");
    ltbox_core::app_paths::clean_work_dirs();
    Ok(())
}

/// Family that owns a provider (picks the patch backend).
pub fn family_of(p: RootProvider) -> RootFamily {
    match p {
        RootProvider::Magisk | RootProvider::MagiskFork => RootFamily::Magisk,
        RootProvider::KernelSU
        | RootProvider::KernelSUNext
        | RootProvider::SukiSU
        | RootProvider::ReSukiSU => RootFamily::KernelSU,
        RootProvider::APatch | RootProvider::FolkPatch => RootFamily::APatch,
    }
}

/// Root parameters gathered from the CLI / TUI.
pub struct RootArgs {
    pub provider: RootProvider,
    pub version: RootVersion,
    pub gki_mode: bool,
    pub gki_zip: Option<PathBuf>,
    pub superkey: String,
    pub kpm_paths: Vec<PathBuf>,
    pub magisk_forks_apk: Option<PathBuf>,
    pub loader: PathBuf,
}

/// Root the device end-to-end: resolve slot → stage payloads → dump stock
/// boot/vbmeta over EDL → offline patch + AVB resign → flash → reboot → install
/// the manager APK. Mirrors the GUI root worker for the non-TB323FU path.
pub fn root(args: RootArgs) -> Result<(), String> {
    let mut log: Vec<String> = Vec::new();
    if !args.loader.is_file() {
        return Err(format!("EDL loader not found: {}", args.loader.display()));
    }
    let family = family_of(args.provider);

    live!(log, "[Root] resolving active slot...");
    let slot = ltbox_device::controller::poll_active_slot(
        std::time::Duration::from_secs(30),
        &mut log,
    )
    .map_err(|e| format!("slot resolve: {e}"))?;
    live!(log, "[Root] active slot: {slot}");

    // KernelSU LKM needs the running kernel version to pick the matching .ko.
    let lkm = matches!(family, RootFamily::KernelSU) && !args.gki_mode;
    let mut kernel_version: Option<String> = None;
    if lkm {
        if let Some(mut adb) = ltbox_device::adb::AdbManager::new_if_connected() {
            if let Ok(Some(kv)) = adb.get_kernel_version() {
                kernel_version = rp::normalize_ksu_kernel_version(&kv).or(Some(kv));
            }
        }
        match &kernel_version {
            Some(kv) => live!(log, "[Root] kernel version: {kv}"),
            None => {
                return Err(
                    "KernelSU LKM needs the device kernel version, but ADB is unreachable. \
                     Connect ADB or use GKI mode."
                        .into(),
                );
            }
        }
    }

    let base = ltbox_core::app_paths::work_dir_for("root");
    let work_dir = base.join("work");
    let output_dir = base.join("out");
    let _ = std::fs::remove_dir_all(&work_dir);
    std::fs::create_dir_all(&work_dir).map_err(|e| format!("work dir: {e}"))?;
    std::fs::create_dir_all(&output_dir).map_err(|e| format!("out dir: {e}"))?;

    let mut cfg = rp::RootPipelineConfig {
        family,
        provider: args.provider,
        version: args.version,
        work_dir: work_dir.clone(),
        output_dir: output_dir.clone(),
        loader: args.loader.clone(),
        slot_suffix: slot.clone(),
        preinit_device: String::new(),
        gki_kernel_zip: if args.gki_mode {
            args.gki_zip.clone()
        } else {
            None
        },
        kernel_version,
        gki_mode: args.gki_mode,
        kpm_paths: args.kpm_paths.clone(),
        superkey: args.superkey.clone(),
        magisk_forks_apk: args.magisk_forks_apk.clone(),
        nightly_run_id: None,
    };

    live!(log, "[Root] staging root payloads...");
    rp::ensure_nightly_run_id(&mut cfg, &mut log).map_err(|e| format!("nightly resolve: {e}"))?;
    let manager_apk =
        rp::stage_root_manager_apk(&cfg, &mut log).map_err(|e| format!("manager APK: {e}"))?;
    rp::stage_root_payload(&cfg, &mut log).map_err(|e| format!("payload: {e}"))?;

    let base_name = rp::boot_partition_base(family, args.gki_mode);
    let boot_primary = format!("{base_name}{slot}");
    let vbmeta_primary = format!("vbmeta{slot}");
    let stock_filename = if base_name == "boot" {
        "boot.img"
    } else {
        "init_boot.img"
    };
    const ROOT_LUN: u8 = 4;

    live!(log, "[Root] dumping stock {boot_primary} + {vbmeta_primary}...");
    ltbox_device::controller::DeviceController::new()
        .ensure_edl()
        .map_err(|e| format!("ensure EDL: {e}"))?;
    {
        let mut session = ltbox_device::edl::EdlSession::open(&args.loader, false, &mut log)
            .map_err(|e| format!("open EDL: {e}"))?;
        session
            .dump_partition(&boot_primary, &work_dir.join(stock_filename), 0, ROOT_LUN, &mut log)
            .map_err(|e| format!("dump {boot_primary}: {e}"))?;
        session
            .dump_partition(&vbmeta_primary, &work_dir.join("vbmeta.img"), 0, ROOT_LUN, &mut log)
            .map_err(|e| format!("dump {vbmeta_primary}: {e}"))?;
        let backup_dir = ltbox_core::app_paths::backup_dir_for(&format!("backup_{base_name}"));
        let _ = std::fs::create_dir_all(&backup_dir);
        let _ = std::fs::copy(work_dir.join(stock_filename), backup_dir.join(stock_filename));
        let _ = std::fs::copy(work_dir.join("vbmeta.img"), backup_dir.join("vbmeta.img"));
        live!(log, "[Root] stock backup → {}", backup_dir.display());
        session
            .reset_to_edl(&mut log)
            .map_err(|e| format!("reset_to_edl: {e}"))?;
    }

    live!(log, "[Root] patching + AVB resign (offline)...");
    let artifacts =
        rp::build_patched_artifacts(&cfg, false, &mut log).map_err(|e| format!("patch: {e}"))?;

    live!(log, "[Root] flashing patched images...");
    ltbox_device::controller::DeviceController::new()
        .ensure_edl()
        .map_err(|e| format!("ensure EDL: {e}"))?;
    let mut session = ltbox_device::edl::EdlSession::open(&args.loader, true, &mut log)
        .map_err(|e| format!("open EDL: {e}"))?;
    session
        .flash_partition(&boot_primary, &artifacts.patched_boot, 0, ROOT_LUN, &mut log)
        .map_err(|e| format!("flash {boot_primary}: {e}"))?;
    if let Some(vbpath) = &artifacts.patched_vbmeta {
        session
            .flash_partition(&vbmeta_primary, vbpath, 0, ROOT_LUN, &mut log)
            .map_err(|e| format!("flash {vbmeta_primary}: {e}"))?;
    }
    session.reset_tolerant(&mut log);

    if let Some(apk) = manager_apk.or(artifacts.manager_apk) {
        live!(log, "[Root] waiting for boot to install manager APK...");
        let mut adb = ltbox_device::adb::AdbManager::new();
        if adb.wait_for_device().is_ok() {
            match adb.install(apk.to_string_lossy().as_ref()) {
                Ok(()) => live!(log, "[Root] manager APK installed"),
                Err(e) => live!(
                    log,
                    "[Root] manager APK auto-install failed ({e}); install manually: {}",
                    apk.display()
                ),
            }
        } else {
            live!(
                log,
                "[Root] device didn't return on ADB; install manager APK manually: {}",
                apk.display()
            );
        }
    }

    live!(log, "[Root] complete");
    ltbox_core::app_paths::clean_work_dirs();
    Ok(())
}
