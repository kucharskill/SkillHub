use super::{Skill, Store};
use crate::registry::Registry;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

const LIMIT: usize = 20_000;

fn parser(md: &str) -> Parser<'_> {
    Parser::new_ext(md, Options::ENABLE_YAML_STYLE_METADATA_BLOCKS)
}

fn large(md: &str) -> bool {
    md.len() > LIMIT && md.chars().nth(LIMIT).is_some() && has_heading(md)
}

fn has_heading(md: &str) -> bool {
    parser(md).any(|event| matches!(event, Event::Start(Tag::Heading { .. })))
}

pub fn hint(store: &Store, skill: &Skill, path: &str) -> &'static str {
    if super::load_document(store, skill, path, super::Mode::Source).is_some_and(|s| large(&s)) {
        "#toc"
    } else {
        ""
    }
}

// Dashboard labels must never contain query parameters or control characters.
pub fn relative(id: &str, path: &str) -> String {
    let (file, fragment) = path.split_once('#').unwrap_or((path, ""));
    let file = file.split('?').next().unwrap();
    let mut name = if file == "SKILL.md" {
        format!("{id}.md")
    } else {
        format!("{id}/{file}")
    };
    if !fragment.is_empty() {
        name.push('#');
        name.push_str(fragment)
    }
    if name.len() > 512
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || "/._-#%~".contains(c))
    {
        return format!("{id}.md");
    }
    name
}

pub fn shortcut(input: &str) -> (&str, String) {
    if let Some((id, path)) = input.split_once('/') {
        return (id, path.to_owned());
    }
    let (name, suffix) = input.split_at(input.find('#').unwrap_or(input.len()));
    (
        name.strip_suffix(".md").unwrap_or(name),
        format!("SKILL.md{suffix}"),
    )
}

// Only decorate actual Markdown link destinations. Do not follow links recursively.
pub fn suggest(store: &Store, reg: &Registry, md: &str) -> String {
    let mut hints = HashMap::new();
    let mut out = String::new();
    let mut cursor = 0;
    for (event, span) in parser(md).into_offset_iter() {
        let Event::Start(Tag::Link { dest_url, .. }) = event else {
            continue;
        };
        let Some((id, path)) = dest_url
            .strip_prefix("skill://skillhub/")
            .and_then(|u| u.split_once('/'))
        else {
            continue;
        };
        if path.contains('#')
            || !path
                .split('?')
                .next()
                .unwrap()
                .to_ascii_lowercase()
                .ends_with(".md")
        {
            continue;
        }
        let Some(pos) = md[span.clone()].rfind(dest_url.as_ref()) else {
            continue;
        };
        let suffix = hints.entry(dest_url.to_string()).or_insert_with(|| {
            reg.skills
                .iter()
                .find(|s| s.id == id)
                .map_or("", |s| hint(store, s, path))
        });
        if !suffix.is_empty() {
            let end = span.start + pos + dest_url.len();
            out.push_str(&md[cursor..end]);
            out.push_str(suffix);
            cursor = end;
        }
    }
    out.push_str(&md[cursor..]);
    out
}

struct Heading {
    level: usize,
    start: usize,
    title: String,
    slug: String,
}

fn headings(md: &str) -> Vec<Heading> {
    let mut used = HashSet::from(["toc".to_owned()]);
    let mut counters = HashMap::new();
    let mut events = parser(md).into_offset_iter();
    let mut result = Vec::new();
    while let Some((event, span)) = events.next() {
        let Event::Start(Tag::Heading { level, .. }) = event else {
            continue;
        };
        let mut title = String::new();
        for (child, _) in events.by_ref() {
            match child {
                Event::End(TagEnd::Heading(_)) => break,
                Event::Code(t) | Event::Text(t) => title.push_str(&t),
                Event::SoftBreak | Event::HardBreak => title.push(' '),
                _ => (),
            }
        }
        let base = title
            .to_lowercase()
            .split_whitespace()
            .map(|w| {
                w.chars()
                    .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
                    .collect::<String>()
            })
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let base = if base.is_empty() {
            "section".to_owned()
        } else {
            base
        };
        let mut slug = base.clone();
        let n = counters.entry(base.clone()).or_insert(0);
        while !used.insert(slug.clone()) {
            *n += 1;
            slug = format!("{base}-{n}");
        }
        result.push(Heading {
            level: level as usize,
            start: span.start,
            title,
            slug,
        });
    }
    result
}

pub(super) fn select(uri: &str, fragment: &str, md: String) -> Option<String> {
    if fragment.is_empty() {
        return Some(md);
    }
    let list = headings(&md);
    if fragment == "toc" {
        let first = list.first()?;
        let mut out = format!(
            "Use skills_read with the section links below. Read applicable prerequisites and mandatory instructions before proceeding.\n\n[Full document]({uri})\n\n{}",
            &md[..first.start]
        );
        let min = list.iter().map(|h| h.level).min()?;
        for h in list {
            let label = if h.title.is_empty() {
                &h.slug
            } else {
                &h.title
            };
            let label = label
                .replace('\\', "\\\\")
                .replace('[', "\\[")
                .replace(']', "\\]");
            writeln!(
                out,
                "{}- [{label}]({uri}#{})",
                "  ".repeat(h.level - min),
                h.slug
            )
            .unwrap();
        }
        return Some(out);
    }
    let fragment = percent_encoding::percent_decode_str(fragment)
        .decode_utf8()
        .ok()?;
    let range = section_range(&list, &fragment, md.len())?;
    Some(md[range].to_owned())
}

fn section_range(list: &[Heading], slug: &str, len: usize) -> Option<std::ops::Range<usize>> {
    let mut iter = list.iter();
    let h = iter.find(|h| h.slug == slug)?;
    let end = iter
        .find(|next| next.level <= h.level)
        .map_or(len, |next| next.start);
    Some(h.start..end)
}

// Count the original text, before expanding Markdown references into skill URIs.
pub(super) fn metadata(
    source: &str,
    id: &str,
    path: &str,
    fragment: &str,
    uri: &str,
) -> Option<String> {
    let size = |text: &str| {
        format!(
            "{} characters, {} lines",
            text.chars().count(),
            text.lines().count()
        )
    };
    let document = size(source);
    if fragment == "toc" {
        return Some(format!(
            "Content: Table of contents  \nDocument size: {document}"
        ));
    }
    let toc = format!("[Table of contents]({uri}#toc)");
    if fragment.is_empty() {
        let mut header = format!("Content: Full document  \nDocument size: {document}");
        if has_heading(source) {
            write!(header, "\n\n{toc}").unwrap();
        }
        return Some(header);
    }
    let slug = percent_encoding::percent_decode_str(fragment)
        .decode_utf8()
        .ok()?;
    let range = section_range(&headings(source), &slug, source.len())?;
    let first = source[..range.start]
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
        + 1;
    let section = &source[range];
    let last = first + section.lines().count() - 1;
    let file = if path == "SKILL.md" {
        format!("{id}.md")
    } else {
        format!("{id}/{path}")
    };
    Some(format!(
        "Content: Section  \nSection: {file}#{slug}  \nSection size: {}  \nSource lines: {first}-{last}  \nDocument size: {document}\n\n{toc}  \n[Full document]({uri})",
        size(section)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dashboard_paths() {
        for (input, expected) in [
            ("demo", "demo.md"),
            ("demo.md#toc", "demo.md#toc"),
            ("demo/sub/a.md#one", "demo/sub/a.md#one"),
            ("demo/SKILL.md?ignored#setup", "demo.md#setup"),
        ] {
            let (id, path) = shortcut(input);
            assert_eq!(relative(id, &path), expected);
        }
    }
    #[test]
    fn headings_and_fragments() {
        let md = "---\nname: sample\n---\nIntro\n# TOC\n## A *B*\n### Child\nbody\n## A B\n## A B-1\n## Łódź\n~~~\n# example\n~~~";
        let toc = select("u", "toc", md.into()).unwrap();
        assert!(toc.contains("Intro") && !toc.contains("example"));
        for slug in ["toc-1", "a-b", "a-b-1", "a-b-1-1", "łódź"] {
            assert!(toc.contains(&format!("(u#{slug})")));
            assert!(select("u", slug, md.into()).is_some());
        }
        assert_eq!(
            select("u", "a-b", md.into()).unwrap(),
            "## A *B*\n### Child\nbody\n"
        );
        assert!(!large(&"a".repeat(22000)));
        assert!(!large(&format!("# A\n{}", "ą".repeat(19996))));
        assert!(large(&format!("# A\n{}", "ą".repeat(19997))));
    }
}
