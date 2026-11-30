use ratatui::{
    crossterm::event::{KeyCode, KeyEvent},
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
    Frame,
};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use crate::{
    components::input::{Input, InputState},
    core::{
        screen::{Action, Screen},
        session_store::{ChatMessage, ChatSession, SessionStore},
        settings::Settings,
        tools::EditProposal,
    },
    helpers::{
        agent_response::{self, ResponseEvent},
        markdown, text,
    },
};

const SESSION_SAVE_INTERVAL: Duration = Duration::from_millis(750);

pub struct MessagesScreen {
    pub messages: Vec<ChatMessage>,
    pub prompt_field: InputState,
    scroll: u16,
    max_scroll: u16,
    message_view_height: u16,
    follow_bottom: bool,
    response_rx: Option<Receiver<ResponseEvent>>,
    response_started_at: Option<Instant>,
    pending_approval: Option<(EditProposal, Sender<bool>)>,
    approval_scroll: u16,
    agent_activity: Option<String>,
    model_label: String,
    session: Option<ChatSession>,
    session_store: Option<SessionStore>,
    session_error: Option<String>,
    session_dirty: bool,
    last_session_save: Instant,
}

fn configured_model_label() -> String {
    match Settings::load() {
        Ok(settings) if settings.model.trim().is_empty() => "not configured".to_owned(),
        Ok(settings) => settings.model,
        Err(error) => format!("Unavailable: {error:#}"),
    }
}

impl MessagesScreen {
    pub fn new(messages: Vec<ChatMessage>) -> Self {
        Self::with_session(messages, None, true)
    }

    pub fn from_session(mut session: ChatSession) -> Self {
        let interrupted = session
            .messages
            .last()
            .is_some_and(|message| message.role == "assistant" && message.content.is_empty());
        if interrupted {
            session.messages.pop();
        }
        let mut screen = Self::with_session(session.messages.clone(), Some(session), false);
        if interrupted {
            screen.messages.push(ChatMessage {
                role: "status".into(),
                content: "Previous response did not finish.".into(),
            });
            screen.session_dirty = true;
            screen.persist_session();
        }
        screen
    }

    fn with_session(
        messages: Vec<ChatMessage>,
        session: Option<ChatSession>,
        start_response: bool,
    ) -> Self {
        let (session_store, session_error) = match SessionStore::current() {
            Ok(store) => (Some(store), None),
            Err(error) => (
                None,
                Some(format!("Session storage unavailable: {error:#}")),
            ),
        };
        let mut screen = Self {
            messages,
            prompt_field: Default::default(),
            scroll: 0,
            max_scroll: 0,
            message_view_height: 1,
            follow_bottom: true,
            response_rx: None,
            response_started_at: None,
            pending_approval: None,
            approval_scroll: 0,
            agent_activity: None,
            model_label: configured_model_label(),
            session,
            session_store,
            session_error,
            session_dirty: false,
            last_session_save: Instant::now(),
        };
        if start_response
            && screen
                .messages
                .last()
                .filter(|message| message.role == "user")
                .is_some()
        {
            screen.start_response();
        }
        screen
    }

    fn refresh_model_label(&mut self) {
        self.model_label = configured_model_label();
    }

    fn start_response(&mut self) {
        let history: Vec<crate::core::api::ChatTurn> = self
            .messages
            .iter()
            .filter(|message| {
                matches!(message.role.as_str(), "user" | "assistant") && !message.content.is_empty()
            })
            .map(|message| crate::core::api::ChatTurn {
                role: message.role.clone(),
                content: message.content.clone(),
            })
            .collect();
        self.messages.push(ChatMessage {
            role: "assistant".into(),
            content: String::new(),
        });
        if self.session.is_none() {
            if let Some(store) = &self.session_store {
                match store.create(self.messages.clone()) {
                    Ok(session) => self.session = Some(session),
                    Err(error) => {
                        self.session_error = Some(format!("Could not create session: {error:#}"));
                    }
                }
            }
        }
        self.session_dirty = true;
        self.persist_session();
        self.response_rx = Some(agent_response::start_response(history));
        self.response_started_at = Some(Instant::now());
        self.follow_bottom = true;
    }

    fn persist_session(&mut self) {
        let (Some(store), Some(session)) = (&self.session_store, &mut self.session) else {
            return;
        };
        session.messages.clone_from(&self.messages);
        self.last_session_save = Instant::now();
        match store.save(session) {
            Ok(()) => {
                self.session_dirty = false;
                self.session_error = None;
            }
            Err(error) => {
                self.session_error = Some(format!("Could not save session: {error:#}"));
            }
        }
    }

    fn finish_response_with_error(&mut self, error: String) {
        self.response_started_at = None;
        self.agent_activity = None;
        if self
            .messages
            .last()
            .is_some_and(|message| message.role == "assistant" && message.content.is_empty())
        {
            self.messages.pop();
        }
        self.messages.push(ChatMessage {
            role: "error".into(),
            content: format!("Request failed: {error}"),
        });
        self.follow_bottom = true;
    }

    fn finish_response_successfully(&mut self) {
        self.agent_activity = None;
        if let Some(started_at) = self.response_started_at.take() {
            let seconds = started_at.elapsed().as_secs_f64().round().max(1.0) as u64;
            self.messages.push(ChatMessage {
                role: "status".into(),
                content: format!("Responded in {seconds}s"),
            });
        }
        self.follow_bottom = true;
    }

    fn respond_to_edit_approval(&mut self, approve: bool) {
        if let Some((proposal, reply)) = self.pending_approval.take() {
            if reply.send(approve).is_err() {
                self.messages.push(ChatMessage {
                    role: "error".into(),
                    content: format!("Could not deliver approval for `{}`.", proposal.path),
                });
            } else {
                self.agent_activity = Some(if approve {
                    format!("Approved edit to {}", proposal.path)
                } else {
                    format!("Declined edit to {}", proposal.path)
                });
            }
            self.approval_scroll = 0;
            self.follow_bottom = true;
        }
    }

    fn render_edit_approval(&self, frame: &mut Frame) {
        let Some((proposal, _)) = &self.pending_approval else {
            return;
        };
        let area = frame
            .area()
            .centered(Constraint::Percentage(88), Constraint::Percentage(82));
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::new().fg(Color::Yellow))
            .title(format!(
                " Review edit: {} | Y apply, N reject, arrows scroll ",
                proposal.path
            ));
        let text = Text::from(
            proposal
                .diff
                .lines()
                .map(|line| {
                    let style = if line.starts_with('+') {
                        Style::new().fg(Color::Green)
                    } else if line.starts_with('-') {
                        Style::new().fg(Color::Red)
                    } else {
                        Style::new().fg(Color::Gray)
                    };
                    Line::from(Span::styled(line.to_owned(), style))
                })
                .collect::<Vec<_>>(),
        );
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(text)
                .block(block)
                .wrap(Wrap { trim: false })
                .scroll((self.approval_scroll, 0)),
            area,
        );
    }
}

impl Screen for MessagesScreen {
    fn render(&mut self, frame: &mut Frame, area: Rect) {
        let [_, content_area, _] = Layout::horizontal([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(area);

        let input_placeholder = if self.pending_approval.is_some() {
            "Respond to the proposed edit above"
        } else if self.response_rx.is_some() {
            "Waiting for the AI response..."
        } else {
            "How can i help you today?"
        };
        let input_prompt = Input::new(input_placeholder)
            .focused(self.response_rx.is_none())
            .bg(Color::Rgb(30, 30, 30));
        let input_height = input_prompt.height_for_width(
            &self.prompt_field,
            content_area.width,
            content_area.height.saturating_sub(3),
        );
        let [message_area, input_area, _, footer_area] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(input_height),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(content_area);

        let max_user_width = usize::from(message_area.width) / 2;
        let mut chat_lines = Vec::new();
        for msg in &self.messages {
            if msg.role == "user" {
                let bg_color = Color::Rgb(30, 30, 30);
                let bg_style = Style::new().bg(bg_color).fg(Color::White);
                let wrap_width = max_user_width.saturating_sub(4).max(1);
                let wrapped_lines = text::wrap_text(&msg.content, wrap_width);
                let bubble_text_width = wrapped_lines
                    .iter()
                    .map(|line| line.chars().count())
                    .max()
                    .unwrap_or(1)
                    .max(1);
                let padding_line = || {
                    Line::from(vec![Span::styled(
                        " ".repeat(bubble_text_width + 4),
                        bg_style,
                    )])
                    .alignment(Alignment::Right)
                };

                chat_lines.push(padding_line());
                for text_line in wrapped_lines {
                    let padded = format!("  {:<width$}  ", text_line, width = bubble_text_width);
                    chat_lines.push(
                        Line::from(vec![Span::styled(padded, bg_style)])
                            .alignment(Alignment::Right),
                    );
                }
                chat_lines.push(padding_line());
            } else {
                let max_width = usize::from(message_area.width).max(1);
                if msg.role == "status" {
                    chat_lines.push(Line::from(vec![Span::styled(
                        msg.content.clone(),
                        Style::new()
                            .fg(Color::DarkGray)
                            .add_modifier(Modifier::ITALIC),
                    )]));
                } else if msg.role == "assistant"
                    && msg.content.is_empty()
                    && self.response_rx.is_some()
                {
                    chat_lines.push(Line::from(vec![Span::styled(
                        "Thinking...",
                        Style::new()
                            .fg(Color::DarkGray)
                            .add_modifier(Modifier::ITALIC),
                    )]));
                } else if msg.role == "assistant" {
                    chat_lines.extend(markdown::render_markdown(&msg.content, max_width));
                } else {
                    let wrapped_lines = text::wrap_text(&msg.content, max_width);
                    let content_style = Style::new().fg(if msg.role == "error" {
                        Color::Red
                    } else {
                        Color::White
                    });
                    for text_line in wrapped_lines {
                        chat_lines.push(Line::from(vec![Span::styled(text_line, content_style)]));
                    }
                }
            }
            chat_lines.push(Line::raw(""));
        }
        if self.response_rx.is_some() {
            if let Some(activity) = &self.agent_activity {
                let style = if activity.starts_with("Tool failed:") {
                    Style::new().fg(Color::Red).add_modifier(Modifier::ITALIC)
                } else {
                    Style::new()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::ITALIC)
                };
                chat_lines.push(Line::from(Span::styled(activity.clone(), style)));
            }
        }
        if let Some(error) = &self.session_error {
            chat_lines.push(Line::from(Span::styled(
                error.clone(),
                Style::new().fg(Color::Red).add_modifier(Modifier::ITALIC),
            )));
        }

        self.max_scroll = chat_lines
            .len()
            .saturating_sub(usize::from(message_area.height))
            .min(usize::from(u16::MAX)) as u16;
        self.message_view_height = message_area.height.max(1);
        if self.follow_bottom {
            self.scroll = self.max_scroll;
        } else {
            self.scroll = self.scroll.min(self.max_scroll);
        }
        frame.render_widget(
            Paragraph::new(Text::from(chat_lines))
                .block(Block::default())
                .scroll((self.scroll, 0)),
            message_area,
        );

        frame.render_stateful_widget(input_prompt, input_area, &mut self.prompt_field);
        if let Some(pos) = self.prompt_field.cursor_pos {
            frame.set_cursor_position(pos);
        }
        let [model_area, settings_area] =
            Layout::horizontal([Constraint::Min(1), Constraint::Length(20)]).areas(footer_area);
        frame.render_widget(
            Paragraph::new(self.model_label.as_str()).style(Style::new().fg(Color::DarkGray)),
            model_area,
        );
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    "ctrl+p",
                    Style::new().fg(Color::White).add_modifier(Modifier::BOLD),
                ),
                Span::raw(" settings"),
            ]))
            .alignment(Alignment::Right)
            .style(Style::new().fg(Color::DarkGray)),
            settings_area,
        );
        self.render_edit_approval(frame);
    }

    fn refresh_settings(&mut self) {
        self.refresh_model_label();
    }

    fn is_busy(&self) -> bool {
        self.response_rx.is_some()
    }

    fn active_session_id(&self) -> Option<&str> {
        self.session.as_ref().map(|session| session.id.as_str())
    }

    fn tick(&mut self) -> Action {
        loop {
            let event = match self.response_rx.as_ref() {
                Some(receiver) => receiver.try_recv(),
                None => break,
            };

            match event {
                Ok(ResponseEvent::Text(text)) => {
                    if let Some(message) = self
                        .messages
                        .last_mut()
                        .filter(|message| message.role == "assistant")
                    {
                        message.content.push_str(&text);
                        self.session_dirty = true;
                    }
                }
                Ok(ResponseEvent::Activity(activity)) => {
                    if activity.starts_with("Tool failed:") {
                        self.messages.push(ChatMessage {
                            role: "error".into(),
                            content: activity,
                        });
                        self.agent_activity = None;
                        self.session_dirty = true;
                    } else {
                        self.agent_activity = Some(activity);
                    }
                    self.follow_bottom = true;
                }
                Ok(ResponseEvent::ApprovalRequested(proposal, reply)) => {
                    self.pending_approval = Some((proposal, reply));
                    self.approval_scroll = 0;
                }
                Ok(ResponseEvent::Finished(result)) => {
                    match result {
                        Ok(()) => self.finish_response_successfully(),
                        Err(error) => self.finish_response_with_error(error),
                    }
                    self.session_dirty = true;
                    self.response_rx = None;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.finish_response_with_error(
                        "The response stream ended unexpectedly.".into(),
                    );
                    self.session_dirty = true;
                    self.response_rx = None;
                    break;
                }
            }
        }
        if self.session_dirty
            && (self.response_rx.is_none()
                || self.last_session_save.elapsed() >= SESSION_SAVE_INTERVAL)
        {
            self.persist_session();
        }
        Action::None
    }

    fn handle_key(&mut self, key: KeyEvent) -> Action {
        if self.pending_approval.is_some() {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.respond_to_edit_approval(true);
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.respond_to_edit_approval(false);
                }
                KeyCode::Up => self.approval_scroll = self.approval_scroll.saturating_sub(1),
                KeyCode::Down => self.approval_scroll = self.approval_scroll.saturating_add(1),
                KeyCode::PageUp => self.approval_scroll = self.approval_scroll.saturating_sub(10),
                KeyCode::PageDown => self.approval_scroll = self.approval_scroll.saturating_add(10),
                _ => {}
            }
            return Action::None;
        }

        let response_in_progress = self.response_rx.is_some();
        if response_in_progress && key.code == KeyCode::Esc {
            return Action::None;
        }

        if !response_in_progress && self.prompt_field.handle_key(key) {
            return Action::None;
        }

        let page_scroll = self.message_view_height.saturating_sub(1).max(1);
        match key.code {
            KeyCode::Up => {
                self.follow_bottom = false;
                self.scroll = self.scroll.saturating_sub(1);
                return Action::None;
            }
            KeyCode::Down => {
                self.scroll = self.scroll.saturating_add(1).min(self.max_scroll);
                self.follow_bottom = self.scroll == self.max_scroll;
                return Action::None;
            }
            KeyCode::PageUp => {
                self.follow_bottom = false;
                self.scroll = self.scroll.saturating_sub(page_scroll);
                return Action::None;
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_add(page_scroll).min(self.max_scroll);
                self.follow_bottom = self.scroll == self.max_scroll;
                return Action::None;
            }
            _ => {}
        }

        match key.code {
            KeyCode::Enter => {
                if response_in_progress {
                    return Action::None;
                }
                let prompt = self.prompt_field.value().trim().to_owned();
                if !prompt.is_empty() {
                    self.prompt_field.clear();
                    self.messages.push(ChatMessage {
                        content: prompt,
                        role: "user".into(),
                    });
                    self.start_response();
                }
                Action::None
            }
            KeyCode::Esc => Action::Quit,
            _ => Action::None,
        }
    }
}
