use ratatui::{
    buffer::Buffer,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Text},
    widgets::{Paragraph, Widget},
    Frame,
};
use tui_popup::{KnownSize, Popup};

use crate::core::session_store::ChatSession;

use super::{
    env_settings_popup::{EnvSettingsAction, EnvSettingsPopup},
    sessions_popup::{SessionsAction, SessionsPopup},
};

const BODY_WIDTH: usize = 48;
const BODY_HEIGHT: usize = 5;

pub enum SettingsPopupAction {
    None,
    Close,
    RefreshSettings,
    NewSession,
    CurrentSessionDeleted,
    OpenSession(ChatSession),
}

enum SettingsView {
    Menu { selected: usize },
    Environment(EnvSettingsPopup),
    Sessions(SessionsPopup),
}

enum ViewAction {
    None,
    ShowEnvironment,
    ShowSessions,
    BackToMenu(usize),
    Close,
    RefreshSettings,
    NewSession,
    CurrentSessionDeleted,
    OpenSession(ChatSession),
}

pub struct SettingsPopup {
    view: SettingsView,
    active_session_id: Option<String>,
}

impl SettingsPopup {
    pub fn open(active_session_id: Option<String>) -> Self {
        Self {
            view: SettingsView::Menu { selected: 0 },
            active_session_id,
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> SettingsPopupAction {
        let action = match &mut self.view {
            SettingsView::Menu { selected } => match key.code {
                KeyCode::Esc => ViewAction::Close,
                KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    ViewAction::Close
                }
                KeyCode::Up | KeyCode::Down => {
                    *selected = 1 - *selected;
                    ViewAction::None
                }
                KeyCode::Enter => {
                    if *selected == 0 {
                        ViewAction::ShowSessions
                    } else {
                        ViewAction::ShowEnvironment
                    }
                }
                _ => ViewAction::None,
            },
            SettingsView::Environment(popup) => match popup.handle_key(key) {
                EnvSettingsAction::None => ViewAction::None,
                EnvSettingsAction::Back => ViewAction::BackToMenu(1),
                EnvSettingsAction::Close => ViewAction::Close,
                EnvSettingsAction::Saved => ViewAction::RefreshSettings,
            },
            SettingsView::Sessions(popup) => match popup.handle_key(key) {
                SessionsAction::None => ViewAction::None,
                SessionsAction::Back => ViewAction::BackToMenu(0),
                SessionsAction::Close => ViewAction::Close,
                SessionsAction::NewSession => ViewAction::NewSession,
                SessionsAction::CurrentSessionDeleted => ViewAction::CurrentSessionDeleted,
                SessionsAction::OpenSession(session) => ViewAction::OpenSession(session),
            },
        };

        match action {
            ViewAction::None => SettingsPopupAction::None,
            ViewAction::ShowEnvironment => {
                self.view = SettingsView::Environment(EnvSettingsPopup::open());
                SettingsPopupAction::None
            }
            ViewAction::ShowSessions => {
                self.view =
                    SettingsView::Sessions(SessionsPopup::open(self.active_session_id.clone()));
                SettingsPopupAction::None
            }
            ViewAction::BackToMenu(selected) => {
                self.view = SettingsView::Menu { selected };
                SettingsPopupAction::None
            }
            ViewAction::Close => SettingsPopupAction::Close,
            ViewAction::RefreshSettings => {
                self.view = SettingsView::Menu { selected: 1 };
                SettingsPopupAction::RefreshSettings
            }
            ViewAction::NewSession => SettingsPopupAction::NewSession,
            ViewAction::CurrentSessionDeleted => SettingsPopupAction::CurrentSessionDeleted,
            ViewAction::OpenSession(session) => SettingsPopupAction::OpenSession(session),
        }
    }

    pub fn render(&mut self, frame: &mut Frame) {
        match &mut self.view {
            SettingsView::Menu { selected } => {
                let popup = Popup::new(SettingsMenuBody {
                    selected: *selected,
                })
                .title("Settings")
                .border_style(Style::new().fg(Color::DarkGray));
                frame.render_widget(popup, frame.area());
            }
            SettingsView::Environment(popup) => popup.render(frame),
            SettingsView::Sessions(popup) => popup.render(frame),
        }
    }
}

struct SettingsMenuBody {
    selected: usize,
}

impl KnownSize for SettingsMenuBody {
    fn width(&self) -> usize {
        BODY_WIDTH
    }

    fn height(&self) -> usize {
        BODY_HEIGHT
    }
}

impl Widget for SettingsMenuBody {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let options = ["Sessions", "Env Settings"];
        let lines = options
            .iter()
            .enumerate()
            .map(|(index, option)| {
                let marker = if index == self.selected { "> " } else { "  " };
                let style = if index == self.selected {
                    Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)
                } else {
                    Style::new().fg(Color::White)
                };
                Line::styled(format!("{marker}{option}"), style)
            })
            .chain(std::iter::once(Line::from(
                "Up/Down: select   Enter: open   Esc: close",
            )))
            .collect::<Vec<_>>();
        Paragraph::new(Text::from(lines)).render(area, buf);
    }
}
