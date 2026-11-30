use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Paragraph},
};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Instant;

use crate::{components::input::{Input, InputState}, core::screen::{Action, Screen}};

struct MarkdownBuffer {
    lines: Vec<Line<'static>>,
    spans: Vec<Span<'static>>,
    line_width: usize,
    max_width: usize,
}

impl MarkdownBuffer {
    fn new(max_width: usize) -> Self {
        Self {
            lines: Vec::new(),
            spans: Vec::new(),
            line_width: 0,
            max_width: max_width.max(1),
        }
    }

    fn push_text(&mut self, text: &str, style: Style) {
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                self.newline();
            }

            let chars: Vec<char> = line.chars().collect();
            let mut offset = 0;
            while offset < chars.len() {
                if self.line_width == self.max_width {
                    self.newline();
                }
                let chunk_len = (self.max_width - self.line_width).min(chars.len() - offset);
                let chunk: String = chars[offset..offset + chunk_len].iter().collect();
                self.spans.push(Span::styled(chunk, style));
                self.line_width += chunk_len;
                offset += chunk_len;
            }
        }
    }

    fn newline(&mut self) {
        self.lines
            .push(Line::from(std::mem::take(&mut self.spans)));
        self.line_width = 0;
    }

    fn paragraph_break(&mut self) {
        if !self.spans.is_empty() {
            self.newline();
        }
        if self.lines.last().is_some_and(|line| !line.spans.is_empty()) {
            self.lines.push(Line::default());
        }
    }

    fn finish(mut self) -> Vec<Line<'static>> {
        if !self.spans.is_empty() {
            self.newline();
        }
        while self.lines.last().is_some_and(|line| line.spans.is_empty()) {
            self.lines.pop();
        }
        if self.lines.is_empty() {
            self.lines.push(Line::default());
        }
        self.lines
    }
}

fn pop_markdown_style(styles: &mut Vec<Style>) {
    if styles.len() > 1 {
        styles.truncate(styles.len() - 1);
    }
}

enum ApiEvent {
    Text(String),
    Finished(Result<(), String>),
}

#[derive(Serialize, Deserialize, Clone)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

pub struct MessagesScreen {
    pub messages: Vec<ChatMessage>,
    pub prompt_field: InputState,
    show_popup: bool,
    scroll: u16,
    max_scroll: u16,
    message_view_height: u16,
    follow_bottom: bool,
    response_rx: Option<Receiver<ApiEvent>>,
    response_started_at: Option<Instant>,
}

impl MessagesScreen {
    pub fn new(messages: Vec<ChatMessage>) -> Self {
        let mut screen = Self {
            messages,
            prompt_field: Default::default(),
            show_popup: false,
            scroll: 0,
            max_scroll: 0,
            message_view_height: 1,
            follow_bottom: true,
            response_rx: None,
            response_started_at: None,
        };
        if screen
            .messages
            .last()
            .filter(|message| message.role == "user")
            .is_some()
        {
            screen.start_response();
        }
        screen
    }

    fn start_response(&mut self) {
        let history: Vec<crate::core::api::ChatTurn> = self
            .messages
            .iter()
            .filter(|message| {
                matches!(message.role.as_str(), "user" | "assistant")
                    && !message.content.is_empty()
            })
            .map(|message| crate::core::api::ChatTurn {
                role: message.role.clone(),
                content: message.content.clone(),
            })
            .collect();
        let (sender, receiver) = mpsc::channel();
        self.messages.push(ChatMessage {
            role: "assistant".into(),
            content: String::new(),
        });
        self.response_rx = Some(receiver);
        self.response_started_at = Some(Instant::now());
        self.follow_bottom = true;

        std::thread::spawn(move || {
            let result: anyhow::Result<String> =
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime.block_on(crate::core::api::ask_stream(
                        &history,
                        |text| {
                            let _ = sender.send(ApiEvent::Text(text.to_owned()));
                        },
                    )),
                    Err(error) => Err(error.into()),
                };

            let event = match result {
                Ok(_) => ApiEvent::Finished(Ok(())),
                Err(error) => ApiEvent::Finished(Err(error.to_string())),
            };
            let _ = sender.send(event);
        });
    }

    fn finish_response_with_error(&mut self, error: String) {
        self.response_started_at = None;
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
        if let Some(started_at) = self.response_started_at.take() {
            let seconds = started_at.elapsed().as_secs_f64().round().max(1.0) as u64;
            self.messages.push(ChatMessage {
                role: "status".into(),
                content: format!("Responded in {seconds}s"),
            });
        }
        self.follow_bottom = true;
    }

    fn render_markdown(markdown: &str, max_width: usize) -> Vec<Line<'static>> {
        let base_style = Style::new().fg(Color::White);
        let mut styles = vec![base_style];
        let mut list_stack: Vec<Option<u64>> = Vec::new();
        let mut table_cells = 0;
        let mut buffer = MarkdownBuffer::new(max_width);

        for event in Parser::new_ext(markdown, Options::all()) {
            let style = *styles.last().unwrap_or(&base_style);
            match event {
                Event::Start(tag) => match tag {
                    Tag::Heading { level, .. } => {
                        buffer.paragraph_break();
                        let color = match level {
                            HeadingLevel::H1 => Color::Cyan,
                            HeadingLevel::H2 => Color::LightCyan,
                            _ => Color::White,
                        };
                        styles.push(style.fg(color).add_modifier(Modifier::BOLD));
                    }
                    Tag::BlockQuote(_) => {
                        buffer.paragraph_break();
                        styles.push(style.fg(Color::Gray));
                        buffer.push_text("│ ", style.fg(Color::Gray));
                    }
                    Tag::CodeBlock(_) => {
                        buffer.paragraph_break();
                        styles.push(style.fg(Color::Yellow).bg(Color::DarkGray));
                    }
                    Tag::Strong => styles.push(style.add_modifier(Modifier::BOLD)),
                    Tag::Emphasis => styles.push(style.add_modifier(Modifier::ITALIC)),
                    Tag::Strikethrough => {
                        styles.push(style.add_modifier(Modifier::CROSSED_OUT))
                    }
                    Tag::Link { .. } => {
                        styles.push(style.fg(Color::Cyan).add_modifier(Modifier::UNDERLINED))
                    }
                    Tag::List(start) => {
                        buffer.paragraph_break();
                        list_stack.push(start);
                    }
                    Tag::Item => {
                        let indent = "  ".repeat(list_stack.len().saturating_sub(1));
                        let marker = match list_stack.last_mut() {
                            Some(Some(next)) => {
                                let current = *next;
                                *next = next.saturating_add(1);
                                format!("{current}. ")
                            }
                            Some(None) | None => "• ".into(),
                        };
                        buffer.push_text(&format!("{indent}{marker}"), style);
                    }
                    Tag::Table(_) => {
                        buffer.paragraph_break();
                        table_cells = 0;
                    }
                    Tag::TableHead => styles.push(style.add_modifier(Modifier::BOLD)),
                    Tag::TableRow => table_cells = 0,
                    Tag::TableCell => {
                        if table_cells > 0 {
                            buffer.push_text(" │ ", style);
                        }
                        table_cells += 1;
                    }
                    _ => {}
                },
                Event::End(tag) => match tag {
                    TagEnd::Paragraph => buffer.paragraph_break(),
                    TagEnd::Heading(_) => {
                        pop_markdown_style(&mut styles);
                        buffer.paragraph_break();
                    }
                    TagEnd::BlockQuote(_) => {
                        pop_markdown_style(&mut styles);
                        buffer.paragraph_break();
                    }
                    TagEnd::CodeBlock => {
                        pop_markdown_style(&mut styles);
                        buffer.paragraph_break();
                    }
                    TagEnd::Strong
                    | TagEnd::Emphasis
                    | TagEnd::Strikethrough
                    | TagEnd::Link => {
                        pop_markdown_style(&mut styles);
                    }
                    TagEnd::Item | TagEnd::TableRow => buffer.newline(),
                    TagEnd::List(_) => {
                        list_stack.pop();
                        buffer.paragraph_break();
                    }
                    TagEnd::TableHead => {
                        pop_markdown_style(&mut styles);
                        buffer.newline();
                    }
                    TagEnd::Table => buffer.paragraph_break(),
                    _ => {}
                },
                Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                    buffer.push_text(&text, style)
                }
                Event::Code(code) => {
                    buffer.push_text(&code, style.fg(Color::Yellow).bg(Color::DarkGray))
                }
                Event::InlineMath(math) | Event::DisplayMath(math) => {
                    buffer.push_text(&math, style)
                }
                Event::FootnoteReference(label) => {
                    buffer.push_text(&format!("[^{label}]"), style)
                }
                Event::SoftBreak => buffer.push_text(" ", style),
                Event::HardBreak => buffer.newline(),
                Event::Rule => {
                    buffer.paragraph_break();
                    let rule = "─".repeat(buffer.max_width);
                    buffer.push_text(&rule, style.add_modifier(Modifier::DIM));
                    buffer.paragraph_break();
                }
                Event::TaskListMarker(checked) => {
                    buffer.push_text(if checked { "[x] " } else { "[ ] " }, style)
                }
            }
        }

        buffer.finish()
    }

    fn wrap_text(text: &str, max_width: usize) -> Vec<String> {
        let max_width = max_width.max(1);
        let mut lines = Vec::new();
        for raw_line in text.split('\n') {
            let mut current = String::new();
            for word in raw_line.split_whitespace() {
                let word_chars: Vec<char> = word.chars().collect();
                if !current.is_empty()
                    && current.chars().count() + 1 + word_chars.len() <= max_width
                {
                    current.push(' ');
                    current.push_str(word);
                } else {
                    if !current.is_empty() {
                        lines.push(std::mem::take(&mut current));
                    }
                    for chunk in word_chars.chunks(max_width) {
                        let chunk: String = chunk.iter().collect();
                        if chunk.chars().count() == max_width {
                            lines.push(chunk);
                        } else {
                            current = chunk;
                        }
                    }
                }
            }
            if !current.is_empty() || raw_line.is_empty() {
                lines.push(current);
            }
        }
        if lines.is_empty() {
            lines.push(String::new());
        }
        lines
    }
}

impl Screen for MessagesScreen {
    fn render(&mut self, frame: &mut Frame, area: Rect) {
        let [_, content_area,_] = Layout::horizontal([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(area);

        let input_prompt = Input::new("How can i help you today?")
            .focused(true)
            .bg(Color::Rgb(30, 30, 30));
        let input_height = input_prompt.height_for_width(
            &self.prompt_field,
            content_area.width,
            content_area.height.saturating_sub(1),
        );
        let [message_area, input_area] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(input_height)
        ])
        .areas(content_area);

        let max_user_width = usize::from(message_area.width) / 2;
        let mut chat_lines = Vec::new();
        for msg in &self.messages {
            if msg.role == "user" {
                let bg_color = Color::Rgb(30, 30, 30);
                let bg_style = Style::new().bg(bg_color).fg(Color::White);
                let wrap_width = max_user_width.saturating_sub(4).max(1);
                let wrapped_lines = Self::wrap_text(&msg.content, wrap_width);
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
                    chat_lines.push(Line::from(vec![Span::styled(padded, bg_style)])
                        .alignment(Alignment::Right));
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
                } else if msg.role == "assistant" && msg.content.is_empty() && self.response_rx.is_some() {
                    chat_lines.push(Line::from(vec![Span::styled(
                        "Thinking...",
                        Style::new()
                            .fg(Color::DarkGray)
                            .add_modifier(Modifier::ITALIC),
                    )]));
                } else if msg.role == "assistant" {
                    chat_lines.extend(Self::render_markdown(&msg.content, max_width));
                } else {
                    let wrapped_lines = Self::wrap_text(&msg.content, max_width);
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
    }

    fn tick(&mut self) -> Action {
        loop {
            let event = match self.response_rx.as_ref() {
                Some(receiver) => receiver.try_recv(),
                None => break,
            };

            match event {
                Ok(ApiEvent::Text(text)) => {
                    if let Some(message) = self
                        .messages
                        .last_mut()
                        .filter(|message| message.role == "assistant")
                    {
                        message.content.push_str(&text);
                    }
                }
                Ok(ApiEvent::Finished(result)) => {
                    match result {
                        Ok(()) => self.finish_response_successfully(),
                        Err(error) => self.finish_response_with_error(error),
                    }
                    self.response_rx = None;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.finish_response_with_error(
                        "The response stream ended unexpectedly.".into(),
                    );
                    self.response_rx = None;
                    break;
                }
            }
        }
        Action::None
    }

    fn handle_key(&mut self, key: ratatui::crossterm::event::KeyEvent) -> Action {
        if self.prompt_field.handle_key(key) {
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

        if key.code == KeyCode::Char('p') && key.modifiers.contains(KeyModifiers::CONTROL)
        {
            self.show_popup = !self.show_popup;
            return Action::None;
        }

        match key.code {
            KeyCode::Enter => {
                if self.response_rx.is_some() {
                    return Action::None;
                }
                let input = self.prompt_field.value().to_owned();
                if !input.is_empty() {
                    self.prompt_field.clear();
                    let prompt = input.trim().to_string();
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

#[cfg(test)]
mod tests {
    use super::MessagesScreen;
    use ratatui::style::Modifier;

    #[test]
    fn markdown_renders_strong_text_with_bold_style() {
        let lines = MessagesScreen::render_markdown("**bold**", 80);

        assert_eq!(lines[0].spans[0].content.as_ref(), "bold");
        assert!(lines[0].spans[0].style.add_modifier.contains(Modifier::BOLD));
    }
}