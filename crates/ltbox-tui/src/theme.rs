//! Matrix-green terminal palette. The whole TUI lives in one chromatic key:
//! phosphor green on near-black, with white-hot highlights and a small set of
//! semantic accents (error red, warn amber, info cyan).

use ratatui::style::{Color, Modifier, Style};

pub const GREEN: Color = Color::Rgb(0, 255, 65); // matrix phosphor
pub const GREEN_BRIGHT: Color = Color::Rgb(140, 255, 160);
pub const GREEN_DIM: Color = Color::Rgb(0, 150, 50);
pub const GREEN_FAINT: Color = Color::Rgb(0, 80, 30);
pub const BG: Color = Color::Rgb(2, 10, 5);
pub const PANEL_BG: Color = Color::Rgb(4, 14, 8);
pub const WHITE: Color = Color::Rgb(224, 255, 230);
pub const RED: Color = Color::Rgb(255, 70, 70);
pub const AMBER: Color = Color::Rgb(255, 200, 70);
pub const CYAN: Color = Color::Rgb(70, 255, 210);

pub fn base() -> Style {
    Style::default().fg(GREEN).bg(BG)
}

pub fn panel() -> Style {
    Style::default().fg(GREEN).bg(PANEL_BG)
}

pub fn border() -> Style {
    Style::default().fg(GREEN_DIM).bg(PANEL_BG)
}

pub fn title() -> Style {
    Style::default()
        .fg(GREEN_BRIGHT)
        .bg(PANEL_BG)
        .add_modifier(Modifier::BOLD)
}

pub fn dim() -> Style {
    Style::default().fg(GREEN_DIM).bg(PANEL_BG)
}

pub fn key() -> Style {
    Style::default().fg(GREEN_DIM).bg(PANEL_BG)
}

pub fn val() -> Style {
    Style::default().fg(GREEN_BRIGHT).bg(PANEL_BG)
}

pub fn selected() -> Style {
    Style::default()
        .fg(Color::Rgb(0, 20, 8))
        .bg(GREEN)
        .add_modifier(Modifier::BOLD)
}

/// Colour a single log line by its leading `[Tag]` / content.
pub fn log_line_style(line: &str) -> Style {
    let l = line.to_ascii_lowercase();
    if l.contains("error") || l.contains("fail") || l.contains("brick") || l.contains("abort") {
        Style::default().fg(RED).bg(BG)
    } else if l.contains("warn") || l.contains("skip") || l.contains("retry") {
        Style::default().fg(AMBER).bg(BG)
    } else if line.starts_with("[EDL]") || line.starts_with("[Flash]") || line.starts_with("[SimpleFlash]") {
        Style::default().fg(GREEN_BRIGHT).bg(BG)
    } else if line.starts_with("[ADB]") || line.starts_with("[Fastboot]") || line.starts_with("[Reboot]") {
        Style::default().fg(CYAN).bg(BG)
    } else {
        Style::default().fg(GREEN).bg(BG)
    }
}
