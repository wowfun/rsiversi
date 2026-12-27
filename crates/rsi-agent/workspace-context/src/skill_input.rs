//! Pure skill-reference syntax shared by invocation and editor completion.
use pulldown_cmark::{Event, LinkType, Parser, Tag, TagEnd};
use std::ops::Range;

/// A skill or agent token in prose. An empty name is useful during completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillToken<'a> {
    /// Original UTF-8 byte range, including the sigil.
    pub range: Range<usize>,
    /// Exact name, without the sigil.
    pub name: &'a str,
}

pub(super) fn name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
}

/// Borrows prose tokens without loading skills or granting invocation authority.
/// Code, escaped sigils, HTML and link destinations are excluded.
pub fn dollar_tokens(text: &str) -> impl Iterator<Item = SkillToken<'_>> {
    prose_tokens(text, '$')
}

/// Agent mentions in prose; quoted and hex file locators are excluded.
pub fn at_tokens(text: &str) -> impl Iterator<Item = SkillToken<'_>> {
    prose_tokens(text, '@')
        .filter(|token| {
            !text[..token.range.start]
                .rsplit(char::is_whitespace)
                .next()
                .unwrap_or_default()
                .contains("://")
        })
        .filter(|token| match text.as_bytes().get(token.range.end) {
            Some(b'/') => false,
            Some(b':') => {
                token.name != "path_hex"
                    && text[token.range.end + 1..]
                        .chars()
                        .next()
                        .is_none_or(char::is_whitespace)
            }
            _ => true,
        })
}

/// A possible reference prefix at the cursor. Only the full parser admits a match.
pub fn completion_sigil(text: &str, cursor: usize) -> Option<char> {
    let byte = text
        .get(..cursor)?
        .bytes()
        .rev()
        .take(super::MAX_SKILL_NAME + 1)
        .find(|byte| !name_byte(*byte))?;
    matches!(byte, b'$' | b'@').then_some(char::from(byte))
}

/// Returns the eligible skill or agent token containing the cursor, including its suffix.
pub fn completion_token_at(text: &str, cursor: usize) -> Option<SkillToken<'_>> {
    let contains = |token: &SkillToken<'_>| token.range.start < cursor && cursor <= token.range.end;
    match completion_sigil(text, cursor)? {
        '$' => dollar_tokens(text).find(contains),
        _ => at_tokens(text).find(contains),
    }
}

fn prose_tokens(text: &str, sigil: char) -> impl Iterator<Item = SkillToken<'_>> {
    let mut code = false;
    let mut auto_link = false;
    Parser::new(text)
        .into_offset_iter()
        .filter_map(move |(event, range)| {
            match event {
                Event::Start(Tag::CodeBlock(_)) => code = true,
                Event::End(TagEnd::CodeBlock) => code = false,
                Event::Start(Tag::Link {
                    link_type: LinkType::Autolink | LinkType::Email,
                    ..
                }) => auto_link = true,
                Event::End(TagEnd::Link) => auto_link = false,
                Event::Text(_) if !code && !auto_link => return Some(range),
                _ => {}
            }
            None
        })
        .flat_map(move |range| {
            text[range.clone()]
                .match_indices(sigil)
                .filter_map(move |(offset, _)| {
                    let start = range.start + offset;
                    let bytes = text.as_bytes();
                    let escapes = bytes[..start]
                        .iter()
                        .rev()
                        .take_while(|b| **b == b'\\')
                        .count();
                    if escapes % 2 == 1
                        || start > 0
                            && (name_byte(bytes[start - 1]) || bytes[start - 1] == sigil as u8)
                    {
                        return None;
                    }
                    let end = start
                        + 1
                        + bytes[start + 1..]
                            .iter()
                            .take_while(|b| name_byte(**b))
                            .count();
                    let name = &text[start + 1..end];
                    (name.is_empty() || super::valid_skill_name(name)).then_some(SkillToken {
                        range: start..end,
                        name,
                    })
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prose_only_with_exact_original_ranges() {
        let input = "请用 $review 和 **$build** [$link](https://host/$hidden) ` $inline ` \\$escaped\n```sh\n$fenced\n```\n    $indented\n\n$last";
        let tokens: Vec<_> = dollar_tokens(input).collect();
        assert_eq!(
            tokens.iter().map(|t| t.name).collect::<Vec<_>>(),
            ["review", "build", "link", "last"]
        );
        for token in tokens {
            assert_eq!(&input[token.range], format!("${}", token.name));
        }
    }

    #[test]
    fn cursor_lookup_matches_prose_streams_at_all_byte_offsets() {
        let text = format!(
            "中文 $a-b @a.b @path_hex:abcdef `@$bad` \\$esc [@helper](https://host/@url) @a/b \n\
            @@team @ $ ${} @{} @last: ",
            "x".repeat(super::super::MAX_SKILL_NAME),
            "a".repeat(super::super::MAX_SKILL_NAME + 1),
        );
        let tokens: Vec<_> = dollar_tokens(&text).chain(at_tokens(&text)).collect();
        for cursor in 0..=text.len() + 1 {
            let expected = tokens
                .iter()
                .find(|token| token.range.start < cursor && cursor <= token.range.end);
            assert_eq!(
                completion_token_at(&text, cursor).as_ref(),
                expected,
                "cursor {cursor}"
            );
        }
    }

    #[test]
    fn completion_keeps_suffix_and_rejects_code_and_escapes() {
        assert_eq!(
            completion_token_at("中文 $review end", 10).unwrap().range,
            7..14
        );
        assert_eq!(completion_token_at("text $", 6).unwrap().name, "");
        assert!(completion_token_at("`$review`", 5).is_none());
        assert!(completion_token_at("\\$review", 5).is_none());
        assert!(completion_token_at("$$review", 5).is_none());
        assert!(completion_token_at("${review}", 5).is_none());
    }
}

#[cfg(test)]
mod agent_tests {
    #[test]
    fn colon_terminates_a_prose_mention_without_admitting_file_locators() {
        let input = "@review: please check\n@second:\n@third:　中文 @path_hex: abcd @path_hex:abcd @a/b @scheme:value @last:";
        let names: Vec<_> = super::at_tokens(input).map(|token| token.name).collect();
        assert_eq!(names, ["review", "second", "third", "last"]);
        assert_eq!(
            super::completion_token_at("@review: please", 7)
                .unwrap()
                .name,
            "review"
        );
        assert!(super::completion_token_at("界 @review", 1).is_none());
    }

    #[test]
    fn mentions_exclude_code_escape_email_and_file_locators() {
        let input = "@review @\"file.rs\" @path_hex:abcd mail@host.com `@code` \\@escaped [@helper](https://host/@url)\n```\n@fenced\n```";
        let names: Vec<_> = super::at_tokens(input)
            .filter(|token| !token.name.is_empty())
            .map(|token| token.name)
            .collect();
        assert_eq!(names, ["review", "helper"]);
    }

    #[test]
    fn bare_url_handles_are_not_agent_mentions_but_dotted_role_names_are() {
        let text =
            "see https://host/@alice and (https://host/@bob). Ask @example.com: please review";
        let names: Vec<_> = super::at_tokens(text).map(|token| token.name).collect();
        assert_eq!(names, ["example.com"]);
    }
}
