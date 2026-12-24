//! `s4.table`: its rows as a list's, under a header that stays as they scroll. Each cell is
//! a line, cut where there is no room for all of it. A column is as wide as what is in it, or
//! by its share of `col-widths`; the columns share the room left, and where there is too
//! little, the widest give way first. The header of the column the rows are sorted by has a
//! chevron, up if they ascend.
//!
//! Each header asks the app to sort, as S4 does not say which apps do. S4 tells no numbers
//! from texts either: all starts at the start. Dropped are the link of a text in a cell, as the
//! row is what is pressed, and a row's own layout, as its columns set it.

use s4_protocol::{CoreWidget, Integer, LayoutSpec, Value, WidgetInstance};
use taffy::{AlignItems, Dimension, FlexDirection, LengthPercentage, LengthPercentageAuto, Overflow, Size, Style};

use super::{Props, icons, listbox::SPREAD, looks::*};
use crate::{
    Icon, Part, Role, Weight,
    layout::{At, Item, Metrics, Surface, Tree, What, lead},
    press::{Does, Press},
};

/// The least a column has, in `ch`. Columns that don't fit even so are cut.
const LEAST: f32 = 3.0;
/// How many characters of a cell its column is made wide for, at most: as wide as a panel.
const WIDEST: usize = 128;

impl Tree {
    pub(super) fn table(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let [rows] = node.children.as_slice() else { return self.other(node, at) };
        let columns = self.columns(node, rows);
        // The header and the rows are as wide as each other, and a gap is between the rows.
        let style = self.scroll(node, at);
        let gap = style.gap;
        let whole = Style { align_items: None, gap: Size::zero(), ..style };
        let inside = self.add(Item::new(None, What::Clip), whole, at)?.one_line();
        self.headers(node, rows, &columns, inside)?;
        self.line(None, inside)?;
        let mut style = Style { flex_direction: FlexDirection::Column, gap, ..Style::default() };
        style.overflow.y = Overflow::Hidden;
        self.rows(node, rows, style, inside, |tree, row, inside| {
            let mut cells = columns.iter().zip(&row.children);
            cells.try_for_each(|(style, cell)| tree.cell(cell, style.clone(), inside))
        })
    }

    /// The headers of `table`, over the cells of its `rows`: a group of their own, so that
    /// the arrows walk the rows alone.
    fn headers(&mut self, table: &WidgetInstance, rows: &WidgetInstance, columns: &[Style], at: At) -> Option<()> {
        let Metrics { line, em, .. } = self.metrics;
        let sorted = sorted(table);
        let control = self.control(LayoutSpec::default(), at);
        let above = LengthPercentage::length(0.0);
        let row = taffy::Rect { top: above, bottom: above, ..control.padding };
        let style = Style { padding: row, justify_content: SPREAD, ..control.clone() };
        let inside = self.add(Item::new(None, What::Clip), style, at)?;
        for ((index, name), column) in (0..).zip(table.texts("cols")).zip(columns) {
            let descends = sorted.filter(|&(column, _)| column == index).map(|(_, descends)| descends);
            let press = Press::new(table.id, Part::Column(index), Does::Choose("sort")).selected(descends.is_some());
            let what = What::Box(Surface { radius: ROW_RADIUS * line, ..Surface::default() });
            // The table's own node is the group of its rows, as a list's is; so the headers'
            // is that of the node the rows are in, which has no other.
            let header = Item { press: Some(Press { group: rows.id, ..press }), ..Item::new(None, what) };
            let min_size = Size { width: column.min_size.width, ..control.min_size };
            let style = Style { min_size, gap: control.gap, align_items: control.align_items, ..column.clone() };
            let header = self.add(header, style, inside)?;
            let role = if descends.is_some() { Role::Text } else { Role::Muted };
            let name = self.text(name, SMALL * em, role);
            self.part(name, header)?;
            if let Some(descends) = descends {
                let chevron = if descends { Icon::ChevronDown } else { Icon::ChevronUp };
                self.icon(What::Icon(chevron, Role::Accent), em, header)?;
            }
        }
        self.row_end(Item::new(None, ROOM), inside)
    }

    /// Adds `cell`, a text or a badge, set by its column's `style`.
    fn cell(&mut self, cell: &WidgetInstance, style: Style, at: At) -> Option<()> {
        if is_badge(cell) {
            // A line high, so that it is asked for its height no more.
            let size = Size { height: Dimension::length(self.metrics.line), ..style.size };
            let style = Style { align_items: Some(AlignItems::CENTER), size, ..style };
            let seat = self.add(Item::new(Some(cell.id), ROOM), style, at)?;
            return self.pill(cell, seat);
        }
        let text = self.said(cell, self.metrics.em, shown_as(cell, at.role), None);
        self.add(Item::new(Some(cell.id), text), style, at).map(drop)
    }

    /// The style of what is in each column of `table`, the same in its header and all of its
    /// `rows`, so that they line up.
    fn columns(&mut self, table: &WidgetInstance, rows: &WidgetInstance) -> Vec<Style> {
        let Metrics { width: panel, ch, em, .. } = self.metrics;
        let most = (panel / (LEAST * ch)) as usize;
        self.cut += table.list("cols").len().saturating_sub(most);
        let sorted = sorted(table).map(|(column, _)| column);
        let widths = (0..).zip(table.texts("cols")).take(most).map(|(index, name)| {
            let chevron = if sorted == Some(index) { 1.0 + ICON_GAP } else { 0.0 };
            (SMALL * wide(name, Weight::Regular) + chevron) * em
        });
        let mut widths: Vec<f32> = widths.collect();
        for row in &rows.children {
            for (width, cell) in widths.iter_mut().zip(&row.children) {
                let cell = if is_badge(cell) {
                    self.badge_width(cell, wide(cell.text("label").unwrap_or_default(), Weight::Regular))
                } else {
                    let ((size, _, weight), text) =
                        (varied(cell, em, Role::Text), cell.text("text").unwrap_or_default());
                    (lead(icons::of(cell), text) + wide(text, weight)) * size
                };
                *width = width.max(cell);
            }
        }
        let shares = table.list("col-widths").iter().filter_map(|share| match share {
            Value::Float(share) => Some(share.get()),
            _ => None,
        });
        let shares: Vec<f64> = shares.take(widths.len()).collect();
        // More than 0, however little.
        let largest = shares.iter().copied().fold(f64::from_bits(1), f64::max);
        let beside = NARROW_BESIDE * ch;
        let columns = widths.iter().enumerate().map(|(n, width)| {
            let whole = Dimension::length(width.max(LEAST * ch) + 2.0 * beside);
            // With no shares all grow alike from nothing, each to its own width: so the
            // narrow ones have theirs first.
            let (grow, widest) = match shares.get(n) {
                Some(share) if shares.len() == widths.len() => ((share / largest).max(0.0) as f32, Dimension::auto()),
                _ => (1.0, whole),
            };
            let mut style = Style {
                flex_basis: Dimension::length(0.0),
                flex_grow: grow,
                min_size: Size { width: Dimension::length(0.0), height: Dimension::auto() },
                size: Size { width: whole, height: Dimension::auto() },
                max_size: Size { width: widest, height: Dimension::auto() },
                padding: padding(beside, 0.0),
                ..Style::default()
            };
            // The first one's text starts where a list's does.
            if n == 0 {
                style.margin.left = LengthPercentageAuto::length(-beside);
            }
            style
        });
        columns.collect()
    }
}

/// The index of the column that `table`'s rows are sorted by, and whether they descend.
fn sorted(table: &WidgetInstance) -> Option<(u64, bool)> {
    match table.list("sort") {
        [Value::Integer(Integer::Unsigned(column)), Value::Text(way)] => Some((*column, way == "desc")),
        _ => None,
    }
}

/// Whether `cell` is a badge, or else a text.
fn is_badge(cell: &WidgetInstance) -> bool {
    CoreWidget::from_type(&cell.kind) == Some(CoreWidget::Badge)
}

/// How wide `text` is, in ems, as far as a column is made wide for it.
fn wide(text: &str, weight: Weight) -> f32 {
    text.chars().take(WIDEST).map(|c| weight.glyph(c).advance).sum()
}

#[cfg(test)]
mod tests {
    use s4_protocol::{CrossAlign, Document, FiniteF64, Length, VirtualizationSpec};
    use s4_rui::{ListItem, SortDirection, Table, TableCell, TableRow, Tone, view};

    use super::*;
    use crate::{
        Kept, Key, Target,
        layout::{Layout, MAX_ITEMS},
        view::testing::*,
    };

    /// A table of these columns, with these rows of texts.
    fn table(cols: &[&str], rows: &[&[&str]]) -> Table<()> {
        let rows = rows.iter().map(|row| TableRow::new(row.iter().copied().map(TableCell::text).collect()));
        view::table(cols.to_vec(), rows.collect(), |_| (), |_| ())
    }

    const TREES: &[&[&str]] = &[&["Oak", "21"], &["Birch", "14.5"], &["Yew", "9"]];

    /// Where what the text `value` shows starts and ends across the panel.
    fn across(layout: &Layout, value: &str) -> [f32; 2] {
        item(layout, value).content.map(|[x, _]| x)
    }

    /// Each cell starts where the header of its column does, whichever row is selected, and
    /// however wide the others in it are, and the first where a list's text does; what is
    /// sorted by has a chevron at its name.
    #[test]
    fn columns_line_up_under_their_headers() {
        let list = laid_out(&document(view::list(vec![ListItem::new("Ash")], |_| ()).build()));
        for (way, chevron) in [(SortDirection::Asc, Icon::ChevronUp), (SortDirection::Desc, Icon::ChevronDown)] {
            let layout = laid_out(&document(table(&["Tree", "Height"], TREES).selected(1).sort(1, way).build()));
            let marks = marks(&layout);
            let header = [
                Mark::Text("Tree", Role::Muted),
                Mark::Text("Height", Role::Text),
                Mark::Icon(chevron, Role::Accent),
                Mark::Surface(Some(Role::Line), None),
                Mark::Text("Oak", Role::Text),
            ];
            assert_eq!(marks[..header.len()], header);
            for column in [["Tree", "Oak", "Birch", "Yew"], ["Height", "21", "14.5", "9"]] {
                let lefts = column.map(|value| across(&layout, value)[0]);
                assert!(lefts.iter().all(|&left| near(left, lefts[0])), "{lefts:?}");
            }
            assert!(near(across(&layout, "Oak")[0], across(&list, "Ash")[0]));
        }
    }

    /// A column may have a share of the width, by the app's word.
    #[test]
    fn columns_have_their_shares() {
        let table = table(&["Tree", "Height"], TREES).col_widths(vec![1.0, 3.0]);
        let layout = laid_out(&document(table.build()));
        let [tree, height] = ["Oak", "21"].map(|value| across(&layout, value)).map(|[left, right]| right - left);
        assert!((height - 3.0 * tree).abs() < 0.1, "{tree} {height}");
    }

    /// A table beside something else is as wide as what is in it, whichever rows that is in,
    /// a badge with an icon or with none too.
    #[test]
    fn a_table_in_a_row_is_whole() {
        let badges = |tone| {
            let row = |state| TableRow::new(vec![TableCell::text("Oak"), TableCell::badge(state, tone)]);
            view::table(vec!["Tree", "State"], vec![row("Dry"), row("Watered today")], |_| (), |_| ())
        };
        for table in [table(&["Tree", "Height"], TREES), badges(Tone::Success), badges(Tone::Neutral)] {
            let table = table.sort(0, SortDirection::Asc).build();
            let layout = laid_out(&document(view::row().child(table).text("Beside it")));
            let texts = texts(&layout);
            assert!(texts.iter().all(|text| !text.ends_with('…')), "{texts:?}");
            assert!(rect_of(&layout, "Beside it")[1][0] < WIDTH);
        }
    }

    /// In a crowded table the last column still shows, a long cell is cut to its line, and
    /// those with little in them are whole.
    #[test]
    fn a_long_cell_gives_way() {
        let story = "A long story, told again and again to whoever sits down. ".repeat(4);
        let cols = ["Name", "Story", "a", "b", "Last"];
        let rows: &[&[&str]] = &[&["Ivy", &story, "1", "2", "end"]];
        let layout = laid_out(&document(table(&cols, rows).build()));
        let row = around(&layout, "Ivy").rect;
        assert!(near(row[1][1] - row[0][1], ROW), "{row:?}");
        assert!(rect_of(&layout, "end")[1][0] < WIDTH);
        let cut: Vec<_> = texts(&layout).into_iter().filter(|text| text.ends_with('…')).collect();
        assert!(matches!(cut[..], [cut] if cut.starts_with("A long story")), "{cut:?}");
        assert_in_panel(&drawn(&layout, None));
    }

    /// Columns there is no room for are not drawn beside their table, nor pressed there, nor
    /// is any of a table with no height; and the view says that they are cut.
    #[test]
    fn a_table_keeps_to_its_box() {
        let many = table(&["Column"; 12], &[&["cell"; 12]]).build().width_units(13.0);
        let flat = table(&["Tree", "Height"], TREES).build().height_units(0.0);
        for (table, right, bottom) in [(many, WIDTH * 13.0 / 40.0, HEIGHT), (flat, WIDTH, 0.0)] {
            let layout = laid_out(&document(view::column().align(CrossAlign::Start).child(table)));
            let view = drawn(&layout, None);
            assert!(view.cut());
            let ink = level(&view).ink.iter().filter(|quad| !is_corner(quad)).map(|quad| quad.rect);
            let shown = view.targets().iter().filter_map(|&(_, shown)| shown);
            for [_, [to_x, to_y]] in ink.chain(shown) {
                assert!(to_x < right + 0.1 && to_y < bottom + 0.1, "{to_x} {to_y}");
            }
        }
    }

    /// A row's own size does not move its cells from under their headers, nor do shares of
    /// next to nothing.
    #[test]
    fn nothing_moves_a_column() {
        let table = table(&["Tree", "Height"], TREES).col_widths(vec![1.0; 2]);
        let mut document = document(table.build());
        document.root.children[0].children[1].layout.width = Length::Units(FiniteF64::new(10.0).unwrap());
        for share in [1.0, f64::from_bits(1)] {
            document.root.props.insert("col-widths".into(), Value::Array(vec![Value::float(share).unwrap(); 2]));
            let layout = laid_out(&document);
            let lefts = ["Height", "21", "14.5", "9"].map(|value| across(&layout, value)[0]);
            assert!(lefts.iter().all(|&left| near(left, lefts[0])), "{lefts:?}");
        }
    }

    /// As many rows of texts and badges as a document holds are all laid out.
    #[test]
    fn many_rows_of_badges_are_laid_out() {
        let badge = |n| TableCell::badge(["New", "Dry", "Late"][n], TONES[n + 1]);
        let row = TableRow::new((0..3).map(|_| TableCell::text("Oak")).chain((0..3).map(badge)).collect());
        let table = view::table(vec!["Name"; 6], vec![row; 584], |_| (), |_| ());
        let layout = Layout::new(&document(table.selected(583).build()), SHELL);
        assert_eq!((layout.cut, layout.starved), (0, 0));
    }

    /// A header asks to sort by its column, and a row pressed is chosen, by its index in the
    /// whole collection.
    #[test]
    fn headers_sort_and_rows_choose() {
        #[derive(Clone, Debug, PartialEq)]
        enum Asked {
            Choose(u64),
            Sort(u32),
        }
        let app = || {
            let slice =
                VirtualizationSpec { start: 100, total: 200, exact: true, estimated_item_extent: 2.0, epoch: 1 };
            let row = |n| TableRow::new(vec![TableCell::text(format!("Row {n}")), TableCell::text("x")]);
            let rows = move |range: std::ops::Range<u64>| range.map(row).collect();
            view::virtualized_table(vec!["Name", "Kind"], slice, rows, Asked::Choose, Asked::Sort).build()
        };
        let mut app = Used::new(app);
        assert_eq!([1, 3].map(|target| app.press(target)), [Asked::Sort(1), Asked::Choose(101)].map(Some));
    }

    /// A cell with an address is no link: pressing it chooses its row.
    #[test]
    fn a_link_in_a_cell_is_no_target() {
        let mut document = document(table(&["Tree", "Height"], TREES).build());
        let targets = |document: &Document| drawn(&laid_out(document), None).targets().to_vec();
        let before = targets(&document);
        let cell = &mut document.root.children[0].children[1].children[0];
        cell.props.insert("href".into(), Value::Text("s4:/birch".into()));
        assert_eq!(targets(&document), before);
    }

    /// The headers and the rows are a stop each for Tab, which the arrows stay in, though the
    /// table is in a group; and the headers are entered at the one that is sorted by.
    #[test]
    fn the_arrows_walk_the_rows_alone() {
        let group = |table| {
            let group = view::column().child(table).navigation_composite("group");
            laid_out(&document(view::column().button("Before it", ()).child(group.unwrap())))
        };
        let sorted = group(table(&["Tree", "Height"], TREES).sort(1, SortDirection::Asc).build());
        let mut kept = Kept::default();
        for part in [Part::Whole, Part::Column(1), Part::Item(0)] {
            let view = sorted.draw(&mut kept);
            sorted.key(&view, &mut kept, Key::Tab);
            assert_eq!(kept.focus().unwrap().part, part);
        }
        let layout = group(table(&["Tree", "Height"], TREES).build());
        let mut kept = Kept::default();
        for (key, part) in [
            (Key::Tab, Part::Whole),
            (Key::Tab, Part::Column(0)),
            (Key::Right, Part::Column(1)),
            (Key::Tab, Part::Item(0)),
            (Key::Up, Part::Item(0)),
            (Key::Down, Part::Item(1)),
            (Key::BackTab, Part::Column(0)),
        ] {
            let view = layout.draw(&mut kept);
            layout.key(&view, &mut kept, key);
            assert_eq!(kept.focus().unwrap().part, part, "{key:?}");
        }
    }

    /// The header stays where it is as the rows scroll.
    #[test]
    fn the_header_stays() {
        let trees = vec![&["Oak", "21"][..]; 40];
        let layout = laid_out(&document(table(&["Tree", "Height"], &trees).build()));
        let list = list_of(&layout);
        let view = drawn(&layout, Some(row(list, 39)));
        assert!(!view.cut());
        assert_eq!(rows(&view).last(), Some(&39));
        assert_eq!(view.target([across(&layout, "Tree")[0], LINE]), Some(Target { node: list, part: Part::Column(0) }));
    }

    /// Its header, its badges and its rows, chosen or not, can be read.
    #[test]
    fn a_table_can_be_read() {
        let row = |tone| TableRow::new(vec![TableCell::text("Lamp"), TableCell::badge("State", tone)]);
        let rows = TONES.into_iter().map(row).collect();
        let table = view::table(vec!["Work", "State"], rows, |_| (), |_| ());
        assert_readable(table.selected(1).sort(0, SortDirection::Asc).build());
    }

    /// A document as no app of ours sends one: what there is no room for is left out, and the
    /// view says so.
    #[test]
    fn a_senseless_table_is_drawn_as_far_as_it_goes() {
        let cols = vec!["Column"; 300];
        let cells = vec!["cell"; 300];
        let mut document = document(table(&cols, &[&cells[..]; 10]).build());
        let layout = laid_out(&document);
        let view = drawn(&layout, None);
        // Of 300 columns only those there may be room for are laid out.
        assert!(view.cut() && layout.items.len() < 20 * (1 + 10), "{}", layout.items.len());
        assert_in_panel(&view);
        assert_eq!(rows(&view), [0, 1, 2, 3, 4]);

        let many = &mut document.root.children[0].children;
        *many = many.iter().cycle().take(2000).cloned().collect();
        let numbers = |numbers: &[f64]| Value::Array(numbers.iter().map(|&n| Value::float(n).unwrap()).collect());
        for (name, value) in [
            ("col-widths", numbers(&[f64::MAX; 300])),
            ("col-widths", numbers(&[-1.0; 300])),
            ("col-widths", numbers(&[f64::MIN_POSITIVE])),
            ("sort", Value::Array(vec![Value::from(u64::MAX), Value::Text("up".into())])),
            ("sort", Value::Bool(true)),
            ("cols", Value::Array(vec![Value::Bool(true); 3])),
            ("cols", Value::Array(vec![])),
        ] {
            document.root.props.insert(name.into(), value);
            let layout = laid_out(&document);
            assert!(layout.items.len() <= MAX_ITEMS);
            assert_in_panel(&drawn(&layout, None));
        }
    }
}
