//! Game text icon-tag cleaning.
//!
//! Corresponds to `src/shared/text.ts` (`docs/migration-plan.md` §3, `docs/rust-plan.md` §2).
//!
//! Game text puts icon tags in front of item and spell names (`"<IC_WMGC>治疗"`, `"<IC_BAG>眼药"`).
//! The tags name a menu icon, not the thing: model-facing text and the activity log must not
//! carry them, and two names are only the same after the tags are gone (11-10: tool results
//! still said `用了「<IC_WMGC>治疗」` and `买了「<IC_BMGC>冰冻」`).
//!
//! Match only the game's `<IC_...>` markers (`/<IC_[A-Z0-9_]+>/g`). A looser `/<[^>]+>/` would
//! eat a rule condition such as `"self.hp < 50 and self.mp > 3"`.

use serde_json::Value;

/// Removes every `<IC_[A-Z0-9_]+>` icon tag; the rest of the text is left exactly as written.
pub fn clean_icon_tags(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut cursor = 0;

    while let Some(rel) = value[cursor..].find("<IC_") {
        let tag_start = cursor + rel;
        if let Some(tag_end) = icon_tag_end(value.as_bytes(), tag_start) {
            output.push_str(&value[cursor..tag_start]);
            cursor = tag_end;
        } else {
            // Keep the `<` so a following `<IC_...>` inside `<IC_FOO<IC_BAR>` is still matched.
            let next = tag_start + 1;
            output.push_str(&value[cursor..next]);
            cursor = next;
        }
    }

    output.push_str(&value[cursor..]);
    output
}

/// Returns the end byte offset (past `>`) if `bytes[start..]` matches `<IC_[A-Z0-9_]+>`.
fn icon_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut pos = start.checked_add(4)?;
    let name_start = pos;
    while let Some(&byte) = bytes.get(pos) {
        if byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_' {
            pos += 1;
        } else {
            break;
        }
    }
    if pos > name_start && bytes.get(pos) == Some(&b'>') {
        Some(pos + 1)
    } else {
        None
    }
}

/// Matches ECMAScript `String.prototype.trim()` whitespace (WhiteSpace + LineTerminator).
fn is_js_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{0085}') || ch == '\u{FEFF}'
}

/// Returns a menu or bag name with icon tags and surrounding whitespace removed.
pub fn clean_name(value: &str) -> String {
    clean_icon_tags(value)
        .trim_matches(is_js_whitespace)
        .to_string()
}

/// Like [`clean_name`], accepting an untyped JSON [`Value`] and returning `""` for non-strings
/// (mirroring `cleanName(value: unknown)` in `src/shared/text.ts`).
pub fn clean_name_value(value: &Value) -> String {
    value.as_str().map(clean_name).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{clean_icon_tags, clean_name, clean_name_value};

    #[test]
    fn icon_tags_are_removed_from_names_and_sentences_everywhere_they_appear() {
        assert_eq!(
            clean_icon_tags(
                "角色甲 用了「<IC_WMGC>测试治疗术」,又买了「<IC_BMGC>测试冰结术」×1 和「<IC_BAG>测试药」×4"
            ),
            "角色甲 用了「测试治疗术」,又买了「测试冰结术」×1 和「测试药」×4"
        );
        assert_eq!(clean_name("  <IC_ITEM>测试药 "), "测试药");
        assert_eq!(clean_name_value(&json!(null)), "");
        assert_eq!(clean_name_value(&json!(123)), "");
        assert_eq!(clean_name_value(&json!("  <IC_ITEM>测试药 ")), "测试药");
    }

    #[test]
    fn cleaning_icon_tags_does_not_eat_an_ordinary_less_than_comparison() {
        let rule = "self.hp < 50 and self.mp > 3";
        assert_eq!(clean_icon_tags(rule), rule);
    }

    #[test]
    fn malformed_and_adjacent_icon_tags_match_regex_semantics() {
        assert_eq!(clean_icon_tags("<IC_>"), "<IC_>");
        assert_eq!(clean_icon_tags("<IC_lower>"), "<IC_lower>");
        assert_eq!(clean_icon_tags("<IC_UNCLOSED"), "<IC_UNCLOSED");
        assert_eq!(clean_icon_tags("<IC_FOO<IC_BAR>baz"), "<IC_FOObaz");
        assert_eq!(clean_icon_tags("<IC_A_1><IC_2_B>"), "");
        assert_eq!(clean_name("\u{FEFF} <IC_BAG>眼药\u{3000}"), "眼药");
    }
}
