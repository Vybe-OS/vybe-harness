pub(crate) fn wrap_text(text: &str, max_width: usize) -> Vec<String> {
    let max_width = max_width.max(1);
    let mut lines = Vec::new();
    for raw_line in text.split('\n') {
        let mut current = String::new();
        for word in raw_line.split_whitespace() {
            let word_chars: Vec<char> = word.chars().collect();
            if !current.is_empty() && current.chars().count() + 1 + word_chars.len() <= max_width {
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
