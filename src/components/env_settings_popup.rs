use ratatui::{
    buffer::Buffer,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, StatefulWidget, Widget},
};
use tui_popup::{KnownSize, Popup};

use crate::{
    components::input::{Input, InputState},
    core::settings::Settings,
};

const BODY_WIDTH: usize = 64;
const BODY_HEIGHT: usize = 16;

pub(super) struct EnvSettingsPopup {
    settings: Settings,
    model: InputState,
    endpoint: InputState,
    api_key: InputState,
    focus: usize,
    remove_api_key: bool,
    error: Option<String>,
    cursor_pos: Option<Position>,
}

pub(super) enum EnvSettingsAction {
    None,
    Back,
    Close,
    Saved,
}

impl EnvSettingsPopup {
    pub fn open() -> Self {
        let (settings, error) = match Settings::load() {
            Ok(settings) => (settings, None),
            Err(error) => (
                Settings::default(),
                Some(format!("Settings could not be loaded: {error}")),
            ),
        };
        let mut model = InputState::default();
        model.set_value(settings.model.clone());
        let mut endpoint = InputState::default();
        endpoint.set_value(settings.endpoint.clone());

        Self {
            settings,
            model,
            endpoint,
            api_key: InputState::default(),
            focus: 0,
            remove_api_key: false,
            error,
            cursor_pos: None,
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> EnvSettingsAction {
        if key.code == KeyCode::Esc {
            return EnvSettingsAction::Back;
        }
        if key.code == KeyCode::Char('p') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return EnvSettingsAction::Close;
        }

        if key.code == KeyCode::Tab {
            self.focus = (self.focus + 1) % 5;
            return EnvSettingsAction::None;
        }
        if key.code == KeyCode::BackTab {
            self.focus = (self.focus + 4) % 5;
            return EnvSettingsAction::None;
        }

        if key.code == KeyCode::Enter
            || (key.code == KeyCode::Char('s') && key.modifiers.contains(KeyModifiers::CONTROL))
        {
            match self.save() {
                Ok(()) => return EnvSettingsAction::Saved,
                Err(error) => self.error = Some(error.to_string()),
            }
            return EnvSettingsAction::None;
        }

        match self.focus {
            0 => match key.code {
                KeyCode::Left | KeyCode::Right => {
                    self.settings.provider = self.settings.provider.next();
                    self.error = None;
                }
                _ => {}
            },
            1 => {
                if self.model.handle_key(key) {
                    self.error = None;
                }
            }
            2 => {
                if self.endpoint.handle_key(key) {
                    self.error = None;
                }
            }
            3 => {
                if self.api_key.handle_key(key) {
                    self.remove_api_key = false;
                    self.error = None;
                }
            }
            4 if key.code == KeyCode::Char(' ') => {
                self.remove_api_key = !self.remove_api_key;
                self.error = None;
            }
            _ => {}
        }
        EnvSettingsAction::None
    }

    pub fn render(&mut self, frame: &mut ratatui::Frame) {
        let popup = Popup::new(SettingsBody { settings: self })
            .title("Env Settings")
            .border_style(Style::new().fg(Color::DarkGray));
        frame.render_widget(popup, frame.area());
        if let Some(position) = self.cursor_pos {
            frame.set_cursor_position(position);
        }
    }

    fn save(&mut self) -> anyhow::Result<()> {
        self.settings.model = self.model.value().trim().to_owned();
        self.settings.endpoint = self.endpoint.value().trim().to_owned();
        self.settings.save()?;

        if !self.api_key.value().is_empty() {
            Settings::save_api_key(self.api_key.value())?;
        } else if self.remove_api_key {
            Settings::delete_api_key()?;
        }
        self.error = None;
        Ok(())
    }
}

struct SettingsBody<'a> {
    settings: &'a mut EnvSettingsPopup,
}

impl KnownSize for SettingsBody<'_> {
    fn width(&self) -> usize {
        BODY_WIDTH
    }

    fn height(&self) -> usize {
        BODY_HEIGHT
    }
}

impl Widget for SettingsBody<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let rows = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);

        let settings = &mut *self.settings;
        let provider_style = if settings.focus == 0 {
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::White)
        };
        Paragraph::new(Line::from(vec![
            Span::styled("Provider: ", Style::new().fg(Color::DarkGray)),
            Span::styled(
                format!("< {} > (Left/Right)", settings.settings.provider.name()),
                provider_style,
            ),
        ]))
        .render(rows[0], buf);

        render_label("Model", settings.focus == 1, rows[1], buf);
        StatefulWidget::render(
            Input::new("e.g. claude-sonnet-4-5").focused(settings.focus == 1),
            rows[2],
            buf,
            &mut settings.model,
        );

        render_label(
            "Endpoint (blank uses provider default)",
            settings.focus == 2,
            rows[3],
            buf,
        );
        StatefulWidget::render(
            Input::new("https://...").focused(settings.focus == 2),
            rows[4],
            buf,
            &mut settings.endpoint,
        );

        render_label(
            "API key (leave blank to keep the current key)",
            settings.focus == 3,
            rows[5],
            buf,
        );
        StatefulWidget::render(
            Input::new("Stored in the system credential store")
                .masked(true)
                .focused(settings.focus == 3),
            rows[6],
            buf,
            &mut settings.api_key,
        );

        let remove_style = if settings.focus == 4 {
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::White)
        };
        let checked = if settings.remove_api_key { "x" } else { " " };
        Paragraph::new(Line::from(vec![
            Span::styled("[", remove_style),
            Span::styled(checked, remove_style),
            Span::styled("] Remove saved API key (Space)", remove_style),
        ]))
        .render(rows[7], buf);

        let status = settings
            .error
            .as_deref()
            .unwrap_or("Environment variables override saved values.");
        Paragraph::new(status)
            .style(Style::new().fg(if settings.error.is_some() {
                Color::Red
            } else {
                Color::DarkGray
            }))
            .render(rows[8], buf);
        Paragraph::new("Tab: next field   Enter/Ctrl+S: save   Esc: back")
            .style(Style::new().fg(Color::DarkGray))
            .render(rows[9], buf);

        settings.cursor_pos = match settings.focus {
            1 => settings.model.cursor_pos,
            2 => settings.endpoint.cursor_pos,
            3 => settings.api_key.cursor_pos,
            _ => None,
        };
    }
}

fn render_label(label: &str, focused: bool, area: Rect, buf: &mut Buffer) {
    let style = if focused {
        Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(Color::DarkGray)
    };
    Paragraph::new(label).style(style).render(area, buf);
}
