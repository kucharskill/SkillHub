mod model;
use super::inventory::Reader;
use crate::{
    dashboard::{self, State},
    profile::Profile,
};
use model::{Line, Sort, rows};
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    sync::Arc,
};
use winsafe::{
    self as w, co,
    gui::{self, Horz, Vert, dpi},
    prelude::*,
};

pub struct Table {
    list: gui::ListView,
    sort: Cell<Sort>,
    expanded: RefCell<HashSet<String>>,
    profile: Arc<Profile>,
    inventory: RefCell<Reader>,
    seq: Cell<Option<u64>>,
    lines: RefCell<Vec<Line>>,
}
impl Table {
    pub fn new(wnd: &gui::WindowMain, profile: Arc<Profile>) -> Rc<Self> {
        let list = gui::ListView::new(
            wnd,
            gui::ListViewOpts {
                position: dpi(16, 118),
                size: dpi(1008, 382),
                columns: &[
                    ("Integration / Operation", 445),
                    ("Last use", 103),
                    ("OK", 74),
                    ("Errors", 80),
                    ("Running", 88),
                    ("Last", 90),
                    ("Average", 95),
                ],
                control_style: co::LVS::REPORT | co::LVS::SINGLESEL,
                control_ex_style: co::LVS_EX::FULLROWSELECT
                    | co::LVS_EX::DOUBLEBUFFER
                    | co::LVS_EX::INFOTIP,
                resize_behavior: (Horz::Resize, Vert::Resize),
                ..Default::default()
            },
        );
        let table = Rc::new(Self {
            list,
            profile,
            expanded: Default::default(),
            inventory: Default::default(),
            sort: Cell::new(Sort {
                column: 1,
                ascending: false,
            }),
            lines: Default::default(),
            seq: Default::default(),
        });
        let weak = Rc::downgrade(&table);
        table.list.on().lvn_column_click(move |e| {
            if let Some(t) = weak.upgrade() {
                let old = t.sort.get();
                t.sort.set(Sort {
                    column: e.iSubItem,
                    ascending: if e.iSubItem == old.column {
                        !old.ascending
                    } else {
                        e.iSubItem == 0
                    },
                });
                t.render(&dashboard::snapshot())?;
            }
            Ok(())
        });
        let weak = Rc::downgrade(&table);
        table.list.on().nm_click(move |e| {
            if let Some(t) = weak.upgrade() {
                t.toggle(e.iItem as usize, None)?;
            }
            Ok(())
        });
        let weak = Rc::downgrade(&table);
        table.list.on().lvn_key_down(move |e| {
            let action = match e.wVKey {
                co::VK::LEFT => Some(false),
                co::VK::RIGHT => Some(true),
                co::VK::SPACE | co::VK::RETURN => None,
                _ => return Ok(()),
            };
            if let Some(t) = weak.upgrade()
                && let Some(item) = t.list.items().focused()
            {
                t.toggle(item.index() as usize, action)?;
            }
            Ok(())
        });
        let weak = Rc::downgrade(&table);
        table.list.on().lvn_get_info_tip(move |e| {
            let (ptr, len) = e.raw_pszText();
            if !ptr.is_null()
                && len > 1
                && let Some(t) = weak.upgrade()
                && let Some(line) = t.lines.borrow().get(e.iItem as usize)
                && !line.tip.is_empty()
            {
                // LVN_GETINFOTIP supplies a writable buffer for this notification.
                let buf = unsafe { std::slice::from_raw_parts_mut(ptr, len as usize) };
                buf.fill(0);
                for (ch, slot) in line.tip.encode_utf16().zip(&mut buf[..len as usize - 1]) {
                    *slot = ch;
                }
            }
            Ok(())
        });
        let weak = Rc::downgrade(&table);
        table.list.on().nm_custom_draw(move |e| {
            match e.mcd.dwDrawStage {
                co::CDDS::PREPAINT => return Ok(co::CDRF::NOTIFYITEMDRAW),
                co::CDDS::ITEMPREPAINT => return Ok(co::CDRF::NOTIFYSUBITEMDRAW),
                stage if stage == co::CDDS::ITEMPREPAINT | co::CDDS::SUBITEM => {
                    let col = e.iSubItem as usize;
                    if let Some(t) = weak.upgrade()
                        && let Some(line) = t.lines.borrow().get(e.mcd.dwItemSpec)
                    {
                        if line.id.1.is_none() {
                            e.clrTextBk = w::COLORREF::from_rgb(234, 242, 250);
                        }
                        if (2..=4).contains(&col)
                            && !line.cells[col].is_empty()
                            && line.cells[col] != "0"
                        {
                            e.clrText = match col {
                                2 => w::COLORREF::from_rgb(0, 115, 74),
                                3 => w::COLORREF::from_rgb(184, 40, 44),
                                _ => w::COLORREF::from_rgb(0, 95, 175),
                            };
                        }
                    }
                }
                _ => {}
            }
            Ok(co::CDRF::DODEFAULT)
        });
        table
    }

    fn toggle(&self, index: usize, action: Option<bool>) -> w::AnyResult<()> {
        let Some((prefix, tool)) = self.lines.borrow().get(index).map(|r| r.id.clone()) else {
            return Ok(());
        };
        if tool.is_some() && action != Some(false) {
            return Ok(());
        }
        let mut expanded = self.expanded.borrow_mut();
        if action.unwrap_or_else(|| !expanded.contains(&prefix)) {
            expanded.insert(prefix);
        } else {
            expanded.remove(&prefix);
        }
        drop(expanded);
        self.render(&dashboard::snapshot())
    }

    pub fn refresh(&self, state: &State) -> w::AnyResult<()> {
        if self.inventory.borrow_mut().poll(&self.profile) || self.seq.get() != Some(state.sequence)
        {
            self.render(state)?;
        }
        Ok(())
    }
    fn render(&self, state: &State) -> w::AnyResult<()> {
        let lines = rows(
            state,
            &self.inventory.borrow().data,
            &self.expanded.borrow(),
            self.sort.get(),
        );
        let old = self.lines.borrow();
        let items = self.list.items();
        let index = |i: usize| {
            let id = &old.get(i)?.id;
            lines.iter().position(|line| line.id == *id).or_else(|| {
                lines
                    .iter()
                    .position(|line| line.id.0 == id.0 && line.id.1.is_none())
            })
        };
        let selection = items
            .iter_selected()
            .next()
            .map(|item| item.index() as usize);
        let target = selection.and_then(index);
        let top = unsafe { self.list.hwnd().SendMessage(w::msg::LvmGetTopIndex {}) } as usize;
        let anchor = if top > 0 { index(top) } else { None };
        for (i, line) in lines.iter().enumerate() {
            if let Some(previous) = old.get(i) {
                for (j, text) in line.cells.iter().enumerate() {
                    if text != &previous.cells[j] {
                        items.get(i as u32).set_text(j as u32, text)?;
                    }
                }
            } else {
                items.add(&line.cells, None, ())?;
            }
        }
        for i in (lines.len()..old.len()).rev() {
            items.get(i as u32).delete()?;
        }
        if target != selection {
            items.select_all(false)?;
            if let Some(i) = target {
                items.get(i as u32).select(true)?.focus()?;
            }
        }
        if let Some(i) = anchor
            && i != top
        {
            let rect = items.get(i as u32).rect(co::LVIR::BOUNDS)?;
            let current = unsafe { self.list.hwnd().SendMessage(w::msg::LvmGetTopIndex {}) };
            let vertical = (i as i32 - current as i32) * (rect.bottom - rect.top);
            unsafe {
                self.list.hwnd().SendMessage(w::msg::LvmScroll {
                    horizontal: 0,
                    vertical,
                })?;
            }
        }
        drop(old);
        self.lines.replace(lines);
        self.seq.set(Some(state.sequence));
        Ok(())
    }
}
