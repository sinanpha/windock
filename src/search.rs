//! Settings search: Vietnamese diacritic-insensitive matching and a tiny single-line text
//! editor for the title-bar search box (pure, unit-tested; the window feeds it keys).

/// Vietnamese letters with diacritics, grouped by their base letter.
const VN_GROUPS: [(char, &str); 7] = [
    ('a', "àáảãạăằắẳẵặâầấẩẫậ"),
    ('e', "èéẻẽẹêềếểễệ"),
    ('i', "ìíỉĩị"),
    ('o', "òóỏõọôồốổỗộơờớởỡợ"),
    ('u', "ùúủũụưừứửữự"),
    ('y', "ỳýỷỹỵ"),
    ('d', "đ"),
];

/// Lowercase and strip Vietnamese diacritics ("Màn hình Đang" → "man hinh dang").
pub fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| VN_GROUPS.iter().find(|(_, set)| set.contains(c)).map(|(base, _)| *base).unwrap_or(c))
        .collect()
}

/// Every whitespace-separated word of `query` occurs in `haystack`, ignoring case and
/// diacritics. An empty query matches nothing.
pub fn matches(query: &str, haystack: &str) -> bool {
    let hay = fold(haystack);
    let words: Vec<String> = fold(query).split_whitespace().map(str::to_string).collect();
    !words.is_empty() && words.iter().all(|w| hay.contains(w.as_str()))
}

/// Single-line text with a caret (char index).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EditState {
    pub text: String,
    pub caret: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EditKey {
    Char(char),
    Backspace,
    Delete,
    Home,
    End,
    Left,
    Right,
    /// Delete the word before the caret.
    CtrlBackspace,
    /// Ctrl+A then typing: the character replaces everything.
    SelectAllThenChar(char),
}

impl EditState {
    fn byte_at(&self, char_idx: usize) -> usize {
        self.text.char_indices().nth(char_idx).map(|(b, _)| b).unwrap_or(self.text.len())
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }

    pub fn apply(&mut self, k: EditKey) {
        self.caret = self.caret.min(self.len());
        match k {
            EditKey::Char(c) => {
                let b = self.byte_at(self.caret);
                self.text.insert(b, c);
                self.caret += 1;
            }
            EditKey::Backspace => {
                if self.caret > 0 {
                    let b = self.byte_at(self.caret - 1);
                    self.text.remove(b);
                    self.caret -= 1;
                }
            }
            EditKey::Delete => {
                if self.caret < self.len() {
                    let b = self.byte_at(self.caret);
                    self.text.remove(b);
                }
            }
            EditKey::Home => self.caret = 0,
            EditKey::End => self.caret = self.len(),
            EditKey::Left => self.caret = self.caret.saturating_sub(1),
            EditKey::Right => self.caret = (self.caret + 1).min(self.len()),
            EditKey::CtrlBackspace => {
                let chars: Vec<char> = self.text.chars().collect();
                let mut start = self.caret;
                while start > 0 && chars[start - 1].is_whitespace() {
                    start -= 1;
                }
                while start > 0 && !chars[start - 1].is_whitespace() {
                    start -= 1;
                }
                let (a, b) = (self.byte_at(start), self.byte_at(self.caret));
                self.text.replace_range(a..b, "");
                self.caret = start;
            }
            EditKey::SelectAllThenChar(c) => {
                self.text = c.to_string();
                self.caret = 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diacritic_insensitive_matching() {
        assert_eq!(fold("Màn hình Đang"), "man hinh dang");
        assert!(matches("man hinh", "Màn hình đang kết nối"));
        assert!(matches("PHONG to", "Phóng to khi rê chuột"));
        assert!(!matches("thung rac", "Nút Start"));
    }

    #[test]
    fn unikey_backspace_then_char_sequence() {
        let mut e = EditState { text: String::new(), caret: 0 };
        for k in [EditKey::Char('m'), EditKey::Char('a'), EditKey::Backspace, EditKey::Char('à'), EditKey::Char('n')] {
            e.apply(k);
        }
        assert_eq!((e.text.as_str(), e.caret), ("màn", 3));
        e.apply(EditKey::CtrlBackspace);
        assert_eq!(e.text, "");
    }
}
