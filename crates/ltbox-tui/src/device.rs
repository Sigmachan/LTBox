//! Background device poller. Probes EDL → Fastboot → ADB (read-only where it
//! can be) every ~2 s on a worker thread and ships a [`Device`] snapshot to the
//! UI over an `mpsc` channel, so the render loop never blocks on USB I/O.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use crate::theme;
use ratatui::style::Color;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Disconnected,
    Adb,
    AdbRecovery,
    AdbUnauthorized,
    Fastboot,
    Edl,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Disconnected => "NO DEVICE",
            Mode::Adb => "ADB · SYSTEM",
            Mode::AdbRecovery => "ADB · RECOVERY",
            Mode::AdbUnauthorized => "ADB · UNAUTHORIZED",
            Mode::Fastboot => "FASTBOOT",
            Mode::Edl => "EDL · 9008",
        }
    }

    pub fn color(self) -> Color {
        match self {
            Mode::Disconnected => theme::GREEN_FAINT,
            Mode::AdbUnauthorized => theme::AMBER,
            Mode::Edl => theme::CYAN,
            _ => theme::GREEN_BRIGHT,
        }
    }
}

#[derive(Clone)]
pub struct Device {
    pub mode: Mode,
    pub rows: Vec<(String, String)>,
}

impl Default for Device {
    fn default() -> Self {
        Device {
            mode: Mode::Disconnected,
            rows: Vec::new(),
        }
    }
}

pub fn probe() -> Device {
    // EDL first — purely an enumeration check, no interface claim.
    if ltbox_device::edl::check_device() {
        return Device {
            mode: Mode::Edl,
            rows: vec![("transport".into(), "Qualcomm Sahara / Firehose".into())],
        };
    }

    // Fastboot — open + getvar for identity.
    if ltbox_device::fastboot::FastbootDevice::check_device() {
        let mut rows = Vec::new();
        if let Ok(mut dev) = ltbox_device::fastboot::FastbootDevice::open() {
            if let Ok(v) = dev.get_all_vars() {
                if let Some(m) = v.model {
                    rows.push(("model".into(), m));
                }
                if let Some(p) = v.product {
                    rows.push(("product".into(), p));
                }
                if let Some(s) = v.current_slot {
                    rows.push(("slot".into(), s));
                }
                if let Some(b) = v.build_display_id {
                    rows.push(("build".into(), b));
                }
                match (v.ram_gb, v.storage_gb) {
                    (Some(r), Some(st)) => rows.push(("ram/rom".into(), format!("{r} / {st}"))),
                    (Some(r), None) => rows.push(("ram".into(), r)),
                    (None, Some(st)) => rows.push(("rom".into(), st)),
                    _ => {}
                }
                if let Some(sn) = v.serialno {
                    rows.push(("serial".into(), sn));
                }
            }
        }
        return Device {
            mode: Mode::Fastboot,
            rows,
        };
    }

    // ADB — system or recovery.
    if let Some(mut adb) = ltbox_device::adb::AdbManager::new_if_connected() {
        let state = adb.check_device_state().ok().flatten();
        let mode = match state {
            Some("recovery") => Mode::AdbRecovery,
            Some("unauthorized") => Mode::AdbUnauthorized,
            _ => Mode::Adb,
        };
        let mut rows = Vec::new();
        if mode != Mode::AdbUnauthorized {
            if let Ok(Some(m)) = adb.get_model() {
                rows.push(("model".into(), m));
            }
            if let Ok(Some(s)) = adb.get_slot_suffix() {
                rows.push(("slot".into(), s));
            }
            if let Ok(fw) = adb.shell("getprop ro.build.display.id") {
                let fw = fw.trim().to_string();
                if !fw.is_empty() {
                    rows.push(("build".into(), fw));
                }
            }
        }
        if let Some(sn) = adb.serial() {
            rows.push(("serial".into(), sn.to_string()));
        }
        return Device { mode, rows };
    }

    Device::default()
}

/// Spawn the poller. Stops when `stop` flips true.
pub fn spawn(tx: Sender<Device>, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            let snap = probe();
            if tx.send(snap).is_err() {
                break;
            }
            // Sleep ~2 s in short slices so a quit is responsive.
            for _ in 0..20 {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    });
}
