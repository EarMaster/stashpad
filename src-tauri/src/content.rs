// SPDX-License-Identifier: AGPL-3.0-only

// Copyright (C) 2026 Nico Wiedemann
//
// This file is part of Stashpad.
// Stashpad is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License, version 3,
// as published by the Free Software Foundation.
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
// See the GNU Affero General Public License for more details.

//! What a stash's text means to Stashpad: its tags, and its links to other stashes.
//!
//! The interface draws both and has its own copy of these rules in `src/lib/utils/tags.ts`
//! and `stash-refs.ts`; the cloud reads the links in `cloud/src/mcp/refs.rs`. They have to
//! agree, so a change here is a change there, and the tests carry the same examples.

use std::ops::Range;
use std::sync::OnceLock;

use regex::Regex;

/// Longest label taken from a stash's first line.
const LABEL_MAX: usize = 42;

/// A pattern that is compiled the first time it is needed.
macro_rules! pattern {
    ($source:expr) => {{
        static PATTERN: OnceLock<Regex> = OnceLock::new();
        PATTERN.get_or_init(|| Regex::new($source).expect("a valid pattern"))
    }};
}

/// A `stash:` link. Group 1 is the stored label, group 2 the target id.
pub fn ref_pattern() -> &'static Regex {
    pattern!(concat!(
        r"\[([^\]\n]*)\]\(stash:",
        r"([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})\)"
    ))
}

/// The text with code blanked out, byte for byte, so positions still match the original.
/// Neither a tag nor a link inside code is one.
fn without_code(content: &str) -> String {
    let blank = |found: &regex::Captures| " ".repeat(found[0].len());
    let content = pattern!(r"(?s)```.*?(?:```|\z)").replace_all(content, blank);
    pattern!(r"`[^`\n]*`")
        .replace_all(&content, blank)
        .into_owned()
}

fn is_tag_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// `#fff`, `#a1b2c3` and `#a1b2c3d4` are colours.
fn is_hex_color(tag: &str) -> bool {
    let digits = &tag[1..];
    matches!(digits.len(), 3 | 6 | 8) && digits.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Where the tags are.
///
/// A tag starts a word: `#` after a letter, digit, `_`, `/` or `&` belongs to something else,
/// a link's anchor or an HTML entity, and so does the target of `[top](#top)`.
pub fn tags(content: &str) -> Vec<Range<usize>> {
    let text = without_code(content);
    let mut found = Vec::new();
    for (start, _) in text.match_indices('#') {
        let before = &text[..start];
        let mid_word = before
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '/' | '&'));
        if mid_word || before.ends_with("](") {
            continue;
        }
        let name = text[start + 1..]
            .find(|c| !is_tag_char(c))
            .unwrap_or(text.len() - start - 1);
        let tag = start..start + 1 + name;
        if name > 0 && !is_hex_color(&text[tag.clone()]) {
            found.push(tag);
        }
    }
    found
}

/// The text without its tags, for pasting where they mean nothing.
///
/// Also drops the `TAGS:` line the enhancement prompt has the AI end with - only as the last
/// line, which is where it puts it. Anywhere else it is something the user wrote.
pub fn strip_tags(content: &str) -> String {
    let mut content = content.trim_end();
    let last_line = content.rfind('\n').map_or(0, |at| at + 1);
    if content[last_line..].trim_start().starts_with("TAGS:") {
        content = &content[..last_line];
    }

    without_tags(content).trim().to_string()
}

fn without_tags(content: &str) -> String {
    let mut kept = String::with_capacity(content.len());
    let mut from = 0;
    for tag in tags(content) {
        kept.push_str(&content[from..tag.start]);
        from = tag.end;
        // Do not leave the gap the tag was standing in.
        let ends_word = content[from..]
            .chars()
            .next()
            .map_or(true, char::is_whitespace);
        if ends_word && kept.ends_with(' ') {
            kept.pop();
        }
    }
    kept.push_str(&content[from..]);
    kept
}

/// Every stash the text links to, first occurrence first, each once, in lower case.
pub fn ref_ids(content: &str) -> Vec<String> {
    let text = without_code(content);
    let mut ids: Vec<String> = Vec::new();
    for link in ref_pattern().captures_iter(&text) {
        let id = link[2].to_lowercase();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// The first meaningful line, short enough to sit inline.
pub fn label(content: &str) -> String {
    let line = content
        .lines()
        .map(|line| {
            let line = pattern!(r"^\s*(?:#{1,6}\s+|>\s*|[-*+]\s+|\d+\.\s+)").replace(line, "");
            let line = ref_pattern()
                .replace_all(&without_tags(&line), "$1")
                .into_owned();
            let words = line.replace(['[', ']'], "");
            words.split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .find(|line| !line.is_empty() && !line.starts_with("```"))
        .unwrap_or_default();
    if line.chars().count() <= LABEL_MAX {
        return line;
    }
    let short: String = line.chars().take(LABEL_MAX - 1).collect();
    format!("{}…", short.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const B: &str = "bbbbbbbb-0000-4000-8000-000000000002";

    /// The same examples as in `src/lib/utils/__tests__/tags.test.ts`.
    #[test]
    fn a_tag_is_what_the_interface_shows_as_one() {
        for (text, expected) in [
            (
                "#bug at the start, (#ui) and #two-part",
                vec!["#bug", "#ui", "#two-part"],
            ),
            (
                "#größe #Übersicht #标签",
                vec!["#größe", "#Übersicht", "#标签"],
            ),
            ("colours #fff #A1B2C3 #a1b2c3d4 but #ffff", vec!["#ffff"]),
            (
                "https://x.test/a#part https://x.test/#part [top](#top) &#39;",
                vec![],
            ),
            ("a#b C# # x", vec![]),
            ("`#code` and\n```c\n#include <x>\n```\n#real", vec!["#real"]),
        ] {
            let found: Vec<&str> = tags(text).into_iter().map(|at| &text[at]).collect();
            assert_eq!(found, expected, "{}", text);
        }
    }

    #[test]
    fn stripping_takes_the_tags_and_nothing_else() {
        assert_eq!(strip_tags("fix the #parser crash #bug"), "fix the crash");
        assert_eq!(strip_tags("die #größe prüfen"), "die prüfen");
        let kept = "set `color: #fff`\n```c\n#include <x>\n```\nsee https://x.test/#a";
        assert_eq!(strip_tags(kept), kept);
    }

    #[test]
    fn only_the_closing_tags_line_goes() {
        assert_eq!(
            strip_tags("ACTION: do it\n\nTAGS: #a, #b\n"),
            "ACTION: do it"
        );
        // It used to cut the text at the first "TAGS:" anywhere.
        let mine = "Update the META TAGS: title\nand the description";
        assert_eq!(strip_tags(mine), mine);
    }

    #[test]
    fn links_are_found_once_in_order_and_not_in_code() {
        let text = format!("[x](stash:{B}) [y](stash:{A}) [x](stash:{B})");
        assert_eq!(ref_ids(&text), [B, A]);
        let code = format!("`[x](stash:{B})`\n```\n[y](stash:{A})\n```");
        assert!(ref_ids(&code).is_empty());
        assert!(ref_ids("[x](https://x.test) [y](stash:not-a-uuid)").is_empty());
    }

    #[test]
    fn a_label_is_the_first_line_without_markup() {
        assert_eq!(label("\n## Fix the #parser crash\nmore"), "Fix the crash");
        assert_eq!(label(&format!("see [other](stash:{A}) [x]")), "see other x");
        let long = label(&"ü".repeat(200));
        assert_eq!(long.chars().count(), LABEL_MAX);
        assert!(long.ends_with('…'));
    }
}
