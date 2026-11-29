//! Pure-Rust safe rich-text bio parser (`**bold**`, `*italic*`, `` `code` ``,
//! `~~strike~~`, and clickable `https://` / `http://` links) rendered via Dioxus `rsx!`.

use dioxus::prelude::*;

#[derive(Clone, Debug, PartialEq)]
pub enum RichToken {
    Text(String),
    Bold(String),
    Italic(String),
    Code(String),
    Strike(String),
    Link(String),
}

fn trim_trailing_punct(url: &str) -> (&str, &str) {
    let mut end = url.len();
    while end > 0 {
        let ch = url[..end].chars().next_back().unwrap();
        if matches!(ch, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']') {
            end -= ch.len_utf8();
        } else {
            break;
        }
    }
    (&url[..end], &url[end..])
}

pub fn parse_rich_line(line: &str) -> Vec<RichToken> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut plain_start = 0;

    let flush = |start: usize, end: usize, out: &mut Vec<RichToken>| {
        if start < end {
            out.push(RichToken::Text(line[start..end].to_string()));
        }
    };

    while i < line.len() {
        let rest = &line[i..];
        if rest.starts_with("https://") || rest.starts_with("http://") {
            let len = rest
                .find(|c: char| c.is_whitespace() || c == '<' || c == '>')
                .unwrap_or(rest.len());
            let (url, _trail) = trim_trailing_punct(&rest[..len]);
            if url.len() > 8 {
                flush(plain_start, i, &mut out);
                out.push(RichToken::Link(url.to_string()));
                i += url.len();
                plain_start = i;
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**").filter(|&n| n > 0) {
                flush(plain_start, i, &mut out);
                out.push(RichToken::Bold(after[..end].to_string()));
                i += 2 + end + 2;
                plain_start = i;
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("~~") {
            if let Some(end) = after.find("~~").filter(|&n| n > 0) {
                flush(plain_start, i, &mut out);
                out.push(RichToken::Strike(after[..end].to_string()));
                i += 2 + end + 2;
                plain_start = i;
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`').filter(|&n| n > 0) {
                flush(plain_start, i, &mut out);
                out.push(RichToken::Code(after[..end].to_string()));
                i += 1 + end + 1;
                plain_start = i;
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('*') {
            if !after.starts_with('*') {
                if let Some(end) = after.find('*').filter(|&n| n > 0) {
                    flush(plain_start, i, &mut out);
                    out.push(RichToken::Italic(after[..end].to_string()));
                    i += 1 + end + 1;
                    plain_start = i;
                    continue;
                }
            }
        }
        let ch = rest.chars().next().unwrap();
        i += ch.len_utf8();
    }
    flush(plain_start, line.len(), &mut out);
    out
}

#[component]
pub fn RichBio(text: String) -> Element {
    let lines: Vec<Vec<RichToken>> = text.split('\n').map(parse_rich_line).collect();
    rsx! {
        div { class: "profile-bio rich-bio",
            for (idx, tokens) in lines.into_iter().enumerate() {
                if idx > 0 {
                    br {}
                }
                for tok in tokens {
                    match tok {
                        RichToken::Text(t) => rsx! { "{t}" },
                        RichToken::Bold(t) => rsx! { b { "{t}" } },
                        RichToken::Italic(t) => rsx! { em { "{t}" } },
                        RichToken::Code(t) => rsx! { code { class: "rich-code", "{t}" } },
                        RichToken::Strike(t) => rsx! { s { "{t}" } },
                        RichToken::Link(url) => rsx! {
                            a {
                                class: "rich-link",
                                href: "{url}",
                                target: "_blank",
                                rel: "noopener noreferrer",
                                "{url}"
                            }
                        },
                    }
                }
            }
        }
    }
}
