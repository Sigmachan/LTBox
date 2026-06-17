//! Rendering. Full-screen matrix dashboard: a digital-rain header with the
//! wordmark composited in, a device panel + action menu on the left, and a live
//! log pane on the right. The whole thing is one chromatic key (see `theme`).

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};

use crate::app::{App, MENU, Screen};
use crate::theme;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const RAIN_GLYPHS: &[u8] = b"01<>[]{}/=+*#$%&|abcdef0123456789";

fn hash(mut z: u64) -> u64 {
    z = (z ^ 0x9e37_79b9_7f4a_7c15).wrapping_mul(0xff51_afd7_ed55_8ccd);
    z ^= z >> 33;
    z = z.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    z ^= z >> 29;
    z
}

pub fn render(f: &mut Frame, app: &App) {
    let area = f.area();
    f.render_widget(Block::default().style(theme::base()), area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(8),
            Constraint::Min(6),
            Constraint::Length(1),
        ])
        .split(area);
    let (header, body, footer) = (rows[0], rows[1], rows[2]);

    render_header(f.buffer_mut(), header, app.tick);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(40), Constraint::Min(30)])
        .split(body);
    let left = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(11), Constraint::Min(6)])
        .split(cols[0]);

    render_device(f, left[0], app);
    render_menu(f, left[1], app);
    render_log(f, cols[1], app);
    render_footer(f, footer, app);

    if app.screen == Screen::Input {
        render_input(f, area, app);
    }
}

fn render_header(buf: &mut Buffer, area: Rect, tick: u64) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    // Digital rain.
    for cx in 0..area.width {
        let col = hash(cx as u64);
        let speed = 1 + col % 3;
        let span = area.height as u64 + 10;
        let head = ((tick / 2) * speed + col) % span;
        for cy in 0..area.height {
            let d = head as i64 - cy as i64;
            if !(0..=9).contains(&d) {
                continue;
            }
            let color = match d {
                0 => theme::GREEN_BRIGHT,
                1..=2 => theme::GREEN,
                3..=5 => theme::GREEN_DIM,
                _ => theme::GREEN_FAINT,
            };
            let gi = (hash(cx as u64 * 131 + cy as u64 * 17 + tick / 3) as usize) % RAIN_GLYPHS.len();
            let ch = RAIN_GLYPHS[gi] as char;
            if let Some(cell) = buf.cell_mut((area.x + cx, area.y + cy)) {
                cell.set_char(ch);
                cell.set_fg(color);
                cell.set_bg(theme::BG);
            }
        }
    }

    // Wordmark composited over the rain.
    let title = "L T B O X › T U I";
    let title_len = title.chars().count() as u16;
    if title_len < area.width {
        let ty = area.y + area.height / 2;
        let tx0 = area.x + (area.width - title_len) / 2;
        let st = Style::default()
            .fg(theme::WHITE)
            .bg(theme::BG)
            .add_modifier(Modifier::BOLD);
        for (i, ch) in title.chars().enumerate() {
            let x = tx0 + i as u16;
            if let Some(cell) = buf.cell_mut((x, ty)) {
                cell.set_char(ch);
                cell.set_style(st);
            }
        }
        let sub = "// Lenovo · Qualcomm EDL — flash & root over the wire, no GUI, no daemons";
        let sub_len = sub.chars().count() as u16;
        if sub_len < area.width && ty + 1 < area.y + area.height {
            let sx0 = area.x + (area.width - sub_len) / 2;
            let sst = Style::default().fg(theme::GREEN_DIM).bg(theme::BG);
            for (i, ch) in sub.chars().enumerate() {
                let x = sx0 + i as u16;
                if let Some(cell) = buf.cell_mut((x, ty + 1)) {
                    cell.set_char(ch);
                    cell.set_style(sst);
                }
            }
        }
    }
}

fn panel_block(title: &str) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(theme::border())
        .title(Span::styled(format!(" {title} "), theme::title()))
        .style(theme::panel())
}

fn render_device(f: &mut Frame, area: Rect, app: &App) {
    let mode = app.device.mode;
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled("● ", Style::default().fg(mode.color()).bg(theme::PANEL_BG)),
        Span::styled(
            mode.label(),
            Style::default()
                .fg(mode.color())
                .bg(theme::PANEL_BG)
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    lines.push(Line::from(""));
    if app.device.rows.is_empty() {
        lines.push(Line::styled("  (no device on the bus)", theme::dim()));
    }
    for (k, v) in &app.device.rows {
        lines.push(Line::from(vec![
            Span::styled(format!("{:>8} ", k), theme::key()),
            Span::styled(v.clone(), theme::val()),
        ]));
    }
    let p = Paragraph::new(Text::from(lines)).block(panel_block("DEVICE"));
    f.render_widget(p, area);
}

fn render_menu(f: &mut Frame, area: Rect, app: &App) {
    let mut lines: Vec<Line> = Vec::new();
    for (i, item) in MENU.iter().enumerate() {
        if i == app.menu_index {
            lines.push(Line::from(Span::styled(
                format!(" ▸ {} ", item.label),
                theme::selected(),
            )));
        } else {
            lines.push(Line::from(Span::styled(
                format!("   {} ", item.label),
                theme::panel(),
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::styled(
        format!(" {}", MENU[app.menu_index].hint),
        theme::dim(),
    ));
    let p = Paragraph::new(Text::from(lines))
        .block(panel_block("ACTIONS"))
        .wrap(Wrap { trim: true });
    f.render_widget(p, area);
}

fn render_log(f: &mut Frame, area: Rect, app: &App) {
    let block = panel_block("LIVE");
    let inner_h = area.height.saturating_sub(2) as usize;
    let total = app.log.len();
    let start = if app.log_follow {
        total.saturating_sub(inner_h)
    } else {
        total.saturating_sub(inner_h + app.log_scroll)
    };
    let lines: Vec<Line> = app
        .log
        .iter()
        .skip(start)
        .take(inner_h)
        .map(|l| Line::styled(l.clone(), theme::log_line_style(l)))
        .collect();
    let p = Paragraph::new(Text::from(lines)).block(block);
    f.render_widget(p, area);
}

fn render_footer(f: &mut Frame, area: Rect, app: &App) {
    let mut left = Vec::new();
    if app.busy {
        let frame = SPINNER[(app.tick / 2) as usize % SPINNER.len()];
        left.push(Span::styled(
            format!(" {frame} {} ", app.op_title),
            Style::default()
                .fg(theme::CYAN)
                .bg(theme::BG)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        left.push(Span::styled(
            " ↑↓ select · ⏎ run · PgUp/PgDn scroll · q quit ",
            Style::default().fg(theme::GREEN_DIM).bg(theme::BG),
        ));
    }
    let status = Span::styled(
        format!(" {} ", app.status),
        Style::default().fg(theme::GREEN_BRIGHT).bg(theme::BG),
    );
    let line = Line::from(left);
    f.render_widget(
        Paragraph::new(line).style(theme::base()),
        Rect {
            height: 1,
            ..area
        },
    );
    f.render_widget(
        Paragraph::new(Line::from(status))
            .alignment(Alignment::Right)
            .style(theme::base()),
        area,
    );
}

fn render_input(f: &mut Frame, area: Rect, app: &App) {
    let w = area.width.min(80).max(20);
    let h = 5u16;
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let rect = Rect {
        x,
        y,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    let body = Text::from(vec![
        Line::styled(format!(" {}", app.input_label()), theme::dim()),
        Line::from(vec![
            Span::styled(" › ", Style::default().fg(theme::CYAN).bg(theme::PANEL_BG)),
            Span::styled(
                format!("{}█", app.input),
                Style::default()
                    .fg(theme::GREEN_BRIGHT)
                    .bg(theme::PANEL_BG),
            ),
        ]),
    ]);
    let p = Paragraph::new(body)
        .block(panel_block("FIRMWARE FOLDER  (⏎ flash · Esc cancel)"))
        .wrap(Wrap { trim: false });
    f.render_widget(p, rect);
}
