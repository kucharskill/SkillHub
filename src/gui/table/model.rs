use crate::{
    dashboard::{Row, State, duration},
    gui::inventory::Inventory,
};
use std::collections::{BTreeMap, HashSet};

pub type Id = (String, Option<String>);
pub struct Line {
    pub id: Id,
    pub cells: [String; 7],
    pub tip: String,
}
#[derive(Clone, Copy, PartialEq, Default)]
pub struct Sort {
    pub column: i32,
    pub ascending: bool,
}
impl Sort {
    fn compare(self, a: (&str, &Row), b: (&str, &Row)) -> std::cmp::Ordering {
        let (x, y) = (a.1, b.1);
        let order = match self.column {
            0 => a.0.cmp(b.0),
            2 => x.ok.cmp(&y.ok),
            3 => x.errors.cmp(&y.errors),
            4 => x.running.cmp(&y.running),
            5 => x.last.cmp(&y.last),
            6 => x.average().cmp(&y.average()),
            _ => x.order.cmp(&y.order),
        };
        (if self.ascending {
            order
        } else {
            order.reverse()
        })
        .then_with(|| a.0.cmp(b.0))
    }
}
impl Line {
    fn new(id: Id, name: String, r: &Row, tip: &str) -> Self {
        let fmt = |t: std::time::Duration| duration(t.as_secs_f64() * 1000.);
        let count = |v: u64| {
            if r.order == 0 {
                String::new()
            } else {
                v.to_string()
            }
        };
        Self {
            id,
            tip: tip.into(),
            cells: [
                name,
                r.time.clone(),
                count(r.ok),
                count(r.errors),
                count(r.running),
                r.last.map(fmt).unwrap_or_default(),
                r.last.map(|_| fmt(r.average())).unwrap_or_default(),
            ],
        }
    }
}
#[derive(Default)]
struct Group<'a> {
    total: Row,
    operations: BTreeMap<&'a str, &'a Row>,
}
impl<'a> Group<'a> {
    fn add(&mut self, name: &'a str, row: &'a Row) {
        self.operations.insert(name, row);
        let t = &mut self.total;
        if row.order > t.order {
            t.order = row.order;
            t.time.clone_from(&row.time);
            t.last = row.last;
        }
        t.ok += row.ok;
        t.errors += row.errors;
        t.running += row.running;
        t.total += row.total;
        t.timed += row.timed;
    }
}

pub fn rows(
    state: &State,
    inventory: &Inventory,
    expanded: &HashSet<String>,
    sort: Sort,
) -> Vec<Line> {
    let mut groups = BTreeMap::<&str, Group>::new();
    for prefix in inventory.keys() {
        groups.entry(prefix).or_default();
    }
    for ((prefix, name), row) in &state.rows {
        groups.entry(prefix).or_default().add(name, row);
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by(|(a, x), (b, y)| sort.compare((a, &x.total), (b, &y.total)));
    let mut lines = Vec::new();
    let unused = Row::default();
    for (prefix, mut group) in groups {
        let open = expanded.contains(prefix);
        let category = inventory.get(prefix);
        let tools = category.and_then(|i| i.tools.as_ref());
        let mark = if open { "▼" } else { "▶" };
        let label = if prefix.is_empty() {
            "Skill Hub".to_owned()
        } else {
            let count = tools.map_or_else(|| "no cache".to_owned(), |t| t.len().to_string());
            let status = match category {
                None => " · history",
                Some(i) if i.disabled => " · category tool off",
                _ => "",
            };
            format!("{prefix} ({count}){status}")
        };
        let tip = category.map_or("", |i| i.description.as_str());
        lines.push(Line::new(
            (prefix.into(), None),
            format!("{mark}  {label}"),
            &group.total,
            tip,
        ));
        if !open {
            continue;
        }
        if let Some(tools) = tools {
            for name in tools.keys() {
                group.operations.entry(name).or_insert(&unused);
            }
        }
        let mut operations: Vec<_> = group.operations.into_iter().collect();
        operations.sort_by(|a, b| sort.compare(*a, *b));
        for (name, row) in operations {
            let tip = tools
                .and_then(|t| {
                    let file = name.split('#').next()?;
                    if let Some((alias, _)) = file.split_once('/') {
                        t.get(&format!("{alias}.md"))
                    } else {
                        t.get(file)
                    }
                })
                .map_or("", String::as_str);
            lines.push(Line::new(
                (prefix.into(), Some(name.into())),
                format!("       {name}"),
                row,
                tip,
            ));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::inventory::Category;
    #[test]
    fn cached_tools_merge_with_activity_without_counting_catalog_requests_as_tools() {
        let mut state = State::default();
        for (op, ok, order, ms) in [("skills_category", 2, 3, 40), ("find", 12, 2, 100)] {
            state.rows.insert(
                ("notes".into(), op.into()),
                Row {
                    ok,
                    order,
                    timed: ok,
                    total: std::time::Duration::from_millis(ms),
                    last: Some(std::time::Duration::from_millis(8)),
                    ..Default::default()
                },
            );
        }
        let mut inventory = Inventory::new();
        inventory.insert("empty".into(), Category::default());
        inventory.insert(
            "notes".into(),
            Category {
                tools: Some(BTreeMap::from([
                    ("find".into(), "Find notes".into()),
                    ("write".into(), String::new()),
                ])),
                ..Default::default()
            },
        );
        let sort = Sort {
            column: 1,
            ascending: false,
        };
        let closed = rows(&state, &inventory, &HashSet::new(), sort);
        assert_eq!(closed.len(), 2);
        assert_eq!(closed[0].cells[0], "▶  notes (2)");
        assert_eq!(closed[0].cells[2], "14");
        assert_eq!(closed[0].cells[6], "10ms");
        assert!(closed[1].cells[0].contains("no cache"));
        let expanded = HashSet::from(["notes".into()]);
        let open = rows(&state, &inventory, &expanded, sort);
        assert_eq!(open.len(), 5);
        assert_eq!(open[1].id.1.as_deref(), Some("skills_category"));
        assert_eq!(open[2].tip, "Find notes");
        assert!(open[3].cells[1..].iter().all(String::is_empty));
        let by_count = rows(
            &state,
            &inventory,
            &expanded,
            Sort {
                column: 2,
                ascending: false,
            },
        );
        assert_eq!(by_count[1].tip, "Find notes");
    }
}
