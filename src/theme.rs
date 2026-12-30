use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders};

pub const BASE: Color = Color::Rgb(16, 22, 29);
pub const PANEL: Color = Color::Rgb(22, 33, 43);
pub const SELECTED: Color = Color::Rgb(22, 50, 74);
pub const TEXT: Color = Color::Rgb(215, 224, 234);
pub const MUTED: Color = Color::Rgb(119, 137, 153);
pub const BORDER: Color = Color::Rgb(48, 65, 79);
pub const ACCENT: Color = Color::Rgb(99, 210, 255);
pub const WARNING: Color = Color::Rgb(242, 193, 78);
pub const SUCCESS: Color = Color::Rgb(126, 226, 168);
pub const DANGER: Color = Color::Rgb(255, 122, 144);
pub const INFO: Color = Color::Rgb(147, 197, 253);

pub fn text() -> Style {
    Style::default().fg(TEXT).bg(BASE)
}

pub fn muted() -> Style {
    Style::default().fg(MUTED).bg(BASE)
}

pub fn accent() -> Style {
    Style::default().fg(ACCENT).bg(BASE)
}

pub fn success() -> Style {
    Style::default().fg(SUCCESS).bg(BASE)
}

pub fn warning() -> Style {
    Style::default().fg(WARNING).bg(BASE)
}

pub fn selected() -> Style {
    Style::default()
        .fg(TEXT)
        .bg(SELECTED)
        .add_modifier(Modifier::BOLD)
}

pub fn panel(title: impl Into<String>) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BORDER).bg(PANEL))
        .style(Style::default().fg(TEXT).bg(PANEL))
        .title(title.into())
        .title_style(
            Style::default()
                .fg(TEXT)
                .bg(PANEL)
                .add_modifier(Modifier::BOLD),
        )
}

pub fn command_header(title: impl Into<String>) -> Block<'static> {
    Block::default()
        .borders(Borders::TOP | Borders::BOTTOM)
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().fg(TEXT).bg(BASE))
        .title(title.into())
        .title_style(
            Style::default()
                .fg(ACCENT)
                .bg(BASE)
                .add_modifier(Modifier::BOLD),
        )
}

pub fn dialog(title: impl Into<String>) -> Block<'static> {
    dialog_with_border(title, BORDER)
}

pub fn dialog_with_border(title: impl Into<String>, color: Color) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(color))
        .style(Style::default().fg(TEXT).bg(BASE))
        .title(title.into())
        .title_style(
            Style::default()
                .fg(TEXT)
                .bg(BASE)
                .add_modifier(Modifier::BOLD),
        )
}

pub fn input(title: impl Into<String>, active: bool) -> Block<'static> {
    let color = if active { ACCENT } else { BORDER };
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(color))
        .style(Style::default().fg(TEXT).bg(BASE))
        .title(title.into())
        .title_style(if active { accent() } else { muted() })
}
