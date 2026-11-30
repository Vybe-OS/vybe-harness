use ratatui::{
    buffer::Buffer,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, Padding, Paragraph, StatefulWidget, Widget},
};

#[derive(Default)]
pub struct InputState {
    value: String,
    cursor: usize,
    pub cursor_pos: Option<Position>,
}

impl InputState {
    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn set_value(&mut self, value: String) {
        self.cursor = value.chars().count();
        self.value = value;
        self.cursor_pos = None;
    }

    fn line_count(&self, width: u16) -> usize {
        let width = usize::from(width.max(1));
        let char_count = self.value.chars().count();
        let content_lines = char_count.saturating_add(width - 1) / width;
        content_lines.max(1).max(self.cursor / width + 1)
    }

    fn wrapped_lines(&self, width: u16) -> Vec<String> {
        let width = usize::from(width.max(1));
        let mut lines = vec![String::new()];

        for (index, ch) in self.value.chars().enumerate() {
            if index > 0 && index % width == 0 {
                lines.push(String::new());
            }
            lines.last_mut().expect("input always has a line").push(ch);
        }

        lines.resize_with(self.line_count(width as u16), String::new);
        lines
    }

    fn cursor_position(&self, width: u16) -> (u16, u16) {
        let width = width.max(1);
        (
            (self.cursor % usize::from(width)) as u16,
            (self.cursor / usize::from(width)) as u16,
        )
    }

    fn byte_index(&self) -> usize {
        self.value
            .char_indices()
            .nth(self.cursor)
            .map_or(self.value.len(), |(i, _)| i)
    }

    pub fn clear(&mut self) {
        self.value.clear();
        self.cursor = 0;
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        let len = self.value.chars().count();
        match key.code {
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let i = self.byte_index();
                self.value.insert(i, c);
                self.cursor += 1;
            }
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                let i = self.byte_index();
                self.value.remove(i);
            }
            KeyCode::Delete if self.cursor < len => {
                let i = self.byte_index();
                self.value.remove(i);
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(len),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = len,
            _ => return false,
        }
        true
    }
}

pub struct Input<'a> {
    placeholder: &'a str,
    bg_color: Option<Color>,
    focused: bool,
    masked: bool,
}

impl<'a> Input<'a> {
    pub fn new(placeholder: &'a str) -> Self {
        Self {
            placeholder,
            bg_color: None,
            focused: false,
            masked: false,
        }
    }

    pub fn bg(mut self, color: Color) -> Self {
        self.bg_color = Some(color);
        self
    }

    pub fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    pub fn masked(mut self, masked: bool) -> Self {
        self.masked = masked;
        self
    }

    pub fn height_for_width(&self, state: &InputState, width: u16, max_height: u16) -> u16 {
        let inner = self.block().inner(Rect::new(0, 0, width, max_height));
        state
            .line_count(inner.width)
            .saturating_add(2)
            .min(usize::from(max_height)) as u16
    }

    fn block(&self) -> Block<'static> {
        let mut block_style = Style::new();
        if let Some(bg) = self.bg_color {
            block_style = block_style.bg(bg);
        }

        Block::default()
            .style(block_style)
            .borders(Borders::LEFT)
            .border_type(BorderType::Thick)
            .padding(Padding::new(2, 2, 1, 1))
    }
}

impl StatefulWidget for Input<'_> {
    type State = InputState;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut InputState) {
        let block = self.block();
        let inner = block.inner(area);

        let content = if state.value.is_empty() {
            Text::from(Line::from(vec![Span::styled(
                self.placeholder,
                Style::new()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::ITALIC),
            )]))
        } else {
            let lines = if self.masked {
                let masked_value = "*".repeat(state.value.chars().count());
                InputState {
                    value: masked_value,
                    cursor: state.cursor,
                    cursor_pos: None,
                }
                .wrapped_lines(inner.width)
            } else {
                state.wrapped_lines(inner.width)
            };
            Text::from(
                lines
                    .into_iter()
                    .map(|line| Line::from(vec![Span::styled(line, Style::new().fg(Color::White))]))
                    .collect::<Vec<_>>(),
            )
        };

        let (_, cursor_y) = state.cursor_position(inner.width);
        let visible_height = inner.height.max(1);
        let scroll_y = cursor_y.saturating_sub(visible_height - 1);
        Paragraph::new(content)
            .block(block)
            .scroll((scroll_y, 0))
            .render(area, buf);

        state.cursor_pos = self.focused.then(|| {
            let (cursor_x, _) = state.cursor_position(inner.width);
            let max_offset = inner.width.saturating_sub(1);
            Position::new(
                inner.x + cursor_x.min(max_offset),
                inner.y + cursor_y.saturating_sub(scroll_y),
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::InputState;

    #[test]
    fn wraps_input_and_keeps_cursor_on_a_full_width_boundary() {
        let state = InputState {
            value: "abcdef".into(),
            cursor: 6,
            cursor_pos: None,
        };

        assert_eq!(
            state.wrapped_lines(3),
            vec!["abc".to_string(), "def".to_string(), String::new()]
        );
        assert_eq!(state.cursor_position(3), (0, 2));
    }
}
