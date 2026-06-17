//! Application state + the Elm-ish update logic. Long-running operations run on
//! a detached worker thread; their log lines arrive out-of-band through
//! `ltbox_core::live_sink` (drained by the render loop), and their final
//! outcome over the `OpResult` channel.

use std::collections::VecDeque;
use std::sync::mpsc::Sender;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ltbox_patch::root_pipeline::{RootProvider, RootVersion};

use crate::device::Device;
use crate::ops::{self, OpResult, RootArgs};

const LOG_CAP: usize = 4000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Menu,
    Input,
}

/// What the Input screen's submitted path feeds into.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InputPurpose {
    FlashVerbatim,
    FlashKeep,
    FlashWipe,
    RootMagiskLoader,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    SimpleFlash,
    FullFlashKeep,
    FullFlashWipe,
    RootMagisk,
    RebootSystem,
    RebootRecovery,
    RebootBootloader,
    RebootEdl,
    ClearLog,
    Quit,
}

pub struct MenuItem {
    pub label: &'static str,
    pub hint: &'static str,
    pub action: Action,
}

pub const MENU: &[MenuItem] = &[
    MenuItem {
        label: "Flash firmware (verbatim)",
        hint: "stock-script fidelity · decrypt → EDL → rawprogram → set-active → reset",
        action: Action::SimpleFlash,
    },
    MenuItem {
        label: "Flash firmware (keep data)",
        hint: "full flash, preserves userdata/metadata",
        action: Action::FullFlashKeep,
    },
    MenuItem {
        label: "Flash firmware (wipe)",
        hint: "full flash, erases userdata/metadata/frp",
        action: Action::FullFlashWipe,
    },
    MenuItem {
        label: "Root → Magisk (stable)",
        hint: "dump init_boot → patch → resign → flash → install app · pick the EDL loader",
        action: Action::RootMagisk,
    },
    MenuItem {
        label: "Reboot → System",
        hint: "boot the device back to Android",
        action: Action::RebootSystem,
    },
    MenuItem {
        label: "Reboot → Recovery",
        hint: "boot to recovery",
        action: Action::RebootRecovery,
    },
    MenuItem {
        label: "Reboot → Bootloader",
        hint: "boot to fastboot",
        action: Action::RebootBootloader,
    },
    MenuItem {
        label: "Reboot → EDL (9008)",
        hint: "drop to Qualcomm emergency download",
        action: Action::RebootEdl,
    },
    MenuItem {
        label: "Clear log",
        hint: "wipe the live log pane",
        action: Action::ClearLog,
    },
    MenuItem {
        label: "Quit",
        hint: "exit ltbox-tui",
        action: Action::Quit,
    },
];

pub struct App {
    pub running: bool,
    pub busy: bool,
    pub op_title: String,
    pub screen: Screen,
    pub menu_index: usize,
    pub device: Device,
    pub log: VecDeque<String>,
    pub log_follow: bool,
    pub log_scroll: usize,
    pub input: String,
    pub input_purpose: InputPurpose,
    pub status: String,
    pub tick: u64,
    op_tx: Sender<OpResult>,
}

impl App {
    pub fn new(op_tx: Sender<OpResult>) -> Self {
        let mut app = App {
            running: true,
            busy: false,
            op_title: String::new(),
            screen: Screen::Menu,
            menu_index: 0,
            device: Device::default(),
            log: VecDeque::new(),
            log_follow: true,
            log_scroll: 0,
            input: String::new(),
            input_purpose: InputPurpose::FlashVerbatim,
            status: "ready".into(),
            tick: 0,
            op_tx,
        };
        app.push_log("[ltbox-tui] online — EDL flash & root over the wire, no GUI.".into());
        app.push_log("[ltbox-tui] select an action; device status polls every ~2s.".into());
        app
    }

    pub fn push_log(&mut self, line: String) {
        self.log.push_back(line);
        while self.log.len() > LOG_CAP {
            self.log.pop_front();
        }
        if self.log_follow {
            self.log_scroll = 0;
        }
    }

    pub fn tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);
    }

    pub fn finish_op(&mut self, res: OpResult) {
        self.busy = false;
        self.op_title.clear();
        match res.outcome {
            Ok(()) => {
                self.status = format!("{} — OK", res.title);
                self.push_log(format!("[ok] {} completed", res.title));
            }
            Err(e) => {
                self.status = format!("{} — FAILED", res.title);
                self.push_log(format!("[error] {}: {e}", res.title));
            }
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        // Global: Ctrl-C always quits.
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.running = false;
            return;
        }
        match self.screen {
            Screen::Menu => self.on_key_menu(key),
            Screen::Input => self.on_key_input(key),
        }
    }

    fn on_key_menu(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if self.menu_index == 0 {
                    self.menu_index = MENU.len() - 1;
                } else {
                    self.menu_index -= 1;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.menu_index = (self.menu_index + 1) % MENU.len();
            }
            KeyCode::PageUp => {
                self.log_follow = false;
                self.log_scroll = self.log_scroll.saturating_add(10);
            }
            KeyCode::PageDown => {
                self.log_scroll = self.log_scroll.saturating_sub(10);
                if self.log_scroll == 0 {
                    self.log_follow = true;
                }
            }
            KeyCode::Char('q') | KeyCode::Esc => {
                if !self.busy {
                    self.running = false;
                }
            }
            KeyCode::Enter => {
                if !self.busy {
                    let action = MENU[self.menu_index].action;
                    self.run_action(action);
                }
            }
            _ => {}
        }
    }

    fn on_key_input(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.screen = Screen::Menu;
                self.input.clear();
            }
            KeyCode::Enter => {
                let path = self.input.trim().to_string();
                self.input.clear();
                self.screen = Screen::Menu;
                if path.is_empty() {
                    self.status = "nothing entered".into();
                    return;
                }
                match self.input_purpose {
                    InputPurpose::FlashVerbatim => self.spawn_op("Flash (verbatim)", move || {
                        ops::simple_flash(&path)
                    }),
                    InputPurpose::FlashKeep => self.spawn_op("Flash (keep data)", move || {
                        ops::flash_firmware(&path, false)
                    }),
                    InputPurpose::FlashWipe => self.spawn_op("Flash (wipe)", move || {
                        ops::flash_firmware(&path, true)
                    }),
                    InputPurpose::RootMagiskLoader => self.spawn_op("Root → Magisk", move || {
                        ops::root(RootArgs {
                            provider: RootProvider::Magisk,
                            version: RootVersion::Stable,
                            gki_mode: false,
                            gki_zip: None,
                            superkey: String::new(),
                            kpm_paths: Vec::new(),
                            magisk_forks_apk: None,
                            loader: std::path::PathBuf::from(path),
                        })
                    }),
                }
            }
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Char(c) => {
                self.input.push(c);
            }
            _ => {}
        }
    }

    fn prompt_input(&mut self, purpose: InputPurpose, status: &str) {
        self.screen = Screen::Input;
        self.input.clear();
        self.input_purpose = purpose;
        self.status = status.into();
    }

    pub fn input_label(&self) -> &'static str {
        match self.input_purpose {
            InputPurpose::RootMagiskLoader => "path to the EDL loader (.melf):",
            _ => "path to the firmware folder:",
        }
    }

    fn run_action(&mut self, action: Action) {
        match action {
            Action::SimpleFlash => {
                self.prompt_input(InputPurpose::FlashVerbatim, "enter firmware folder")
            }
            Action::FullFlashKeep => {
                self.prompt_input(InputPurpose::FlashKeep, "enter firmware folder (keep data)")
            }
            Action::FullFlashWipe => {
                self.prompt_input(InputPurpose::FlashWipe, "enter firmware folder (WIPE)")
            }
            Action::RootMagisk => {
                self.prompt_input(InputPurpose::RootMagiskLoader, "enter EDL loader (.melf)")
            }
            Action::RebootSystem => self.spawn_reboot("system"),
            Action::RebootRecovery => self.spawn_reboot("recovery"),
            Action::RebootBootloader => self.spawn_reboot("bootloader"),
            Action::RebootEdl => self.spawn_reboot("edl"),
            Action::ClearLog => {
                self.log.clear();
                self.status = "log cleared".into();
            }
            Action::Quit => self.running = false,
        }
    }

    fn begin(&mut self, title: &str) {
        self.busy = true;
        self.op_title = title.to_string();
        self.status = format!("running: {title}");
        self.log_follow = true;
        self.log_scroll = 0;
        self.push_log(format!("[ltbox-tui] >>> {title}"));
    }

    /// Run `f` on a detached worker thread; its log streams through the live
    /// sink and its outcome returns over the `OpResult` channel.
    fn spawn_op<F>(&mut self, title: &str, f: F)
    where
        F: FnOnce() -> Result<(), String> + Send + 'static,
    {
        self.begin(title);
        let tx = self.op_tx.clone();
        let title = title.to_string();
        std::thread::spawn(move || {
            let outcome = f();
            let _ = tx.send(OpResult { title, outcome });
        });
    }

    fn spawn_reboot(&mut self, target: &'static str) {
        self.spawn_op(&format!("Reboot → {target}"), move || ops::reboot(target));
    }
}
