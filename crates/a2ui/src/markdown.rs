//! The Markdown a Text component may carry: headings `#` to `#####`,
//! paragraphs, list items, `**bold**`, `*italic*` and `` `code` ``.
//! Anything else stays literal text.

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    /// 1 to 5 for `#` to `#####`, 0 for a paragraph.
    pub heading: u8,
    pub runs: Vec<Run>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

fn heading(line: &str) -> Option<(u8, &str)> {
    let line = line.trim_start();
    let hashes = line.chars().take_while(|&c| c == '#').count();
    let rest = &line[hashes..];
    ((1..=6).contains(&hashes) && (rest.is_empty() || rest.starts_with(' '))).then(|| (hashes.min(5) as u8, rest.trim()))
}

pub(crate) fn parse(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let flush = |paragraph: &mut Vec<&str>, blocks: &mut Vec<Block>| {
        if !paragraph.is_empty() {
            blocks.push(Block { heading: 0, runs: inline(&paragraph.join(" ")) });
            paragraph.clear();
        }
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush(&mut paragraph, &mut blocks);
        } else if let Some((level, title)) = heading(line) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(Block { heading: level, runs: inline(title.trim_end_matches('#').trim_end()) });
        } else if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(Block { heading: 0, runs: inline(&format!("• {}", item.trim())) });
        } else {
            paragraph.push(trimmed);
        }
    }
    flush(&mut paragraph, &mut blocks);
    blocks
}

fn inline(text: &str) -> Vec<Run> {
    let chars: Vec<char> = text.chars().collect();
    let mut runs: Vec<Run> = Vec::new();
    let mut current = String::new();
    let (mut bold, mut italic) = (false, false);
    let push = |runs: &mut Vec<Run>, text: String, bold: bool, italic: bool, code: bool| {
        if text.is_empty() {
            return;
        }
        match runs.last_mut() {
            Some(last) if (last.bold, last.italic, last.code) == (bold, italic, code) => last.text.push_str(&text),
            _ => runs.push(Run { text, bold, italic, code }),
        }
    };
    let find = |from: usize, delimiter: &[char]| (from..chars.len()).find(|&j| chars[j..].starts_with(delimiter));
    let word = |j: usize| chars.get(j).is_some_and(|c| c.is_alphanumeric());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && chars.get(i + 1).is_some_and(|n| n.is_ascii_punctuation()) {
            current.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '`'
            && let Some(end) = find(i + 1, &['`'])
        {
            push(&mut runs, std::mem::take(&mut current), bold, italic, false);
            push(&mut runs, chars[i + 1..end].iter().collect(), bold, italic, true);
            i = end + 1;
            continue;
        }
        if c == '*' || c == '_' {
            let double = chars.get(i + 1) == Some(&c);
            let width = if double { 2 } else { 1 };
            let open = if double { bold } else { italic };
            // Underscores inside words, as in snake_case, are literal.
            let intraword = c == '_' && (if open { word(i + width) } else { i > 0 && word(i - 1) });
            let delimiter = &chars[i..i + width];
            let closes_later = chars.get(i + width).is_some_and(|n| !n.is_whitespace()) && find(i + width + 1, delimiter).is_some();
            if !intraword && (open || closes_later) {
                push(&mut runs, std::mem::take(&mut current), bold, italic, false);
                if double {
                    bold = !bold;
                } else {
                    italic = !italic;
                }
                i += width;
                continue;
            }
        }
        current.push(c);
        i += 1;
    }
    push(&mut runs, current, bold, italic, false);
    runs
}
