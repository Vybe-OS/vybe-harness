use ratatui::{
    buffer::Buffer,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Text},
    widgets::{Paragraph, Widget},
};
use tui_popup::{KnownSize, Popup};

use crate::core::session_store::{ChatSession, SessionStore, SessionSummary};

const BODY_WIDTH: usize = 72;
const BODY_HEIGHT: usize = 18;

pub(super) enum SessionsAction {
    None,
    Back,
    Close,
    NewSession,
    CurrentSessionDeleted,
    OpenSession(ChatSession),
}

pub(super) struct SessionsPopup {
    store: Option<SessionStore>,
    sessions: Vec<SessionSummary>,
    selected: usize,
    error: Option<String>,
    confirm_delete: bool,
    active_session_id: Option<String>,
}

impl SessionsPopup {
    pub fn open(active_session_id: Option<String>) -> Self {
        let mut popup = Self {
            store: None,
            sessions: Vec::new(),
            selected: 0,
            error: None,
            confirm_delete: false,
            active_session_id,
        };
        match SessionStore::current() {
            Ok(store) => {
                popup.store = Some(store);
                popup.reload();
            }
            Err(error) => popup.error = Some(format!("Sessions unavailable: {error:#}")),
        }
        popup
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> SessionsAction {
        if key.code == KeyCode::Char('p') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return SessionsAction::Close;
        }
        if self.confirm_delete {
            return match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    if self.delete_selected() {
                        SessionsAction::CurrentSessionDeleted
                    } else {
                        SessionsAction::None
                    }
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.confirm_delete = false;
                    SessionsAction::None
                }
                _ => SessionsAction::None,
            };
        }

        match key.code {
            KeyCode::Esc => SessionsAction::Back,
            KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
                SessionsAction::None
            }
            KeyCode::Down => {
                self.selected = self
                    .selected
                    .saturating_add(1)
                    .min(self.sessions.len().saturating_sub(1));
                SessionsAction::None
            }
            KeyCode::Enter => self.open_selected(),
            KeyCode::Char('n') | KeyCode::Char('N') => SessionsAction::NewSession,
            KeyCode::Char('d') | KeyCode::Char('D') if !self.sessions.is_empty() => {
                self.confirm_delete = true;
                SessionsAction::None
            }
            _ => SessionsAction::None,
        }
    }

    pub fn render(&mut self, frame: &mut ratatui::Frame) {
        frame.render_widget(
            Popup::new(SessionsBody { sessions: self })
                .title("Sessions")
                .border_style(Style::new().fg(Color::DarkGray)),
            frame.area(),
        );
    }

    fn reload(&mut self) {
        let Some(store) = &self.store else {
            return;
        };
        match store.list() {
            Ok(sessions) => {
                self.sessions = sessions;
                self.selected = self.selected.min(self.sessions.len().saturating_sub(1));
                self.error = None;
            }
            Err(error) => self.error = Some(format!("Could not list sessions: {error:#}")),
        }
    }

    fn open_selected(&mut self) -> SessionsAction {
        let Some(session) = self.sessions.get(self.selected) else {
            return SessionsAction::None;
        };
        let Some(store) = &self.store else {
            return SessionsAction::None;
        };
        match store.load(&session.id) {
            Ok(session) => SessionsAction::OpenSession(session),
            Err(error) => {
                self.error = Some(format!("Could not open session: {error:#}"));
                SessionsAction::None
            }
        }
    }

    fn delete_selected(&mut self) -> bool {
        self.confirm_delete = false;
        let Some(session) = self.sessions.get(self.selected) else {
            return false;
        };
        let id = session.id.clone();
        let is_active = self.active_session_id.as_deref() == Some(id.as_str());
        let Some(store) = &self.store else {
            return false;
        };
        match store.delete(&id) {
            Ok(()) => {
                self.reload();
                is_active
            }
            Err(error) => {
                self.error = Some(format!("Could not delete session: {error:#}"));
                false
            }
        }
    }
}

struct SessionsBody<'a> {
    sessions: &'a mut SessionsPopup,
}

impl KnownSize for SessionsBody<'_> {
    fn width(&self) -> usize {
        BODY_WIDTH
    }

    fn height(&self) -> usize {
        BODY_HEIGHT
    }
}

impl Widget for SessionsBody<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let rows: [Rect; 4] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);

        let sessions = &mut *self.sessions;
        let visible_rows = usize::from(rows[1].height);
        let start = sessions
            .selected
            .saturating_sub(visible_rows.saturating_sub(1));
        let lines = if sessions.sessions.is_empty() {
            vec![Line::from("No saved sessions. Press N to start a new one.")]
        } else {
            sessions
                .sessions
                .iter()
                .enumerate()
                .skip(start)
                .take(visible_rows)
                .map(|(index, session)| {
                    let marker = if index == sessions.selected {
                        "> "
                    } else {
                        "  "
                    };
                    let style = if index == sessions.selected {
                        Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)
                    } else {
                        Style::new().fg(Color::White)
                    };
                    Line::styled(format!("{marker}{}", session.title), style)
                })
                .collect()
        };
        Paragraph::new(Text::from(lines)).render(rows[1], buf);

        let status = if sessions.confirm_delete {
            sessions
                .sessions
                .get(sessions.selected)
                .map(|session| format!("Delete \"{}\"? Y confirm, N cancel", session.title))
                .unwrap_or_else(|| "No session selected.".to_owned())
        } else {
            sessions.error.clone().unwrap_or_default()
        };
        Paragraph::new(status)
            .style(
                Style::new().fg(if sessions.error.is_some() && !sessions.confirm_delete {
                    Color::Red
                } else {
                    Color::DarkGray
                }),
            )
            .render(rows[2], buf);
        Paragraph::new("Enter open  N new  D delete  Esc back")
            .style(Style::new().fg(Color::DarkGray))
            .render(rows[3], buf);
    }
}
