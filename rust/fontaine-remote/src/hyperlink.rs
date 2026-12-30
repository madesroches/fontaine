//! The link rules the terminal and the phone share: where a URL, an issue reference, a path or a
//! raw markdown link starts and ends, and which text is a web URL that can be opened.

use std::ops::{BitOr, Range};

/// What a piece of text refers to, before the session's context resolves it.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Ref {
    /// An http(s) URL, or a markdown link target.
    Url(String),
    /// `owner/repo#N`, or a bare `#N` when `repo` is `None`.
    Issue {
        repo: Option<(String, String)>,
        number: u64,
    },
    /// A file as written, with any `:line[:col]` stripped.
    Path(String),
}

impl Ref {
    /// Whether the target is known without the session's directory or remote, so the text is
    /// coloured as a link even where hyperlinks are off.
    pub fn context_free(&self) -> bool {
        match self {
            Ref::Url(_) => true,
            Ref::Issue { repo, .. } => repo.is_some(),
            Ref::Path(_) => false,
        }
    }
}

/// Which references `scan` looks for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Kinds(u8);

impl Kinds {
    pub const URL: Kinds = Kinds(1);
    pub const ISSUE: Kinds = Kinds(2);
    pub const PATH: Kinds = Kinds(4);
    /// Restricts URLs to ones that are a whole whitespace-delimited token, as in code, where
    /// `x=https://a` is not a link.
    pub const WHOLE: Kinds = Kinds(8);
    /// Raw `[label](dest)` markdown links, for text drawn without a markdown parser.
    pub const MARKDOWN: Kinds = Kinds(16);
    /// Assistant prose.
    pub const PROSE: Kinds = Kinds(7);
    /// Tool and shell output: issue references there are rarely issues.
    pub const OUTPUT: Kinds = Kinds(5);

    fn has(self, other: Kinds) -> bool {
        self.0 & other.0 != 0
    }
}

impl BitOr for Kinds {
    type Output = Kinds;

    fn bitor(self, rhs: Kinds) -> Kinds {
        Kinds(self.0 | rhs.0)
    }
}

/// The URL to open for `text`: `http` or `https` with a host, as a normalized URL, or `None`.
pub fn web_url(text: &str) -> Option<String> {
    let url = url::Url::parse(text).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.has_host()).then(|| url.into())
}

/// The URL an issue reference opens, for a PR number too: GitHub redirects `issues/<n>`.
pub fn issue_url(owner: &str, name: &str, number: u64) -> String {
    format!("https://github.com/{owner}/{name}/issues/{number}")
}

/// The references in `text` with their byte ranges, in order and not overlapping. The earliest
/// match wins; at the same start a URL beats an issue reference, which beats a path.
pub fn scan(text: &str, kinds: Kinds) -> Vec<(Range<usize>, Ref)> {
    let mut found: Vec<(Range<usize>, u8, Ref)> = Vec::new();
    if kinds.has(Kinds::URL) {
        urls(text, kinds.has(Kinds::WHOLE), &mut found);
    }
    if kinds.has(Kinds::MARKDOWN) {
        markdown_links(text, &mut found);
    }
    if kinds.has(Kinds::ISSUE) {
        issues(text, &mut found);
    }
    if kinds.has(Kinds::PATH) {
        paths(text, &mut found);
    }
    found.sort_by_key(|(range, rank, _)| (range.start, *rank));
    let mut out = Vec::new();
    let mut end = 0;
    for (range, _, r) in found {
        if range.start >= end {
            end = range.end;
            out.push((range, r));
        }
    }
    out
}

/// A `[label](dest)` token whose `dest` is a web URL, spanning from `[` to the closing `)`. The
/// span starts before any bare URL inside it, so the earliest-start rule keeps the whole token.
fn markdown_links(text: &str, out: &mut Vec<(Range<usize>, u8, Ref)>) {
    let mut at = 0;
    while let Some(found) = text[at..].find("](") {
        let close = at + found;
        let Some(open) = text[at..close].rfind('[') else {
            at = close + 2;
            continue;
        };
        let start = at + open;
        let dest_start = close + 2;
        at = dest_start;
        if text[start + 1..close].contains('\n') {
            continue;
        }
        let rest = &text[dest_start..];
        let Some(end) = rest.find(|c: char| c == ')' || c == '(' || c.is_whitespace()) else {
            continue;
        };
        if !rest[end..].starts_with(')') {
            continue;
        }
        let dest = &rest[..end];
        if dest.is_empty() || web_url(dest).is_none() {
            continue;
        }
        let end = dest_start + end + 1;
        out.push((start..end, 0, Ref::Url(dest.to_string())));
        at = end;
    }
}

/// A URL runs to the next whitespace, minus trailing sentence punctuation and closing brackets
/// or quotes that have no opener inside it.
fn urls(text: &str, whole: bool, out: &mut Vec<(Range<usize>, u8, Ref)>) {
    let mut at = 0;
    while let Some(found) = text[at..].find("http") {
        let start = at + found;
        at = start + 4;
        let rest = &text[start..];
        let scheme = if rest.starts_with("https://") {
            8
        } else if rest.starts_with("http://") {
            7
        } else {
            continue;
        };
        let before = text[..start].chars().next_back();
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        if whole && before.is_some_and(|c| !c.is_whitespace()) {
            continue;
        }
        let run = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let len = trim_url(&rest[..run]).len();
        if len <= scheme {
            continue;
        }
        out.push((
            start..start + len,
            0,
            Ref::Url(text[start..start + len].to_string()),
        ));
        at = start + len;
    }
}

fn trim_url(url: &str) -> &str {
    let mut url = url;
    while let Some(last) = url.chars().next_back() {
        let count = |c: char| url.chars().filter(|x| *x == c).count();
        let unbalanced = match last {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => count(')') > count('('),
            ']' => count(']') > count('['),
            '\'' | '"' => count(last) % 2 == 1,
            _ => false,
        };
        if !unbalanced {
            break;
        }
        url = &url[..url.len() - last.len_utf8()];
    }
    url
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_slug(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')
}

/// Whether `c` before a reference makes it part of a longer word, an entity or a path.
fn blocks_start(c: char) -> bool {
    is_word(c) || matches!(c, '/' | '&' | '#')
}

/// `#N` and `owner/repo#N`: one to nine digits after a `#` at a word start, not followed by a
/// word character.
fn issues(text: &str, out: &mut Vec<(Range<usize>, u8, Ref)>) {
    for (hash, _) in text.match_indices('#') {
        let digits = text.as_bytes()[hash + 1..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits == 0 || digits > 9 {
            continue;
        }
        let end = hash + 1 + digits;
        if text[end..].chars().next().is_some_and(is_word) {
            continue;
        }
        let Ok(number) = text[hash + 1..end].parse::<u64>() else {
            continue;
        };
        if number == 0 {
            continue;
        }
        let before = text[..hash].chars().next_back();
        if !before.is_some_and(blocks_start) {
            out.push((hash..end, 1, Ref::Issue { repo: None, number }));
            continue;
        }
        let head = &text.as_bytes()[..hash];
        let repo_len = head.iter().rev().take_while(|b| is_slug(**b)).count();
        let slash = hash - repo_len;
        if repo_len == 0 || slash == 0 || head[slash - 1] != b'/' {
            continue;
        }
        let owner_len = head[..slash - 1]
            .iter()
            .rev()
            .take_while(|b| is_slug(**b))
            .count();
        let owner = slash - 1 - owner_len;
        if owner_len == 0 || text[..owner].chars().next_back().is_some_and(blocks_start) {
            continue;
        }
        out.push((
            owner..end,
            1,
            Ref::Issue {
                repo: Some((
                    text[owner..slash - 1].to_string(),
                    text[slash..hash].to_string(),
                )),
                number,
            },
        ));
    }
}

/// Drops one leading wrapper (a bracket or quote) with its closer, and trailing punctuation.
/// Returns the bytes dropped in front and what is left.
fn trim_token(token: &str) -> (usize, &str) {
    let mut s = token;
    let mut lead = 0;
    let mut closer = None;
    if let Some(c) = s.chars().next() {
        closer = match c {
            '(' => Some(')'),
            '[' => Some(']'),
            '<' => Some('>'),
            '{' => Some('}'),
            '\'' | '"' | '`' => Some(c),
            _ => None,
        };
        if closer.is_some() {
            lead = c.len_utf8();
            s = &s[lead..];
        }
    }
    loop {
        let trimmed = trim_url(s);
        if trimmed.len() < s.len() {
            s = trimmed;
        } else if let Some(c) = closer.filter(|c| s.ends_with(*c)) {
            s = &s[..s.len() - c.len_utf8()];
            closer = None;
        } else {
            break;
        }
    }
    (lead, s)
}

/// The path of a `path[:line[:col]]` token, and whether it carried a line.
fn split_line(token: &str) -> (&str, bool) {
    let mut s = token;
    let mut line = false;
    for _ in 0..2 {
        match s.rsplit_once(':') {
            Some((head, tail))
                if !head.is_empty()
                    && !tail.is_empty()
                    && tail.bytes().all(|b| b.is_ascii_digit()) =>
            {
                s = head;
                line = true;
            }
            _ => break,
        }
    }
    (s, line)
}

/// Whitespace-delimited tokens that name a file: they hold a `/`, or end `:line` with a `.` in
/// the file name. Whether the file exists is for `resolve` to say.
fn paths(text: &str, out: &mut Vec<(Range<usize>, u8, Ref)>) {
    for token in text.split_whitespace() {
        let offset = token.as_ptr() as usize - text.as_ptr() as usize;
        let (lead, core) = trim_token(token);
        let (path, line) = split_line(core);
        if path.is_empty() || path.contains("://") {
            continue;
        }
        let separated = path.contains('/') || (cfg!(windows) && path.contains('\\'));
        let named = line
            && path
                .rsplit(['/', '\\'])
                .next()
                .is_some_and(|name| name.contains('.'));
        if !(separated || named) {
            continue;
        }
        let start = offset + lead;
        out.push((start..start + core.len(), 2, Ref::Path(path.to_string())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str, kinds: Kinds) -> Vec<(String, Ref)> {
        scan(text, kinds)
            .into_iter()
            .map(|(range, r)| (text[range].to_string(), r))
            .collect()
    }

    fn texts(text: &str, kinds: Kinds) -> Vec<String> {
        found(text, kinds).into_iter().map(|(t, _)| t).collect()
    }

    fn issue(number: u64) -> Ref {
        Ref::Issue { repo: None, number }
    }

    #[test]
    fn issue_zero_is_not_a_reference() {
        assert!(found("see #0 and #000", Kinds::ISSUE).is_empty());
    }

    #[test]
    fn urls_keep_their_trimming_rules() {
        assert_eq!(texts("go to https://a.io.", Kinds::URL), ["https://a.io"]);
        assert_eq!(
            texts("(see https://a.io/x).", Kinds::URL),
            ["https://a.io/x"]
        );
        assert_eq!(
            texts("http://a.io and https://b.io", Kinds::URL),
            ["http://a.io", "https://b.io"]
        );
        for text in ["http://", "https://.", "a.io/x", "xhttps://a.io", "http:/a"] {
            assert!(found(text, Kinds::URL).is_empty(), "{text}");
        }
    }

    #[test]
    fn a_whole_token_url_excludes_one_after_other_text() {
        assert_eq!(
            texts("curl https://a", Kinds::URL | Kinds::WHOLE),
            ["https://a"]
        );
        assert!(found("x=https://a", Kinds::URL | Kinds::WHOLE).is_empty());
        assert_eq!(texts("x=https://a", Kinds::URL), ["https://a"]);
    }

    #[test]
    fn a_markdown_link_is_one_link_only_when_markdown_is_asked_for() {
        let text = "see [docs](https://a.io/x) now";
        assert_eq!(
            found(text, Kinds::URL | Kinds::MARKDOWN),
            [(
                "[docs](https://a.io/x)".into(),
                Ref::Url("https://a.io/x".into())
            )]
        );
        assert_eq!(
            found(text, Kinds::URL),
            [("https://a.io/x".into(), Ref::Url("https://a.io/x".into()))]
        );
    }

    #[test]
    fn a_markdown_label_may_hold_spaces_and_its_url_is_suppressed() {
        let text = "[read the https://a.io/x docs](https://b.io/y)";
        assert_eq!(
            found(text, Kinds::URL | Kinds::MARKDOWN),
            [(text.to_string(), Ref::Url("https://b.io/y".into()))]
        );
    }

    #[test]
    fn a_markdown_link_to_another_scheme_yields_nothing() {
        for text in [
            "[x](javascript:alert)",
            "[x](file:///etc/passwd)",
            "[x](fontaine://pair/x)",
        ] {
            assert!(
                found(text, Kinds::URL | Kinds::MARKDOWN).is_empty(),
                "{text}"
            );
        }
    }

    #[test]
    fn an_unclosed_markdown_token_leaves_the_bare_url() {
        let text = "[docs](https://a.io/x";
        assert_eq!(
            found(text, Kinds::URL | Kinds::MARKDOWN),
            [("https://a.io/x".into(), Ref::Url("https://a.io/x".into()))]
        );
    }

    #[test]
    fn a_markdown_token_with_a_space_in_its_destination_falls_back() {
        let text = "[docs](https://a.io/x y)";
        assert_eq!(
            found(text, Kinds::URL | Kinds::MARKDOWN),
            [("https://a.io/x".into(), Ref::Url("https://a.io/x".into()))]
        );
    }

    #[test]
    fn many_unmatched_brackets_scan_in_one_pass() {
        let text = "[".repeat(4000);
        assert!(found(&text, Kinds::URL | Kinds::MARKDOWN).is_empty());
    }

    #[test]
    fn issue_url_names_the_repositorys_issue_page() {
        assert_eq!(
            issue_url("acme", "proj", 7),
            "https://github.com/acme/proj/issues/7"
        );
    }

    #[test]
    fn web_url_accepts_http_and_https_hosts_and_normalizes_them() {
        assert_eq!(web_url("https://a.io/x").as_deref(), Some("https://a.io/x"));
        assert_eq!(web_url("http://a.io").as_deref(), Some("http://a.io/"));
        assert_eq!(
            web_url("https://de.wikipedia.org/wiki/Müller").as_deref(),
            Some("https://de.wikipedia.org/wiki/M%C3%BCller")
        );
    }

    #[test]
    fn web_url_refuses_other_schemes_and_a_missing_host() {
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://",
            "https:///",
            "http://",
            "fontaine://pair/x",
        ] {
            assert_eq!(web_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_bare_issue_needs_a_word_start() {
        assert_eq!(
            found("#82 is open", Kinds::ISSUE),
            [("#82".into(), issue(82))]
        );
        assert_eq!(texts("fixed (#82).", Kinds::ISSUE), ["#82"]);
        assert_eq!(texts("see #82, #83", Kinds::ISSUE), ["#82", "#83"]);
        for text in [
            "a#82",
            "&#82;",
            "x/#82",
            "##82",
            "#",
            "#x",
            "#82x",
            "#1234567890",
        ] {
            assert!(found(text, Kinds::ISSUE).is_empty(), "{text}");
        }
    }

    #[test]
    fn an_owner_repo_issue_is_one_reference() {
        let got = found("see owner/repo#7 now", Kinds::PROSE);
        assert_eq!(
            got,
            [(
                "owner/repo#7".into(),
                Ref::Issue {
                    repo: Some(("owner".into(), "repo".into())),
                    number: 7
                }
            )]
        );
        assert!(found("xowner/repo#7y", Kinds::ISSUE).is_empty());
    }

    #[test]
    fn an_issue_inside_a_url_is_not_matched_separately() {
        let got = found("https://github.com/a/b/issues/1#82 ok", Kinds::PROSE);
        assert_eq!(got.len(), 1);
        assert!(matches!(got[0].1, Ref::Url(_)));
    }

    #[test]
    fn gh_dash_numbers_are_not_references() {
        assert!(found("GH-82", Kinds::PROSE).is_empty());
    }

    #[test]
    fn a_path_scans_without_its_wrapper_and_keeps_the_line_in_the_text() {
        let path = |p: &str| Ref::Path(p.to_string());
        assert_eq!(
            found("(src/main.rs:12)", Kinds::PATH),
            [("src/main.rs:12".into(), path("src/main.rs"))]
        );
        assert_eq!(
            found("at src/main.rs:12:5.", Kinds::PATH),
            [("src/main.rs:12:5".into(), path("src/main.rs"))]
        );
        assert_eq!(found("a/b", Kinds::PATH), [("a/b".into(), path("a/b"))]);
        assert_eq!(
            found("`src/x.rs` and \"src/y.rs\"", Kinds::PATH),
            [
                ("src/x.rs".into(), path("src/x.rs")),
                ("src/y.rs".into(), path("src/y.rs"))
            ]
        );
        assert_eq!(
            found("file.rs:3", Kinds::PATH),
            [("file.rs:3".into(), path("file.rs"))]
        );
    }

    #[test]
    fn what_is_not_a_path_is_left_alone() {
        for text in ["foo.rs", "foo", "https://x/y", "see 12:30", "a:12"] {
            assert!(found(text, Kinds::PATH).is_empty(), "{text}");
        }
    }

    #[test]
    fn only_the_requested_kinds_are_found() {
        assert!(found("#82 src/a.rs", Kinds::URL).is_empty());
        assert_eq!(texts("#82 src/a.rs", Kinds::OUTPUT), ["src/a.rs"]);
    }
}
