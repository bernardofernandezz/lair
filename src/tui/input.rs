//! Multi-line UTF-8 text composer with prompt history, word motions, visual wrapping, and
//! slash-command / `@file` mention extraction.

use unicode_width::UnicodeWidthChar;

/// Max stored prompt history entries per session.
const MAX_HISTORY: usize = 200;
/// A paste with at least this many lines (or `PASTE_CHARS` characters) shows as one `[Pasted N lines]` token.
const PASTE_LINES: usize = 4;
const PASTE_CHARS: usize = 800;

#[derive(Debug, Default)]
pub struct InputBox {
    text: String,
    /// Byte index into `text`; always on a valid UTF-8 character boundary.
    cursor: usize,
    /// Earlier prompts, each with its `pasted`.
    history: Vec<(String, bool)>,
    /// Index into `history` while navigating previous prompts; `None` means editing the live draft.
    history_idx: Option<usize>,
    /// Draft saved, with its `pasted`, when the user begins navigating up through `history`.
    draft: (String, bool),
    /// Collapsed pastes: `(token in text, pasted content)`, expanded again on submit.
    pastes: Vec<(String, String)>,
    /// The text starts with something pasted, so its first character was not the user asking for a shortcut.
    pasted: bool,
}

/// What the first character of a typed line asks for, instead of a message to the model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shortcut {
    /// `/command`
    Command,
    /// `!command`, run in the shell.
    Shell,
    /// `# note`, added to the project's instructions.
    Note,
}

impl InputBox {
    #[cfg(test)]
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The shortcut the composer holds, if any. Only what was typed counts: a pasted document may well start
    /// with `# Title`, `!` or a `/path`, and it is meant for the model. A pasted line that is just a command
    /// lair has still runs.
    pub fn shortcut(&self) -> Option<Shortcut> {
        let text = self.text.trim();
        let one_line = !text.contains('\n');
        let rest = text.get(1..).unwrap_or_default();
        match text.chars().next()? {
            '/' if !self.pasted || one_line && super::state::is_command(rest) => Some(Shortcut::Command),
            '!' if !self.pasted && !rest.trim().is_empty() => Some(Shortcut::Shell),
            // `#42 is failing` and a Markdown prompt written over several lines are messages too.
            '#' if !self.pasted && one_line && rest.starts_with(char::is_whitespace) => Some(Shortcut::Note),
            _ => None,
        }
    }

    pub fn clear(&mut self) {
        self.pasted = false;
        self.text.clear();
        self.cursor = 0;
        self.history_idx = None;
        self.draft = Default::default();
        self.pastes.clear();
    }

    pub fn set(&mut self, value: impl Into<String>) {
        self.pasted = false;
        self.text = value.into();
        self.cursor = self.text.len();
        self.history_idx = None;
    }

    /// Takes the submitted text, records it in history (deduplicating consecutive repeats), and resets.
    pub fn submit(&mut self) -> String {
        let pasted = std::mem::take(&mut self.pasted);
        let mut out = std::mem::take(&mut self.text);
        for (token, content) in self.pastes.drain(..) {
            out = out.replacen(&token, &content, 1);
        }
        self.cursor = 0;
        self.history_idx = None;
        self.draft = Default::default();
        let trimmed = out.trim();
        if !trimmed.is_empty() && self.history.last().is_none_or(|(last, _)| last != trimmed) {
            self.history.push((trimmed.to_owned(), pasted));
            if self.history.len() > MAX_HISTORY {
                self.history.remove(0);
            }
        }
        out
    }

    pub fn insert_char(&mut self, c: char) {
        self.pasted &= self.cursor > 0;
        self.history_idx = None;
        self.text.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }

    /// Inserts pasted text, normalizing CRLF/CR line endings cleanly.
    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.history_idx = None;
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.cursor, &normalized);
        self.cursor += normalized.len();
    }

    /// Inserts a bracketed paste; a long one goes in as a single `[Pasted N lines]` token.
    pub fn insert_paste(&mut self, s: &str) {
        self.pasted |= self.text[..self.cursor].trim().is_empty() && !s.trim().is_empty();
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        let lines = normalized.trim_end_matches('\n').lines().count();
        if lines < PASTE_LINES && normalized.chars().count() < PASTE_CHARS {
            return self.insert_str(&normalized);
        }
        let base = if lines > 1 {
            format!("[Pasted {lines} lines")
        } else {
            format!("[Pasted {} chars", normalized.chars().count())
        };
        let token = match self.pastes.len() {
            0 => format!("{base}]"),
            n => format!("{base} #{}]", n + 1),
        };
        self.insert_str(&token);
        self.pastes.push((token, normalized));
    }

    pub fn backspace(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.history_idx = None;
        let prev = self.prev_char_boundary(self.cursor);
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
        self.pasted &= !self.text.is_empty();
        true
    }

    pub fn delete(&mut self) -> bool {
        if self.cursor >= self.text.len() {
            return false;
        }
        self.history_idx = None;
        let next = self.next_char_boundary(self.cursor);
        self.text.drain(self.cursor..next);
        self.pasted &= !self.text.is_empty();
        true
    }

    pub fn delete_word_back(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.history_idx = None;
        let target = self.prev_word_boundary(self.cursor);
        self.text.drain(target..self.cursor);
        self.cursor = target;
        self.pasted &= !self.text.is_empty();
        true
    }

    pub fn kill_to_start(&mut self) -> bool {
        let start = self.line_start(self.cursor);
        if start == self.cursor {
            return false;
        }
        self.history_idx = None;
        self.text.drain(start..self.cursor);
        self.cursor = start;
        self.pasted &= !self.text.is_empty();
        true
    }

    pub fn kill_to_end(&mut self) -> bool {
        let end = self.line_end(self.cursor);
        if end == self.cursor {
            return false;
        }
        self.history_idx = None;
        self.text.drain(self.cursor..end);
        self.pasted &= !self.text.is_empty();
        true
    }

    pub fn move_left(&mut self) {
        if self.cursor > 0 {
            self.cursor = self.prev_char_boundary(self.cursor);
        }
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.text.len() {
            self.cursor = self.next_char_boundary(self.cursor);
        }
    }

    pub fn move_word_left(&mut self) {
        self.cursor = self.prev_word_boundary(self.cursor);
    }

    pub fn move_word_right(&mut self) {
        self.cursor = self.next_word_boundary(self.cursor);
    }

    pub fn move_line_start(&mut self) {
        self.cursor = self.line_start(self.cursor);
    }

    pub fn move_line_end(&mut self) {
        self.cursor = self.line_end(self.cursor);
    }

    /// Moves cursor up one logical line; returns `false` when already on the first line.
    pub fn move_up(&mut self) -> bool {
        let cur_start = self.line_start(self.cursor);
        if cur_start == 0 {
            return false;
        }
        let col_chars = self.text[cur_start..self.cursor].chars().count();
        let prev_end = cur_start - 1;
        let prev_start = self.line_start(prev_end);
        self.cursor = byte_at_char(&self.text[prev_start..prev_end], col_chars) + prev_start;
        true
    }

    /// Moves cursor down one logical line; returns `false` when already on the last line.
    pub fn move_down(&mut self) -> bool {
        let cur_end = self.line_end(self.cursor);
        if cur_end >= self.text.len() {
            return false;
        }
        let cur_start = self.line_start(self.cursor);
        let col_chars = self.text[cur_start..self.cursor].chars().count();
        let next_start = cur_end + 1;
        let next_end = self.line_end(next_start);
        self.cursor = byte_at_char(&self.text[next_start..next_end], col_chars) + next_start;
        true
    }

    /// Navigates to an older prompt from history.
    pub fn history_prev(&mut self) -> bool {
        if self.history.is_empty() {
            return false;
        }
        let next_idx = match self.history_idx {
            None => {
                self.draft = (self.text.clone(), self.pasted);
                self.history.len() - 1
            }
            Some(0) => return false,
            Some(i) => i - 1,
        };
        self.history_idx = Some(next_idx);
        (self.text, self.pasted) = self.history[next_idx].clone();
        self.cursor = self.text.len();
        true
    }

    /// Navigates to a newer prompt from history, restoring the live draft past the newest item.
    pub fn history_next(&mut self) -> bool {
        let Some(idx) = self.history_idx else { return false };
        if idx + 1 < self.history.len() {
            let next_idx = idx + 1;
            self.history_idx = Some(next_idx);
            (self.text, self.pasted) = self.history[next_idx].clone();
        } else {
            self.history_idx = None;
            (self.text, self.pasted) = std::mem::take(&mut self.draft);
        }
        self.cursor = self.text.len();
        true
    }

    /// When the composer begins with `/` on a single line and has no spaces yet (or just the command),
    /// returns the query after `/` for live slash-command completion.
    pub fn slash_query(&self) -> Option<&str> {
        if !self.text.starts_with('/') || self.text.contains('\n') || self.shortcut().is_none() {
            return None;
        }
        let rest = &self.text[1..];
        if rest.contains(' ') {
            return None;
        }
        Some(rest)
    }

    /// When the cursor is right after an `@path` mention token, returns `(at_byte_offset, query)`.
    pub fn mention_query(&self) -> Option<(usize, &str)> {
        let before = &self.text[..self.cursor];
        let start = before
            .rfind(|c: char| c.is_whitespace())
            .map_or(0, |i| i + before[i..].chars().next().map_or(0, char::len_utf8));
        let token = &before[start..];
        let query = token.strip_prefix('@')?;
        Some((start, query))
    }

    /// Replaces `start..self.cursor` with `replacement` and moves the cursor to the end of it.
    pub fn replace_before_cursor(&mut self, start: usize, replacement: &str) {
        if start <= self.cursor && self.text.is_char_boundary(start) {
            self.text.replace_range(start..self.cursor, replacement);
            self.cursor = start + replacement.len();
            self.history_idx = None;
        }
    }

    /// Wraps `self.text` into visual display rows of at most `width` columns, returning
    /// `(rows, (cursor_row, cursor_col))` with Unicode display widths accounted for.
    pub fn visual_layout(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        let width = width.max(4);
        let mut rows: Vec<String> = Vec::new();
        let mut cur_row = String::new();
        let mut cur_w = 0usize;
        let mut cursor_pos = None;

        for (byte_idx, ch) in self.text.char_indices() {
            if byte_idx == self.cursor {
                cursor_pos = Some((rows.len(), cur_w));
            }
            if ch == '\n' {
                rows.push(std::mem::take(&mut cur_row));
                cur_w = 0;
                continue;
            }
            let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
            if cur_w + cw > width && !cur_row.is_empty() {
                rows.push(std::mem::take(&mut cur_row));
                cur_w = 0;
                // Re-anchor cursor if it was on the character that just wrapped.
                if byte_idx == self.cursor {
                    cursor_pos = Some((rows.len(), 0));
                }
            }
            cur_row.push(ch);
            cur_w += cw;
        }

        if cursor_pos.is_none() {
            if cur_w >= width && !cur_row.is_empty() {
                rows.push(std::mem::take(&mut cur_row));
                cur_w = 0;
            }
            cursor_pos = Some((rows.len(), cur_w));
        }
        rows.push(cur_row);
        (rows, cursor_pos.unwrap_or((0, 0)))
    }

    fn prev_char_boundary(&self, pos: usize) -> usize {
        self.text[..pos].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn next_char_boundary(&self, pos: usize) -> usize {
        self.text[pos..].chars().next().map_or(self.text.len(), |c| pos + c.len_utf8())
    }

    fn prev_word_boundary(&self, pos: usize) -> usize {
        let mut i = pos;
        while i > 0 {
            let p = self.prev_char_boundary(i);
            let ch = self.text[p..i].chars().next().unwrap();
            if !ch.is_whitespace() {
                break;
            }
            i = p;
        }
        while i > 0 {
            let p = self.prev_char_boundary(i);
            let ch = self.text[p..i].chars().next().unwrap();
            if ch.is_whitespace() {
                break;
            }
            i = p;
        }
        i
    }

    fn next_word_boundary(&self, pos: usize) -> usize {
        let mut i = pos;
        while i < self.text.len() {
            let ch = self.text[i..].chars().next().unwrap();
            if ch.is_whitespace() {
                break;
            }
            i += ch.len_utf8();
        }
        while i < self.text.len() {
            let ch = self.text[i..].chars().next().unwrap();
            if !ch.is_whitespace() {
                break;
            }
            i += ch.len_utf8();
        }
        i
    }

    fn line_start(&self, pos: usize) -> usize {
        self.text[..pos].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self, pos: usize) -> usize {
        self.text[pos..].find('\n').map_or(self.text.len(), |i| pos + i)
    }
}

fn byte_at_char(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map_or(s.len(), |(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_editing_and_word_navigation() {
        let mut input = InputBox::default();
        input.insert_str("olá mundo rápido");
        assert_eq!(input.text(), "olá mundo rápido");

        input.move_word_left();
        input.delete_word_back();
        assert_eq!(input.text(), "olá rápido");

        input.move_line_start();
        input.insert_char('!');
        assert_eq!(input.text(), "!olá rápido");

        input.kill_to_end();
        assert_eq!(input.text(), "!");
    }

    #[test]
    fn multiline_navigation_and_history_round_trip() {
        let mut input = InputBox::default();
        input.insert_str("first prompt");
        assert_eq!(input.submit(), "first prompt");
        input.insert_str("second prompt");
        assert_eq!(input.submit(), "second prompt");

        input.insert_str("draft");
        assert!(input.history_prev());
        assert_eq!(input.text(), "second prompt");
        assert!(input.history_prev());
        assert_eq!(input.text(), "first prompt");
        assert!(!input.history_prev());
        assert!(input.history_next());
        assert_eq!(input.text(), "second prompt");
        assert!(input.history_next());
        assert_eq!(input.text(), "draft");

        input.set("line one\nline two");
        assert!(input.move_up());
        assert!(!input.move_up());
        assert!(input.move_down());
        assert!(!input.move_down());
    }

    #[test]
    fn slash_and_at_mention_queries_extract_accurately() {
        let mut input = InputBox::default();
        input.set("/mod");
        assert_eq!(input.slash_query(), Some("mod"));
        input.set("/model qwen");
        assert_eq!(input.slash_query(), None);

        input.set("review @src/ma");
        let (start, q) = input.mention_query().unwrap();
        assert_eq!(q, "src/ma");
        input.replace_before_cursor(start, "@src/main.rs ");
        assert_eq!(input.text(), "review @src/main.rs ");
        assert_eq!(input.mention_query(), None);
    }

    #[test]
    fn long_pastes_collapse_to_a_token_and_expand_on_submit() {
        let mut input = InputBox::default();
        input.insert_str("see ");
        input.insert_paste("a\nb\nc\nd\ne\n");
        assert_eq!(input.text(), "see [Pasted 5 lines]");
        input.insert_paste("short");
        input.insert_paste(&"x".repeat(900));
        assert_eq!(input.text(), "see [Pasted 5 lines]short[Pasted 900 chars #2]");
        assert_eq!(input.submit(), format!("see a\nb\nc\nd\ne\nshort{}", "x".repeat(900)));
        input.insert_paste("1\n2\n3\n4");
        input.clear();
        input.insert_str("[Pasted 4 lines]");
        assert_eq!(input.submit(), "[Pasted 4 lines]", "a cleared paste is gone");
    }

    #[test]
    fn only_a_typed_line_is_a_shortcut() {
        let shortcut = |typed: &str, pasted: &str| {
            let mut input = InputBox::default();
            typed.chars().for_each(|c| input.insert_char(c));
            if !pasted.is_empty() {
                input.insert_paste(pasted);
            }
            input.shortcut()
        };
        assert_eq!(shortcut("# use pnpm", ""), Some(Shortcut::Note));
        assert_eq!(shortcut("# ", "use pnpm"), Some(Shortcut::Note), "a pasted note after a typed #");
        assert_eq!(shortcut("!ls -la", ""), Some(Shortcut::Shell));
        assert_eq!(shortcut("!", "make\nmake test"), Some(Shortcut::Shell));
        assert_eq!(shortcut("/best ", "fix it\nall of it"), Some(Shortcut::Command));
        assert_eq!(shortcut("", "/model qwen\n"), Some(Shortcut::Command), "a command copied from the docs");
        for (typed, pasted) in [
            ("", "# Login bug\n\nUsers cannot log in.\n\n- step 1\n- step 2\nPlease fix it."),
            ("", "# Title"),
            ("  ", "# Title"),
            ("", "!touch pwned.txt\n1\n2\n3\n4\n5"),
            ("", "/usr/bin/foo: not found"),
            ("", "/help\nis what I typed"),
            ("#42 is failing, fix it", ""),
            ("# Title\n\nA prompt in Markdown", ""),
            ("#", ""),
            ("!", ""),
            ("hello", ""),
            ("", ""),
        ] {
            assert_eq!(shortcut(typed, pasted), None, "{typed:?} + paste {pasted:?}");
        }
        let mut input = InputBox::default();
        input.insert_paste("/est");
        assert_eq!(input.slash_query(), None, "Enter would pick a command that merely contains it");
        // Clearing a paste, or typing in front of it, makes it the user's own line again.
        let mut input = InputBox::default();
        input.insert_paste("x");
        input.backspace();
        input.insert_char('!');
        input.insert_char('w');
        assert_eq!(input.shortcut(), Some(Shortcut::Shell));
    }

    #[test]
    fn a_pasted_prompt_taken_from_history_is_still_no_shortcut() {
        let mut input = InputBox::default();
        input.insert_paste("# Title");
        input.submit();
        "# note".chars().for_each(|c| input.insert_char(c));
        assert!(input.history_prev());
        assert_eq!((input.text(), input.shortcut()), ("# Title", None));
        assert!(input.history_next());
        assert_eq!((input.text(), input.shortcut()), ("# note", Some(Shortcut::Note)));
    }

    #[test]
    fn visual_layout_tracks_wrapped_cursor_coordinates() {
        let mut input = InputBox::default();
        input.set("abcdefghij");
        let (rows, (r, c)) = input.visual_layout(6);
        assert_eq!(rows, vec!["abcdef", "ghij"]);
        assert_eq!((r, c), (1, 4));
    }
}
