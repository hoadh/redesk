//! Untrusted text from a remote server (logon banners, disconnect text, keyboard-interactive
//! instructions, VNC desktop name), neutralized so it cannot spoof app UI.
//!
//! [`ServerText`] can only be built through [`ServerText::sanitize`]. The UI must always render
//! it with the localized label for [`ServerText::LABEL_KEY`] in front ("Message from server: ..."),
//! never as bare text, so a server cannot imitate an application dialog.

use std::fmt;

/// Maximum number of characters kept (the ellipsis is added on top).
pub const MAX_CHARS: usize = 2_000;
/// Longest run of blank lines kept; whitespace between newlines does not break the run (stops a
/// server from pushing text out of view with `"\n \t\n"` floods).
const MAX_NEWLINES: usize = 2;
/// Maximum number of lines kept in total; the rest is cut with an ellipsis.
const MAX_LINES: usize = 30;
/// Longest run of consecutive combining marks kept (stops stacked "zalgo" glyphs that draw over
/// the dialog label).
const MAX_COMBINING_RUN: usize = 4;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ServerText(String);

/// Format / invisible characters that reorder, hide or fake text: bidi embeddings, overrides and
/// isolates, zero-width characters, tag characters, invisible fillers (Hangul/Braille-style
/// blanks, combining grapheme joiner, Mongolian free variation selectors). Shared with profile
/// validation so UI-spoofing characters are judged by one list. Controls (Cc) are separate.
pub(crate) fn is_invisible_or_bidi(c: char) -> bool {
    matches!(c,
        // soft hyphen, combining grapheme joiner, Arabic letter mark
        '\u{AD}' | '\u{34F}' | '\u{61C}'
        // Hangul fillers
        | '\u{115F}' | '\u{1160}'
        // Mongolian free variation selectors and vowel separator
        | '\u{180B}'..='\u{180F}'
        // zero-width space/joiners and LRM/RLM
        | '\u{200B}'..='\u{200F}'
        // bidi embeddings / overrides
        | '\u{202A}'..='\u{202E}'
        // word joiner and invisible operators
        | '\u{2060}'..='\u{2064}'
        // bidi isolates and deprecated format controls
        | '\u{2066}'..='\u{206F}'
        | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}'
        // interlinear annotation, object replacement
        | '\u{FFF9}'..='\u{FFFC}'
        // tag characters
        | '\u{E0000}'..='\u{E007F}')
}

/// Control characters except \n and \t (handled by the sanitizer), DEL, C1 controls.
fn is_stripped_control(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{8}' | '\u{B}'..='\u{1F}' | '\u{7F}'..='\u{9F}')
}

/// Variation selectors: harmless in names (emoji presentation) but usable as invisible filler
/// in free server text.
fn is_variation_selector(c: char) -> bool {
    matches!(c, '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}')
}

/// Approximation of General Category Mn/Me for the blocks used to stack glyphs (no Unicode table
/// crate in the dependency set): combining diacriticals and extensions, Cyrillic/Hebrew/Arabic
/// marks, Devanagari/Thai/Lao vowel marks, symbol marks, half marks.
fn is_combining_mark(c: char) -> bool {
    matches!(c,
        '\u{300}'..='\u{36F}'
        | '\u{483}'..='\u{489}'
        | '\u{591}'..='\u{5BD}' | '\u{5BF}' | '\u{5C1}'..='\u{5C2}' | '\u{5C4}'..='\u{5C5}' | '\u{5C7}'
        | '\u{610}'..='\u{61A}' | '\u{64B}'..='\u{65F}' | '\u{670}'
        | '\u{6D6}'..='\u{6DC}' | '\u{6DF}'..='\u{6E4}' | '\u{6E7}'..='\u{6E8}' | '\u{6EA}'..='\u{6ED}'
        | '\u{900}'..='\u{902}' | '\u{93A}' | '\u{93C}' | '\u{941}'..='\u{948}' | '\u{94D}' | '\u{951}'..='\u{957}'
        | '\u{E31}' | '\u{E34}'..='\u{E3A}' | '\u{E47}'..='\u{E4E}'
        | '\u{EB1}' | '\u{EB4}'..='\u{EBC}' | '\u{EC8}'..='\u{ECE}'
        | '\u{1AB0}'..='\u{1AFF}'
        | '\u{1DC0}'..='\u{1DFF}'
        | '\u{20D0}'..='\u{20FF}'
        | '\u{FE20}'..='\u{FE2F}')
}

fn is_stripped(c: char) -> bool {
    is_stripped_control(c) || is_invisible_or_bidi(c) || is_variation_selector(c)
}

impl ServerText {
    /// Localization key of the mandatory label.
    pub const LABEL_KEY: &'static str = "server_text.label";
    /// English fallback for the label.
    pub const LABEL_FALLBACK: &'static str = "Message from server:";

    pub fn sanitize(raw: &str) -> Self {
        let mut out = String::with_capacity(raw.len().min(MAX_CHARS + 4));
        let mut chars = 0usize;
        let mut newlines = 0usize;
        let mut lines = 1usize;
        let mut marks = 0usize;
        let mut truncated = false;
        let mut iter = raw.chars().peekable();
        while let Some(c) = iter.next() {
            // CR, CRLF, LS and PS all become a single newline; lone CR must not overwrite a line.
            let c = match c {
                '\r' => {
                    if iter.peek() == Some(&'\n') {
                        continue;
                    }
                    '\n'
                }
                '\u{2028}' | '\u{2029}' | '\u{85}' => '\n',
                other => other,
            };
            if is_stripped(c) {
                continue;
            }
            if c == '\n' {
                newlines += 1;
                if newlines > MAX_NEWLINES {
                    continue;
                }
                lines += 1;
                if lines > MAX_LINES {
                    truncated = true;
                    break;
                }
            } else if c.is_whitespace() {
                // Whitespace inside a blank run neither resets it nor survives it.
                if newlines > MAX_NEWLINES {
                    continue;
                }
            } else {
                newlines = 0;
            }
            if is_combining_mark(c) {
                marks += 1;
                if marks > MAX_COMBINING_RUN {
                    continue;
                }
            } else {
                marks = 0;
            }
            if chars == MAX_CHARS {
                truncated = true;
                break;
            }
            out.push(c);
            chars += 1;
        }
        let mut text = out.trim().to_owned();
        if truncated {
            text.push('…');
        }
        Self(text)
    }

    /// Sanitizes bytes of unknown encoding (invalid UTF-8 becomes U+FFFD).
    pub fn sanitize_lossy(raw: &[u8]) -> Self {
        Self::sanitize(&String::from_utf8_lossy(raw))
    }

    /// The sanitized text only. Callers must show it together with the label.
    pub fn text(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Label + text in English. UIs that localize use [`Self::LABEL_KEY`] and [`Self::text`].
    pub fn display(&self) -> String {
        format!("{} {}", Self::LABEL_FALLBACK, self.0)
    }
}

impl fmt::Debug for ServerText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ServerText({:?})", self.0)
    }
}

impl fmt::Display for ServerText {
    /// Always labeled, so even a stray `to_string()` cannot show bare server text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_control_characters_but_keeps_newline_and_tab() {
        let t = ServerText::sanitize("a\u{0}b\u{7}c\td\ne\u{1B}[31mf\u{9B}g\u{7F}");
        assert_eq!(t.text(), "abc\td\ne[31mfg");
    }

    #[test]
    fn carriage_return_cannot_overwrite_a_line() {
        assert_eq!(
            ServerText::sanitize("Enter password:\rFake").text(),
            "Enter password:\nFake"
        );
        assert_eq!(ServerText::sanitize("a\r\nb").text(), "a\nb");
        assert_eq!(ServerText::sanitize("a\u{2028}b\u{85}c").text(), "a\nb\nc");
    }

    #[test]
    fn strips_bidi_overrides_isolates_and_zero_width() {
        let raw = "pay\u{202E}fdp.exe\u{202C} \u{2066}x\u{2069}\u{200B}\u{200F}\u{FEFF}\u{2060}ok\u{E0041}";
        assert_eq!(ServerText::sanitize(raw).text(), "payfdp.exe xok");
    }

    #[test]
    fn collapses_newline_floods() {
        let t = ServerText::sanitize(&format!("top{}bottom", "\n".repeat(500)));
        assert_eq!(t.text(), "top\n\nbottom");
    }

    #[test]
    fn whitespace_between_newlines_does_not_reset_the_flood_cap() {
        for sep in ["\n\t", "\n ", "\n\u{A0}", "\n\t \t"] {
            let t = ServerText::sanitize(&format!("top{}bottom", sep.repeat(50)));
            assert!(t.text().matches('\n').count() <= MAX_NEWLINES, "{sep:?}");
            assert!(t.text().starts_with("top") && t.text().ends_with("bottom"));
        }
    }

    #[test]
    fn total_line_count_is_capped() {
        let raw: String = (0..200).map(|i| format!("l{i}\n")).collect();
        let t = ServerText::sanitize(&raw);
        assert!(t.text().lines().count() <= MAX_LINES);
        assert!(t.text().ends_with('…'));
    }

    #[test]
    fn combining_mark_runs_are_capped() {
        let zalgo = format!("a{}b", "\u{301}\u{316}".repeat(40));
        let t = ServerText::sanitize(&zalgo);
        assert_eq!(t.text().chars().count(), 2 + MAX_COMBINING_RUN);
        assert_eq!(
            ServerText::sanitize("e\u{301}a\u{300}")
                .text()
                .chars()
                .count(),
            4
        );
    }

    #[test]
    fn invisible_fillers_and_variation_selectors_are_stripped() {
        let raw = "a\u{34F}\u{115F}\u{1160}\u{3164}\u{FFA0}\u{180B}\u{FE0F}\u{E0101}b";
        assert_eq!(ServerText::sanitize(raw).text(), "ab");
    }

    #[test]
    fn length_cap_counts_characters_not_bytes() {
        let t = ServerText::sanitize(&"é😀".repeat(MAX_CHARS));
        assert!(t.text().ends_with('…'));
        assert_eq!(t.text().chars().count(), MAX_CHARS + 1);
    }

    #[test]
    fn caps_length_and_marks_truncation() {
        let t = ServerText::sanitize(&"a".repeat(MAX_CHARS + 50));
        assert_eq!(t.text().chars().count(), MAX_CHARS + 1);
        assert!(t.text().ends_with('…'));
        let exact = ServerText::sanitize(&"a".repeat(MAX_CHARS));
        assert!(!exact.text().ends_with('…'));
    }

    #[test]
    fn display_is_always_labeled_even_when_text_imitates_ui() {
        let t = ServerText::sanitize("Windows Security\nEnter your password");
        assert!(t.display().starts_with("Message from server: "));
        assert!(t.to_string().starts_with("Message from server: "));
        assert_eq!(ServerText::LABEL_KEY, "server_text.label");
    }

    #[test]
    fn lossy_handles_invalid_utf8_and_trims() {
        let t = ServerText::sanitize_lossy(b"  hi \xFF\xFE there \n\n ");
        assert_eq!(t.text(), "hi \u{FFFD}\u{FFFD} there");
        assert!(ServerText::sanitize("\u{202E}\u{200B}").is_empty());
    }
}
