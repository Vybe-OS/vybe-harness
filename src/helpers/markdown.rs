use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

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
        self.lines.push(Line::from(std::mem::take(&mut self.spans)));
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

pub(crate) fn render_markdown(markdown: &str, max_width: usize) -> Vec<Line<'static>> {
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
                Tag::Strikethrough => styles.push(style.add_modifier(Modifier::CROSSED_OUT)),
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
                TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link => {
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
            Event::InlineMath(math) | Event::DisplayMath(math) => buffer.push_text(&math, style),
            Event::FootnoteReference(label) => buffer.push_text(&format!("[^{label}]"), style),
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
