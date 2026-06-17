//! Application state + the Elm-ish update logic. Long-running operations run on
//! a detached worker thread; their log lines arrive out-of-band through
//! `ltbox_core::live_sink` (drained by the render loop), and their final
//! outcome over the `OpResult` channel.

use std::collections::VecDeque;
use std::sync::mpsc::Sender;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::device::Device;
use crate::ops::{self, OpResult};

const LOG_CAP: usize = 4000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Menu,
    Input,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    SimpleFlash,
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
                let folder = self.input.trim().to_string();
                self.input.clear();
                self.screen = Screen::Menu;
                if folder.is_empty() {
                    self.status = "no folder entered".into();
                } else {
                    self.spawn_flash(folder);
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

    fn run_action(&mut self, action: Action) {
        match action {
            Action::SimpleFlash => {
                self.screen = Screen::Input;
                self.input.clear();
                self.status = "enter firmware folder path".into();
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

    fn spawn_flash(&mut self, folder: String) {
        self.begin("Flash firmware");
        let tx = self.op_tx.clone();
        std::thread::spawn(move || {
            let outcome = ops::simple_flash(&folder);
            let _ = tx.send(OpResult {
                title: "Flash firmware".into(),
                outcome,
            });
        });
    }

    fn spawn_reboot(&mut self, target: &'static str) {
        self.begin(&format!("Reboot → {target}"));
        let tx = self.op_tx.clone();
        std::thread::spawn(move || {
            let outcome = ops::reboot(target);
            let _ = tx.send(OpResult {
                title: format!("Reboot → {target}"),
                outcome,
            });
        });
    }
}
