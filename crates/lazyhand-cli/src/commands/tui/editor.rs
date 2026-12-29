use ratatui::text::Line;
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edit {
    Type(char),
    Left,
    Right,
    Start,
    End,
    Backspace,
    Delete,
}

#[derive(Default)]
pub(super) struct Editor {
    text: Zeroizing<String>,
    cursor: usize,
}

impl Editor {
    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn before_cursor(&self) -> &str {
        &self.text[..self.cursor]
    }

    pub fn insert(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.cursor, &text);
        self.cursor += text.len();
    }

    pub fn replace(&mut self, text: &str) {
        self.text.clear();
        self.cursor = 0;
        self.insert(text);
    }

    pub fn edit(&mut self, edit: Edit) {
        let before = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(i, _)| i);
        let after = self.text[self.cursor..].chars().next();
        match edit {
            Edit::Type(c) => self.insert(c.encode_utf8(&mut [0; 4])),
            Edit::Start => self.cursor = 0,
            Edit::End => self.cursor = self.text.len(),
            Edit::Left | Edit::Backspace => {
                if let Some(i) = before {
                    self.cursor = i;
                    if edit == Edit::Backspace {
                        self.text.remove(i);
                    }
                }
            }
            Edit::Right | Edit::Delete => {
                if let Some(c) = after {
                    if edit == Edit::Delete {
                        self.text.remove(self.cursor);
                    } else {
                        self.cursor += c.len_utf8();
                    }
                }
            }
        }
    }

    pub fn display(&self, secret: bool, focused: bool, width: u16) -> String {
        let render = |s: &str| {
            if secret {
                "•".repeat(s.chars().count())
            } else {
                s.replace(['\n', '\r', '\t'], " ")
            }
        };
        let mut left = render(&self.text[..self.cursor]);
        if focused {
            left.push('▏');
        }
        let mut start = left.len();
        for (i, _) in left.char_indices().rev() {
            if Line::from(&left[i..]).width() > usize::from(width) {
                break;
            }
            start = i;
        }
        format!("{}{}", &left[start..], render(&self.text[self.cursor..]))
    }

    pub fn rows(&self, secret: bool, focused: bool) -> Vec<String> {
        let mask = |s: &str| -> String {
            s.chars()
                .map(|c| match c {
                    '\n' => '\n',
                    '\t' if !secret => ' ',
                    _ if secret => '•',
                    c => c,
                })
                .collect()
        };
        let mut text = mask(&self.text[..self.cursor]);
        if focused {
            text.push('▏');
        }
        text.push_str(&mask(&self.text[self.cursor..]));
        text.split('\n').map(str::to_owned).collect()
    }

    pub fn cursor_row(&self) -> usize {
        self.before_cursor().matches('\n').count()
    }
}
