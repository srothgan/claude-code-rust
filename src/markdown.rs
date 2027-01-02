// SPDX-License-Identifier: Apache-2.0

//! Markdown source dialect shared by rendering and streaming boundaries.

use pulldown_cmark::{BrokenLink, BrokenLinkCallback, CowStr, Event, Options, Parser, Tag};
use std::collections::HashMap;
use std::ops::Range;

/// Match the dialect used by tui-markdown for blocks it renders.
fn options() -> Options {
    Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_HEADING_ATTRIBUTES
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_SUPERSCRIPT
        | Options::ENABLE_SUBSCRIPT
        | Options::ENABLE_MATH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_DEFINITION_LIST
        | Options::ENABLE_GFM
}

pub(crate) fn parser(source: &str) -> Parser<'_> {
    Parser::new_ext(source, options())
}

/// Parses `source`, resolving reference links against definitions written outside it.
///
/// The callback runs only for references `source` cannot resolve by itself, so a definition
/// repeated inside `source` still wins.
pub(crate) fn parser_with_definitions<'a>(
    source: &'a str,
    definitions: &'a LinkDefinitions,
) -> Parser<'a, impl BrokenLinkCallback<'a> + 'a> {
    Parser::new_with_broken_link_callback(
        source,
        options(),
        Some(move |link: BrokenLink<'a>| -> Option<(CowStr<'a>, CowStr<'a>)> {
            definitions.resolve(link.reference.as_ref())
        }),
    )
}

/// Link reference definitions of a whole message.
///
/// Rendering parses one block at a time, so this is the only place a block can learn about
/// `[label]: url` lines written in another block of the same message. Definitions are derived
/// from the message's text blocks. Nothing else may write them.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LinkDefinitions {
    entries: HashMap<String, LinkDefinition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LinkDefinition {
    url: String,
    title: String,
}

impl LinkDefinitions {
    /// Adds the definitions of `source`, reporting whether that changed the set.
    ///
    /// `CommonMark` keeps the first definition of a label, so a label already present is not
    /// replaced, and a line inside a code block is not a definition at all.
    pub fn merge_from(&mut self, source: &str) -> bool {
        // A label is followed immediately by a colon, so source without `]:` holds no definition
        // and needs no parse.
        if !source.contains("]:") {
            return false;
        }
        // Definitions are collected when the parser is built, before any event is produced.
        let parser = parser(source);
        let mut added = false;
        for (label, definition) in parser.reference_definitions().iter() {
            let label = normalize_label(label);
            if label.is_empty() {
                continue;
            }
            self.entries.entry(label).or_insert_with(|| {
                added = true;
                LinkDefinition {
                    url: definition.dest.to_string(),
                    title: definition.title.as_deref().unwrap_or_default().to_owned(),
                }
            });
        }
        added
    }

    fn resolve<'a>(&self, reference: &str) -> Option<(CowStr<'a>, CowStr<'a>)> {
        let definition = self.entries.get(&normalize_label(reference))?;
        Some((
            CowStr::Boxed(definition.url.clone().into_boxed_str()),
            CowStr::Boxed(definition.title.clone().into_boxed_str()),
        ))
    }
}

/// Matches labels the way `CommonMark` does: outer whitespace dropped, inner whitespace collapsed,
/// case folded. `to_lowercase` stands in for the full case folding `pulldown_cmark` applies.
fn normalize_label(label: &str) -> String {
    let mut normalized = String::with_capacity(label.len());
    let mut pending_space = false;
    for character in label.trim().chars() {
        if character.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !normalized.is_empty() {
            normalized.push(' ');
        }
        pending_space = false;
        normalized.extend(character.to_lowercase());
    }
    normalized
}

/// Tables and code blocks must stay whole when streaming text is cached.
pub(crate) fn table_and_code_ranges(source: &str) -> Vec<Range<usize>> {
    parser(source)
        .into_offset_iter()
        .filter_map(|(event, range)| {
            matches!(event, Event::Start(Tag::Table(_) | Tag::CodeBlock(_))).then_some(range)
        })
        .collect()
}

/// A render handoff must retain blocks and unfinished inline syntax that cross it.
pub(crate) fn context_crosses_boundary(
    source: &str,
    current_end: usize,
    next_start: usize,
    mut cancelled: impl FnMut() -> bool,
) -> bool {
    parser(source).into_offset_iter().take_while(|_| !cancelled()).any(|(event, range)| {
        if range.start >= current_end || range.end <= next_start {
            return false;
        }
        match event {
            Event::Start(Tag::List(_) | Tag::Table(_) | Tag::CodeBlock(_)) => true,
            Event::Start(Tag::Paragraph) => {
                has_open_inline_delimiter(&source[range.start..current_end])
            }
            _ => false,
        }
    })
}

// A partial emphasis/code delimiter is still literal text to the parser until it
// closes. Inspect only its parsed paragraph, never literal table or code content.
fn has_open_inline_delimiter(text: &str) -> bool {
    let mut in_code = false;
    let mut strong_asterisk_open = false;
    let mut strong_underscore_open = false;
    let mut chars = text.char_indices().peekable();

    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            let _ = chars.next();
            continue;
        }
        if ch == '`' {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        let rest = &text[idx..];
        if rest.starts_with("**") {
            strong_asterisk_open = !strong_asterisk_open;
            let _ = chars.next();
        } else if rest.starts_with("__") {
            strong_underscore_open = !strong_underscore_open;
            let _ = chars.next();
        }
    }
    in_code || strong_asterisk_open || strong_underscore_open
}

#[cfg(test)]
mod tests {
    use super::LinkDefinitions;

    /// Renders `source` through the same node walk the chat uses, with `definitions` supplied.
    fn destinations(source: &str, definitions: &LinkDefinitions) -> Vec<String> {
        super::parser_with_definitions(source, definitions)
            .filter_map(|event| match event {
                super::Event::Start(super::Tag::Link { dest_url, .. }) => {
                    Some(dest_url.to_string())
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_definition_from_another_block_resolves_a_reference() {
        let mut definitions = LinkDefinitions::default();
        assert!(definitions.merge_from("[alpha]: https://alpha.test/a\n"));

        assert_eq!(destinations("[Alpha][alpha]", &definitions), ["https://alpha.test/a"]);
        assert!(destinations("[Alpha][alpha]", &LinkDefinitions::default()).is_empty());
    }

    #[test]
    fn labels_match_across_case_and_inner_whitespace() {
        let mut definitions = LinkDefinitions::default();
        definitions.merge_from("[Two   Words]: https://two.test/w\n");

        for reference in ["[Text][two words]", "[Text][TWO  WORDS]", "[Text][Two\nWords]"] {
            assert_eq!(
                destinations(reference, &definitions),
                ["https://two.test/w"],
                "{reference}"
            );
        }
    }

    #[test]
    fn a_definition_inside_a_code_block_is_not_a_definition() {
        let mut definitions = LinkDefinitions::default();

        assert!(!definitions.merge_from("```text\n[alpha]: https://alpha.test/a\n```\n"));
        assert!(!definitions.merge_from("    [indented]: https://indented.test/i\n"));
        assert!(destinations("[Alpha][alpha]", &definitions).is_empty());
        assert!(destinations("[Text][indented]", &definitions).is_empty());
    }

    #[test]
    fn an_unclosed_code_fence_hides_the_definitions_it_contains() {
        let mut definitions = LinkDefinitions::default();

        assert!(!definitions.merge_from("```text\n[alpha]: https://alpha.test/a\n"));
        assert!(destinations("[Alpha][alpha]", &definitions).is_empty());
    }

    #[test]
    fn the_first_definition_of_a_label_wins() {
        let mut definitions = LinkDefinitions::default();
        assert!(definitions.merge_from("[alpha]: https://first.test/a\n"));
        assert!(!definitions.merge_from("[alpha]: https://second.test/a\n"));

        assert_eq!(destinations("[Alpha][alpha]", &definitions), ["https://first.test/a"]);
    }

    #[test]
    fn a_definition_inside_the_parsed_source_wins_over_the_message() {
        let mut definitions = LinkDefinitions::default();
        definitions.merge_from("[alpha]: https://message.test/a\n");

        let source = "[Alpha][alpha]\n\n[alpha]: https://block.test/a\n";
        assert_eq!(destinations(source, &definitions), ["https://block.test/a"]);
    }

    #[test]
    fn text_without_a_definition_is_not_parsed() {
        let mut definitions = LinkDefinitions::default();

        assert!(!definitions.merge_from("A plain paragraph with [a link](https://link.test/l)."));
        assert!(destinations("[Alpha][alpha]", &definitions).is_empty());
    }
}
