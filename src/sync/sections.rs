use super::{Skill, Store};
use crate::registry::Registry;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::collections::{BTreeMap, HashMap, HashSet};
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

pub fn hint(store: &Store, reg: &Registry, skill: &Skill, path: &str) -> &'static str {
    if super::load_document(store, skill, path, super::Mode::Preview(reg))
        .is_some_and(|s| large(&s))
    {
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

// Match standalone mentions in prose and exact single-backtick spans only.
// Leave qualified names, paths, escapes and existing Markdown links intact.
pub(super) fn link_descendants(md: String, ids: &BTreeMap<&str, &Skill>) -> String {
    if ids.is_empty() {
        return md;
    }
    let mut out = String::new();
    let mut cursor = 0;
    let mut skip_until = 0;
    let mut anchor = false;
    for (event, span) in parser(&md).into_offset_iter() {
        if span.start < skip_until {
            continue;
        }
        let inline = match event {
            Event::Start(
                Tag::Link { .. } | Tag::Image { .. } | Tag::CodeBlock(_) | Tag::MetadataBlock(_),
            ) => {
                skip_until = span.end;
                continue;
            }
            Event::InlineHtml(tag) => {
                let tag = tag.to_ascii_lowercase();
                if tag.starts_with("<a ") || tag == "<a>" {
                    anchor = true;
                }
                if tag == "</a>" {
                    anchor = false;
                }
                continue;
            }
            Event::Text(_) => false,
            Event::Code(_) => true,
            _ => continue,
        };
        if anchor {
            continue;
        }
        let raw = &md[span.clone()];
        for (pos, _) in raw.match_indices(['$', '/']) {
            if inline && (pos != 1 || !raw.starts_with('`')) {
                continue;
            }
            let start = span.start + pos - usize::from(inline);
            if md[..start]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_whitespace() && !"(\"'“‘«*".contains(c))
            {
                continue;
            }
            let id: &str = raw[pos + 1..]
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .next()
                .unwrap();
            let Some(child) = ids.get(id) else {
                continue;
            };
            let end = span.start + pos + 1 + id.len() + usize::from(inline);
            if inline && (end != span.end || !raw.ends_with('`')) {
                continue;
            }
            let mut after = md[end..].chars();
            if let Some(c) = after.next() {
                if ".:?!".contains(c) {
                    if after
                        .next()
                        .is_some_and(|n| !n.is_whitespace() && !")\"'”’»".contains(n))
                    {
                        continue;
                    }
                } else if !c.is_whitespace() && !",;)\"'”’»*".contains(c) {
                    continue;
                }
            }
            out.push_str(&md[cursor..start]);
            write!(out, "[{id}]({})", child.uri()).unwrap();
            cursor = end;
        }
    }
    if cursor == 0 {
        return md;
    }
    out.push_str(&md[cursor..]);
    out
}

// Only decorate actual Markdown link destinations. Do not follow links recursively.
pub fn suggest(store: &Store, reg: &Registry, md: &str) -> String {
    let mut hints = HashMap::new();
    let mut edits = BTreeMap::new();
    let mut events = parser(md).into_offset_iter();
    while let Some((event, span)) = events.next() {
        let Event::Start(Tag::Link { dest_url, id, .. }) = event else {
            continue;
        };
        if !dest_url.starts_with("skill://skillhub/")
            || dest_url.contains('#')
            || !dest_url
                .split('?')
                .next()
                .unwrap()
                .to_ascii_lowercase()
                .ends_with(".md")
        {
            continue;
        }
        // References can share a definition before or after their labels.
        let span = events
            .reference_definitions()
            .get(&id)
            .map_or(span, |def| def.span.clone());
        let Some(pos) = md[span.clone()].rfind(dest_url.as_ref()) else {
            continue;
        };
        let suffix = hints.entry(dest_url.to_string()).or_insert_with(|| {
            reg.resolve_uri(&dest_url)
                .map_or("", |(s, path)| hint(store, reg, s, &path))
        });
        if !suffix.is_empty() {
            let end = span.start + pos + dest_url.len();
            edits.insert(end, *suffix);
        }
    }
    let mut out = String::new();
    let mut cursor = 0;
    for (end, suffix) in edits {
        out.push_str(&md[cursor..end]);
        out.push_str(suffix);
        cursor = end;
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

fn append_contents(
    out: &mut String,
    uri: &str,
    list: &[Heading],
    current: Option<&str>,
) -> Option<()> {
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
            "{}- [{label}]({uri}#{}){}",
            "  ".repeat(h.level - min),
            h.slug,
            if current == Some(&h.slug) {
                " **(current)**"
            } else {
                ""
            }
        )
        .unwrap();
    }

    Some(())
}

const RULE: &str = "MANDATORY for tasks within this skill's scope. Read and follow all applicable sections before proceeding.";

fn frontmatter(md: &str) -> Option<(serde_yaml_ng::Mapping, usize)> {
    let input = md.trim_start_matches('\u{feff}');
    if let Some((Event::Start(Tag::MetadataBlock(_)), span)) =
        parser(input).into_offset_iter().next()
    {
        let block = input[span.clone()].trim_end();
        if let Some((yaml, _)) = block
            .split_once('\n')
            .and_then(|(_, rest)| rest.rsplit_once('\n'))
        {
            return Some((
                serde_yaml_ng::from_str(yaml).ok()?,
                md.len() - input.len() + span.end,
            ));
        }
    }
    Some(Default::default())
}

fn description(fields: &serde_yaml_ng::Mapping) -> Option<&str> {
    fields
        .get("description")?
        .as_str()
        .filter(|s| !s.trim().is_empty())
}

pub(crate) fn source_description(md: &str) -> Option<String> {
    description(&frontmatter(md)?.0).map(str::to_owned)
}

// Only enrich the returned Markdown. Keep source files and source line numbers intact.
fn document_header(md: &str, mandatory: Option<&str>, configured: Option<&str>) -> (String, usize) {
    if mandatory.is_none() && configured.is_none() {
        return Default::default();
    }
    let fallback = || {
        (
            mandatory
                .map(|_| format!("**{RULE}**\n\n"))
                .unwrap_or_default(),
            0,
        )
    };
    let Some((mut fields, offset)) = frontmatter(md) else {
        return fallback();
    };
    if let Some(local) = configured {
        if let Some(original) = description(&fields).filter(|s| s.trim() != local.trim()) {
            fields.insert("source_description".into(), original.to_owned().into());
        }
        fields.insert("description".into(), local.into());
    }
    if let Some(id) = mandatory {
        fields
            .entry("name".into())
            .or_insert(serde_yaml_ng::Value::String(id.into()));
        let desc = format!("{RULE} {}", description(&fields).unwrap_or_default());
        fields.insert("description".into(), desc.trim_end().into());
        fields.insert("priority".into(), "mandatory".into());
    }
    match serde_yaml_ng::to_string(&fields) {
        Ok(yaml) => (format!("---\n{yaml}---\n\n"), offset),
        Err(_) => fallback(),
    }
}

// Preserve saved links to the old generated headings without shadowing author headings.
pub(super) fn legacy_fragment(md: &str, fragment: &str, related: &str) -> Option<String> {
    if related.is_empty()
        || !matches!(
            fragment,
            "skills" | "related-skills-available-through-skill-hub"
        )
    {
        return None;
    }
    let list = headings(md);
    if list.iter().any(|h| h.slug == fragment) {
        return None;
    }
    let start = md.len() - related.trim_start().len();
    list.into_iter().find(|h| h.start == start).map(|h| h.slug)
}

pub(super) fn insert_prefix(body: String, prefix: &str) -> String {
    if prefix.is_empty() {
        return body;
    }
    let offset = frontmatter(&body).map_or(0, |(_, end)| end);
    let (yaml, rest) = body.split_at(offset);
    let separator = if yaml.is_empty() { "" } else { "\n\n" };
    format!(
        "{}{separator}{prefix}\n\n{}",
        yaml.trim_end(),
        rest.trim_start_matches(['\r', '\n'])
    )
}

pub(super) fn select(
    prefix: &str,
    uri: &str,
    fragment: &str,
    md: String,
    mandatory: Option<&str>,
    configured: Option<&str>,
    related: &str,
) -> Option<String> {
    let (mut header, mut offset) = document_header(&md, mandatory, configured);
    if !prefix.is_empty() {
        if header.is_empty() && (fragment.is_empty() || fragment == "toc") {
            offset = frontmatter(&md).map_or(0, |(_, end)| end);
            header.push_str(&md[..offset]);
        }
        header = insert_prefix(header, prefix);
    }
    if fragment.is_empty() {
        return Some(if !header.is_empty() {
            format!("{header}{}", &md[offset..])
        } else {
            md
        });
    }
    let list = headings(&md);
    if fragment == "toc" {
        let first = list.first()?;
        let mut out = format!(
            "{header}Read applicable prerequisites and mandatory instructions before proceeding.\n\n[Full document]({uri})\n\n{}",
            &md[offset..first.start]
        );
        append_contents(&mut out, uri, &list, None)?;
        return Some(out);
    }
    let fragment = percent_encoding::percent_decode_str(fragment)
        .decode_utf8()
        .ok()?;
    let range = section_range(&list, &fragment, md.len())?;
    let mut out = header;
    if mandatory.is_some() {
        out.push_str("## Contents\n\n");
        append_contents(&mut out, uri, &list, Some(&fragment))?;
        out.push('\n');
    }
    let include_related = !related.is_empty() && range.end <= md.len() - related.trim_start().len();
    out.push_str(&md[range]);
    if include_related {
        out.push_str(related);
    }
    Some(out)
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
    fn child_mentions() {
        let helper: Skill =
            serde_json::from_str(r#"{"id":"helper","source":"./skills/helper"}"#).unwrap();
        let convert =
            |md: &str| link_descendants(md.to_owned(), &BTreeMap::from([("helper", &helper)]));
        let link = "[helper](skill://skillhub/helper/SKILL.md)";
        assert_eq!(
            convert("$helper, /helper. (`$helper`) `/helper`"),
            format!("{link}, {link}. ({link}) {link}")
        );
        let keep = r#"---
description: $helper
---
https://site/helper ./helper dir/helper /helper/file /helper.md /helper?q
$helper:helper $helper-suffix $helper_x $helper2 $helperą $unknown /other
\$helper `run $helper` ``$helper`` [use $helper now](https://site/helper)
![use /helper now](image.png) <a href="/helper">use $helper here</a>

    $helper

```sh
$helper
/helper
```"#;
        assert_eq!(convert(keep), keep);
    }

    #[test]
    fn mandatory_yaml() {
        let md = "\u{feff}---\r\nname: original\r\ndescription: >-\r\n  Keep exceptions.\r\npriority: low\r\n---\r\n# Intro\nBody";
        let full = select("", "u", "", md.into(), Some("demo"), None, "").unwrap();
        assert!(
            full.contains("priority: mandatory")
                && full.contains("Keep exceptions.")
                && full.contains("name: original")
                && !full.contains("priority: low"),
            "{full}"
        );
        assert!(full.ends_with("# Intro\nBody"));
        let section = select("", "u", "intro", md.into(), Some("demo"), None, "").unwrap();
        assert!(section.contains("[Intro](u#intro) **(current)**"));
    }

    #[test]
    fn headings_and_fragments() {
        let md = "---\nname: sample\n---\nIntro\n# TOC\n## A *B*\n### Child\nbody\n## A B\n## A B-1\n## Łódź\n~~~\n# example\n~~~";
        let toc = select("", "u", "toc", md.into(), None, None, "").unwrap();
        assert!(toc.contains("Intro") && !toc.contains("example"));
        for slug in ["toc-1", "a-b", "a-b-1", "a-b-1-1", "łódź"] {
            assert!(toc.contains(&format!("(u#{slug})")));
            assert!(select("", "u", slug, md.into(), None, None, "").is_some());
        }
        assert_eq!(
            select("", "u", "a-b", md.into(), None, None, "").unwrap(),
            "## A *B*\n### Child\nbody\n"
        );
        assert!(!large(&"a".repeat(22000)));
        assert!(!large(&format!("# A\n{}", "ą".repeat(19996))));
        assert!(large(&format!("# A\n{}", "ą".repeat(19997))));
    }
}
