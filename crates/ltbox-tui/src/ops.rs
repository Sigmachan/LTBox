//! Orchestration glue — the thin helpers the GUI keeps private (`find_edl_loader`,
//! `transition_to_edl`, `open_edl_session`) reimplemented against the public
//! `ltbox-device` / `ltbox-patch` APIs, plus the operation entry points the TUI
//! spawns on a worker thread. Every step streams through the `live!` macro into
//! `ltbox_core::live_sink`, which the UI loop drains each frame.

use std::path::{Path, PathBuf};

use ltbox_core::live;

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
