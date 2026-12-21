use std::borrow::Cow;

use unicode_bidi::BidiInfo;

fn is_arabic_char(c: char) -> bool {
    matches!(c, '\u{0600}'..='\u{06FF}')
}

fn is_transparent(c: char) -> bool {
    matches!(c, '\u{064B}'..='\u{065F}' | '\u{0670}' | '\u{06D6}'..='\u{06ED}')
}

#[derive(Clone, Copy)]
enum JoinForm {
    NonJoining(char),
    Right([char; 2]), // [isolated, final]
    Dual([char; 4]),  // [isolated, final, initial, medial]
    JoinCausing(char),
    Other,
}

const fn c(cp: u32) -> char {
    char::from_u32(cp).unwrap()
}

fn join_form(ch: char) -> JoinForm {
    match ch {
        '\u{0621}' => JoinForm::NonJoining(c(0xFE80)), // ء
        '\u{0640}' => JoinForm::JoinCausing('\u{0640}'), // ـ

        // Right-joining only
        '\u{0622}' => JoinForm::Right([c(0xFE81), c(0xFE82)]), // آ
        '\u{0623}' => JoinForm::Right([c(0xFE83), c(0xFE84)]), // أ
        '\u{0624}' => JoinForm::Right([c(0xFE85), c(0xFE86)]), // ؤ
        '\u{0625}' => JoinForm::Right([c(0xFE87), c(0xFE88)]), // إ
        '\u{0627}' => JoinForm::Right([c(0xFE8D), c(0xFE8E)]), // ا
        '\u{0629}' => JoinForm::Right([c(0xFE93), c(0xFE94)]), // ة
        '\u{062F}' => JoinForm::Right([c(0xFEA9), c(0xFEAA)]), // د
        '\u{0630}' => JoinForm::Right([c(0xFEAB), c(0xFEAC)]), // ذ
        '\u{0631}' => JoinForm::Right([c(0xFEAD), c(0xFEAE)]), // ر
        '\u{0632}' => JoinForm::Right([c(0xFEAF), c(0xFEB0)]), // ز
        '\u{0648}' => JoinForm::Right([c(0xFEED), c(0xFEEE)]), // و
        '\u{0649}' => JoinForm::Right([c(0xFEEF), c(0xFEF0)]), // ى

        // Dual-joining
        '\u{0626}' => JoinForm::Dual([c(0xFE89), c(0xFE8A), c(0xFE8B), c(0xFE8C)]), // ئ
        '\u{0628}' => JoinForm::Dual([c(0xFE8F), c(0xFE90), c(0xFE91), c(0xFE92)]), // ب
        '\u{062A}' => JoinForm::Dual([c(0xFE95), c(0xFE96), c(0xFE97), c(0xFE98)]), // ت
        '\u{062B}' => JoinForm::Dual([c(0xFE99), c(0xFE9A), c(0xFE9B), c(0xFE9C)]), // ث
        '\u{062C}' => JoinForm::Dual([c(0xFE9D), c(0xFE9E), c(0xFE9F), c(0xFEA0)]), // ج
        '\u{062D}' => JoinForm::Dual([c(0xFEA1), c(0xFEA2), c(0xFEA3), c(0xFEA4)]), // ح
        '\u{062E}' => JoinForm::Dual([c(0xFEA5), c(0xFEA6), c(0xFEA7), c(0xFEA8)]), // خ
        '\u{0633}' => JoinForm::Dual([c(0xFEB1), c(0xFEB2), c(0xFEB3), c(0xFEB4)]), // س
        '\u{0634}' => JoinForm::Dual([c(0xFEB5), c(0xFEB6), c(0xFEB7), c(0xFEB8)]), // ش
        '\u{0635}' => JoinForm::Dual([c(0xFEB9), c(0xFEBA), c(0xFEBB), c(0xFEBC)]), // ص
        '\u{0636}' => JoinForm::Dual([c(0xFEBD), c(0xFEBE), c(0xFEBF), c(0xFEC0)]), // ض
        '\u{0637}' => JoinForm::Dual([c(0xFEC1), c(0xFEC2), c(0xFEC3), c(0xFEC4)]), // ط
        '\u{0638}' => JoinForm::Dual([c(0xFEC5), c(0xFEC6), c(0xFEC7), c(0xFEC8)]), // ظ
        '\u{0639}' => JoinForm::Dual([c(0xFEC9), c(0xFECA), c(0xFECB), c(0xFECC)]), // ع
        '\u{063A}' => JoinForm::Dual([c(0xFECD), c(0xFECE), c(0xFECF), c(0xFED0)]), // غ
        '\u{0641}' => JoinForm::Dual([c(0xFED1), c(0xFED2), c(0xFED3), c(0xFED4)]), // ف
        '\u{0642}' => JoinForm::Dual([c(0xFED5), c(0xFED6), c(0xFED7), c(0xFED8)]), // ق
        '\u{0643}' => JoinForm::Dual([c(0xFED9), c(0xFEDA), c(0xFEDB), c(0xFEDC)]), // ك
        '\u{0644}' => JoinForm::Dual([c(0xFEDD), c(0xFEDE), c(0xFEDF), c(0xFEE0)]), // ل
        '\u{0645}' => JoinForm::Dual([c(0xFEE1), c(0xFEE2), c(0xFEE3), c(0xFEE4)]), // م
        '\u{0646}' => JoinForm::Dual([c(0xFEE5), c(0xFEE6), c(0xFEE7), c(0xFEE8)]), // ن
        '\u{0647}' => JoinForm::Dual([c(0xFEE9), c(0xFEEA), c(0xFEEB), c(0xFEEC)]), // ه
        '\u{064A}' => JoinForm::Dual([c(0xFEF1), c(0xFEF2), c(0xFEF3), c(0xFEF4)]), // ي

        _ => JoinForm::Other,
    }
}

fn lam_alef_ligature(alef: char) -> Option<[char; 2]> {
    match alef {
        '\u{0622}' => Some([c(0xFEF5), c(0xFEF6)]), // لآ
        '\u{0623}' => Some([c(0xFEF7), c(0xFEF8)]), // لأ
        '\u{0625}' => Some([c(0xFEF9), c(0xFEFA)]), // لإ
        '\u{0627}' => Some([c(0xFEFB), c(0xFEFC)]), // لا
        _ => None,
    }
}

fn joins_right(ch: char) -> bool {
    matches!(
        join_form(ch),
        JoinForm::Right(_) | JoinForm::Dual(_) | JoinForm::JoinCausing(_)
    )
}

/// Convert logical Arabic codepoints into connected Arabic Presentation Forms-B glyphs
/// (handling Lam-Alef ligatures and transparent diacritics) for renderers without HarfBuzz.
pub fn shape_arabic(input: &str) -> Cow<'_, str> {
    if !input.chars().any(is_arabic_char) {
        return Cow::Borrowed(input);
    }

    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut prev_joins_left = false;
    let mut i = 0usize;

    while i < chars.len() {
        let ch = chars[i];
        if is_transparent(ch) {
            out.push(ch);
            i += 1;
            continue;
        }

        if ch == '\u{0644}' {
            let mut j = i + 1;
            while j < chars.len() && is_transparent(chars[j]) {
                j += 1;
            }
            if j < chars.len() {
                if let Some([iso, fin]) = lam_alef_ligature(chars[j]) {
                    out.push(if prev_joins_left { fin } else { iso });
                    for &mark in &chars[i + 1..j] {
                        out.push(mark);
                    }
                    prev_joins_left = false;
                    i = j + 1;
                    continue;
                }
            }
        }

        let mut k = i + 1;
        while k < chars.len() && is_transparent(chars[k]) {
            k += 1;
        }
        let next_joins_right = k < chars.len() && joins_right(chars[k]);

        match join_form(ch) {
            JoinForm::Dual([iso, fin, ini, med]) => {
                let shaped = match (prev_joins_left, next_joins_right) {
                    (true, true) => med,
                    (true, false) => fin,
                    (false, true) => ini,
                    (false, false) => iso,
                };
                out.push(shaped);
                prev_joins_left = true;
            }
            JoinForm::Right([iso, fin]) => {
                out.push(if prev_joins_left { fin } else { iso });
                prev_joins_left = false;
            }
            JoinForm::JoinCausing(tatweel) => {
                out.push(tatweel);
                prev_joins_left = true;
            }
            JoinForm::NonJoining(hamza) => {
                out.push(hamza);
                prev_joins_left = false;
            }
            JoinForm::Other => {
                out.push(ch);
                prev_joins_left = false;
            }
        }

        i += 1;
    }

    Cow::Owned(out)
}

fn mirror_char(ch: char) -> char {
    match ch {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        _ => ch,
    }
}

/// Reorder a single wrapped line (`line_start..line_end` bytes in `bidi.text`) into
/// left-to-right visual order using Unicode BiDi runs.
pub fn reorder_visual_line(bidi: &BidiInfo<'_>, line_start: usize, line_end: usize) -> String {
    if line_start >= line_end || line_start >= bidi.text.len() {
        return String::new();
    }
    let Some(para) = bidi
        .paragraphs
        .iter()
        .find(|p| line_start >= p.range.start && line_start < p.range.end)
    else {
        let clamped_end = line_end.min(bidi.text.len());
        return bidi.text[line_start..clamped_end].to_string();
    };
    let end = line_end.min(para.range.end);
    if line_start >= end {
        return String::new();
    }
    let (levels, runs) = bidi.visual_runs(para, line_start..end);
    let mut out = String::with_capacity(end - line_start);
    for run in runs {
        let run_text = &bidi.text[run.clone()];
        if levels[run.start].is_rtl() {
            for ch in run_text.chars().rev() {
                out.push(mirror_char(ch));
            }
        } else {
            out.push_str(run_text);
        }
    }
    out
}

/// Keep only the trailing `max_chars` characters, snapping forward to the next word boundary
/// so rolling captions never begin mid-word.
pub fn trim_to_recent_words(text: &str, max_chars: usize) -> &str {
    let total = text.chars().count();
    if total <= max_chars || max_chars == 0 {
        return text;
    }
    let drop_chars = total - max_chars;
    let Some((start_byte, _)) = text.char_indices().nth(drop_chars) else {
        return text;
    };
    let tail = &text[start_byte..];
    if let Some((ws_idx, ws_ch)) = tail
        .char_indices()
        .take(40)
        .find(|(_, ch)| ch.is_whitespace())
    {
        let after_ws = tail[ws_idx + ws_ch.len_utf8()..].trim_start();
        if !after_ws.is_empty() {
            return after_ws;
        }
    }
    tail.trim_start()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_and_chinese_pass_through_unchanged() {
        assert!(matches!(
            shape_arabic("Hello world! 你好世界 123"),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn shapes_arabic_words_and_lam_alef_ligatures() {
        assert_eq!(
            shape_arabic("بالعربي").as_ref(),
            "\u{FE91}\u{FE8E}\u{FEDF}\u{FECC}\u{FEAE}\u{FE91}\u{FEF2}"
        );
        assert_eq!(shape_arabic("ولا").as_ref(), "\u{FEED}\u{FEFB}");
        assert_eq!(
            shape_arabic("بلاد").as_ref(),
            "\u{FE91}\u{FEFC}\u{FEA9}"
        );
        assert_eq!(
            shape_arabic("الأم").as_ref(),
            "\u{FE8D}\u{FEF7}\u{FEE1}"
        );
    }

    #[test]
    fn reorders_arabic_rtl_and_keeps_embedded_english_and_digits_ltr() {
        let shaped = shape_arabic("مرحبا Hello 2026 عالم");
        let bidi = BidiInfo::new(shaped.as_ref(), None);
        let visual = reorder_visual_line(&bidi, 0, shaped.len());
        let expected_hello_pos = visual.find("Hello 2026").expect("English + digits stay LTR");
        let aalam_visual: String = shape_arabic("عالم").chars().rev().collect();
        let marhaba_visual: String = shape_arabic("مرحبا").chars().rev().collect();
        let aalam_pos = visual.find(&aalam_visual).expect("عالم reversed visually");
        let marhaba_pos = visual
            .find(&marhaba_visual)
            .expect("مرحبا reversed visually");
        assert!(
            aalam_pos < expected_hello_pos && expected_hello_pos < marhaba_pos,
            "visual order should be [عالم] Hello 2026 [مرحبا], got: {visual}"
        );

        let sentence = shape_arabic("الحين حجرب أحكي بالعربي ولا أشوف تغير");
        let bidi2 = BidiInfo::new(sentence.as_ref(), None);
        let visual2 = reorder_visual_line(&bidi2, 0, sentence.len());
        let last_word_visual: String = shape_arabic("تغير").chars().rev().collect();
        let first_word_visual: String = shape_arabic("الحين").chars().rev().collect();
        assert!(visual2.starts_with(&last_word_visual));
        assert!(visual2.ends_with(&first_word_visual));
    }

    #[test]
    fn trims_long_text_at_word_boundary() {
        let words: Vec<String> = (1..=60).map(|i| format!("word{i}")).collect();
        let long_text = words.join(" ");
        let trimmed = trim_to_recent_words(&long_text, 40);
        assert!(trimmed.chars().count() <= 40);
        assert!(trimmed.ends_with("word60"));
        assert!(!trimmed.starts_with(|ch: char| ch.is_whitespace()));
        // Must begin cleanly at a full word ("wordNN") rather than sliced mid-word.
        assert!(trimmed.starts_with("word"));
    }
}
