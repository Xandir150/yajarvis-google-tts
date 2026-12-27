//! Text preparation: cleanup and sentence chunking.
//! One chunk is one synthesis request (Google caps a request at
//! 5000 bytes; chunks stay well below that).

/// Remove control characters; keep the text verbatim otherwise.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;
    for c in text.chars() {
        if c.is_control() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        last_space = c == ' ';
        out.push(c);
    }
    out.trim().to_string()
}

/// Split into chunks of at most `max_chars` characters, preferring
/// sentence boundaries, then commas, then spaces.
pub fn chunk(text: &str, max_chars: usize) -> Vec<String> {
    let text = clean(text);
    if text.is_empty() {
        return Vec::new();
    }
    let mut pieces: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        cur.push(c);
        if matches!(c, '.' | '!' | '?' | '…' | '\n')
            && chars.peek().map(|n| n.is_whitespace()).unwrap_or(true)
        {
            pieces.push(cur.trim().to_string());
            cur = String::new();
        }
    }
    if !cur.trim().is_empty() {
        pieces.push(cur.trim().to_string());
    }

    let mut chunks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for piece in pieces {
        for part in split_long(&piece, max_chars) {
            if cur.is_empty() {
                cur = part;
            } else if cur.chars().count() + 1 + part.chars().count() <= max_chars {
                cur.push(' ');
                cur.push_str(&part);
            } else {
                chunks.push(cur);
                cur = part;
            }
        }
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

fn split_long(piece: &str, max_chars: usize) -> Vec<String> {
    if piece.chars().count() <= max_chars {
        return vec![piece.to_string()];
    }
    let mut out = Vec::new();
    let mut rest = piece;
    while rest.chars().count() > max_chars {
        let cut_chars: String = rest.chars().take(max_chars).collect();
        let cut = cut_chars
            .rfind(|c| matches!(c, ',' | ';' | ':' | '—' | ' '))
            .filter(|i| *i > max_chars / 3)
            .map(|i| i + cut_chars[i..].chars().next().unwrap().len_utf8())
            .unwrap_or(cut_chars.len());
        let (head, tail) = rest.split_at(cut);
        if !head.trim().is_empty() {
            out.push(head.trim().to_string());
        }
        rest = tail.trim_start();
    }
    if !rest.is_empty() {
        out.push(rest.to_string());
    }
    out
}

/// Billable characters: Google counts every character of the input
/// string, including spaces and punctuation (per character, not byte).
pub fn billable_chars(chunks: &[String]) -> u64 {
    chunks.iter().map(|c| c.chars().count() as u64).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunking_keeps_sentences() {
        let text = "Первое предложение. Второе предложение! А это третье?";
        assert_eq!(chunk(text, 700), vec![text]);
        let many = chunk(&"Слово ".repeat(400), 100);
        assert!(many.len() > 1);
        assert!(many.iter().all(|c| c.chars().count() <= 100));
        assert!(chunk("   ", 100).is_empty());
    }

    #[test]
    fn billable_counts_spaces() {
        let chunks = chunk("Привет, мир!", 700);
        assert_eq!(billable_chars(&chunks), 12);
    }
}
