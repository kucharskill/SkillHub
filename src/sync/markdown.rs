use super::resolve;
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::io;

pub(super) fn target(file: &str, link: &str) -> io::Result<Option<String>> {
    let raw = link.split(['#', '?']).next().unwrap();
    if raw.contains(':') || raw.starts_with('/') || !raw.to_ascii_lowercase().ends_with(".md") {
        return Ok(None);
    }
    let path = percent_decode_str(raw)
        .decode_utf8()
        .ok()
        .and_then(|p| resolve(file, &p))
        .ok_or_else(|| io::Error::other(format!("Invalid reference in {file}: {raw}")))?;
    Ok(Some(path))
}

fn uri(alias: &str, entry: &str, dest: &str) -> String {
    let mut from = entry.split('/').collect::<Vec<_>>();
    from.pop();
    let mut to = dest.split('/').collect::<Vec<_>>();
    let leaf = to.pop().unwrap();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut relative = "../".repeat(from.len() - common);
    for part in &to[common..] {
        relative.push_str(part);
        relative.push('/')
    }
    relative.push_str(leaf);
    if dest == entry {
        relative = "SKILL.md".into()
    } else if relative == "SKILL.md" {
        relative = "./SKILL.md".into()
    }
    const SAFE: percent_encoding::AsciiSet = NON_ALPHANUMERIC
        .remove(b'/')
        .remove(b'.')
        .remove(b'-')
        .remove(b'_')
        .remove(b'~');
    format!(
        "skill://skillhub/{alias}/{}",
        utf8_percent_encode(&relative, &SAFE)
    )
}

// Splice only parser-identified links. Preserve source formatting and fenced examples.
pub(super) struct Reference<'a> {
    pub range: std::ops::Range<usize>,
    pub link: String,
    label: &'a str,
    title: String,
    tail: &'a str,
}

pub(super) fn references(md: &str) -> Vec<Reference<'_>> {
    let mut refs = Vec::new();
    let mut events = Parser::new(md).into_offset_iter();
    let mut fenced = false;
    while let Some((event, range)) = events.next() {
        let raw = &md[range.clone()];
        let (link, label, title, tail) = match event {
            Event::Start(Tag::CodeBlock(_)) => {
                fenced = true;
                continue;
            }
            Event::End(TagEnd::CodeBlock) => {
                fenced = false;
                continue;
            }
            Event::Start(Tag::Link {
                dest_url, title, ..
            }) => {
                let mut end = range.start + 1;
                for (child, span) in events.by_ref() {
                    if matches!(child, Event::End(TagEnd::Link)) {
                        break;
                    }
                    end = end.max(span.end);
                }
                let Some(close) = md.get(end..range.end).unwrap_or_default().find(']') else {
                    continue;
                };
                let title = if title.is_empty() {
                    String::new()
                } else {
                    format!(" \"{}\"", title.replace('\\', "\\\\").replace('"', "\\\""))
                };
                (
                    dest_url.to_string(),
                    &md[range.start + 1..end + close],
                    title,
                    "",
                )
            }
            Event::Code(code) if code.starts_with('@') && !code.contains(char::is_whitespace) => (
                code.trim_start_matches('@').to_string(),
                raw,
                String::new(),
                "",
            ),
            Event::Text(_) if !fenced && raw.starts_with('@') => {
                let name = raw
                    .split_whitespace()
                    .next()
                    .unwrap()
                    .trim_end_matches(['.', ',']);
                (
                    name.trim_start_matches('@').to_owned(),
                    name,
                    String::new(),
                    &raw[name.len()..],
                )
            }
            _ => continue,
        };
        refs.push(Reference {
            range,
            link,
            label,
            title,
            tail,
        });
    }
    refs
}

pub(super) fn render(
    alias: &str,
    entry: &str,
    file: &str,
    md: &str,
    filter_missing: bool,
    exists: impl Fn(&str) -> bool,
) -> String {
    let mut out = String::new();
    let mut cursor = 0;
    for Reference {
        range,
        link,
        label,
        title,
        tail,
    } in references(md)
    {
        let raw = &md[range.clone()];
        let Ok(Some(dest)) = target(file, &link) else {
            continue;
        };
        if !exists(&dest) {
            if filter_missing && raw.starts_with('[') {
                out.push_str(&md[cursor..range.start]);
                out.push_str(label);
                cursor = range.end;
            }
            continue;
        }
        if raw.starts_with('`') && dest == file {
            continue;
        }
        let suffix = link.find(['?', '#']).map(|i| &link[i..]).unwrap_or("");
        const SUFFIX: percent_encoding::AsciiSet = percent_encoding::CONTROLS
            .add(b' ')
            .add(b'(')
            .add(b')')
            .add(b'<')
            .add(b'>');
        let suffix = utf8_percent_encode(suffix, &SUFFIX);
        out.push_str(&md[cursor..range.start]);
        out.push_str(&format!(
            "[{label}]({}{suffix}{title}){tail}",
            uri(alias, entry, &dest)
        ));
        cursor = range.end;
    }
    out.push_str(&md[cursor..]);
    out
}
