//! `s4.accordion` and `s4.tree`: rows which the app expands as they are pressed, each with
//! a chevron, and what one holds under it, set in to its label. An accordion has lines
//! between its sections, and a tree is as deep as it is.
//! The variant of a row's button is dropped: all of them are rows.

use s4_protocol::WidgetInstance;
use taffy::{FlexDirection, LengthPercentage, Style};

use super::{Props, looks::*};
use crate::{
    Role,
    layout::{At, Item, Metrics, Surface, Tree},
};

/// How wide a chevron is with its gap, in ems: how far in what a row holds is set.
const CHEVRON: f32 = 1.0 + ICON_GAP;
/// What is below what a section holds, but for the last, in lines: more than there is between rows of buttons up to a
/// `ch` apart, so that they read as one, clear of the next section.
const BELOW: f32 = 0.75;

impl Tree {
    pub(super) fn accordion(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, em, .. } = self.metrics;
        let inside = self.add(Item::new(Some(node.id), ROOM), self.style(node.layout, at), at)?;
        let mut held = Style { flex_direction: FlexDirection::Column, ..Style::default() };
        held.padding.left = LengthPercentage::length(BESIDE * ch + CHEVRON * em);
        node.children.iter().enumerate().try_for_each(|(index, section)| {
            if index > 0 {
                self.line(None, inside)?;
            }
            let at = inside.zoned(section);
            let section_at = self.add(Item::new(Some(section.id), ROOM), self.style(section.layout, at), at)?;
            if let Some(summary) = section.child_in("summary") {
                self.fold(summary, section_at)?;
            }
            let Some(content) = section.child_in("content") else { return Some(()) };
            let mut held = held.clone();
            if index + 1 < node.children.len() {
                held.padding.bottom = LengthPercentage::length(BELOW * line);
            }
            let held_at = self.group(held, section_at)?;
            self.node(content, held_at)
        })
    }

    pub(super) fn tree(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        self.branch(node, self.style(node.layout, at), at)
    }

    /// The items in `node`, a tree or what one of its items holds, set by `style`.
    fn branch(&mut self, node: &WidgetInstance, style: Style, at: At) -> Option<()> {
        if self.too_deep(at) {
            return Some(());
        }
        let inside = self.add(Item::new(Some(node.id), ROOM), style, at)?;
        node.children.iter().try_for_each(|item| {
            let at = inside.zoned(item);
            let item_at = self.add(Item::new(Some(item.id), ROOM), self.style(item.layout, at), at)?;
            if let Some(content) = item.child_in("content") {
                self.fold(content, item_at)?;
            }
            let Some(children) = item.child_in("children") else { return Some(()) };
            let at = item_at.zoned(children);
            let mut style = self.style(children.layout, at);
            style.padding.left = LengthPercentage::length(CHEVRON * self.metrics.em);
            self.branch(children, style, at)
        })
    }

    /// The row that `node` is, a button, which says whether it is expanded.
    fn fold(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let at = at.zoned(node);
        let selected = node.flag("selected") == Some(true);
        let (surface, mark, text) = match shown_as(node, Role::Text) {
            Role::Text if selected => (CHOSEN, Role::Text, Role::Text),
            Role::Text => (Surface::default(), Role::Muted, Role::Text),
            role => (Surface::default(), role, role),
        };
        let surface = Surface { radius: ROW_RADIUS * self.metrics.line, ..surface };
        let inside = self.pressed(node, selected, surface, self.control(node.layout, at), at)?;
        if let Some(chevron) = chevron(node, mark) {
            self.icon(chevron, self.metrics.em, inside)?;
        }
        let label = self.text(node.text("label").unwrap_or_default(), self.metrics.em, text);
        self.part(label, inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::Value;
    use s4_rui::{Tree, view};

    use crate::{Icon, view::testing::*};

    /// A section's row is as wide as the accordion and says to the app that it was pressed;
    /// what an open one holds is under it, from where its label starts.
    #[test]
    fn an_accordion_opens_under_its_rows() {
        let mut app = Used::new(|| {
            view::accordion()
                .section("Mercury", false, view::text("Hot"), 1)
                .section("Venus", true, view::text("Hotter"), 2)
                .section("Earth", false, view::text("Fine"), 3)
                .build()
        });
        let [closed, open, held, last] = ["Mercury", "Venus", "Hotter", "Earth"].map(|text| rect_of(&app.layout, text));
        assert_eq!(around(&app.layout, "Venus").rect[1][0], WIDTH);
        assert!(closed[0][1] < open[0][1] && open[0][1] < held[0][1] && held[1][1] < last[0][1], "{held:?}");
        assert!(near(held[0][0], open[0][0]), "{held:?} {open:?}");
        let view = app.view();
        assert_in_panel(&view);
        assert_eq!((icons(&view, Icon::ChevronRight).len(), icons(&view, Icon::ChevronDown).len()), (2, 1));
        assert_eq!([0, 1, 2].map(|row| app.press(row)), [Some(1), Some(2), Some(3)]);
    }

    /// Rows of buttons in an open section, a `ch` apart, are nearer to each other than to the next
    /// section, by a quarter at least.
    #[test]
    fn what_a_section_holds_reads_as_one() {
        let row = view::row()
            .wrap()
            .gap(1.0)
            .width_units(20.0)
            .button("One", ())
            .button("Two", ())
            .button("Three", ())
            .build();
        let page = view::accordion().section("Open", true, row, ()).section("Next", false, view::text(""), ());
        let layout = laid_out(&document(page.build()));
        let [one, three, next] = ["One", "Three", "Next"].map(|label| around(&layout, label).rect);
        let (between, below) = (three[0][1] - one[1][1], next[0][1] - three[1][1]);
        assert!(between > 0.0 && below > 1.25 * between, "{between} {below}");
    }

    /// There is nothing below what the last section holds: a scroll would go on for it alone.
    #[test]
    fn the_last_section_ends_with_what_it_holds() {
        let open = view::accordion().section("Color", true, view::button("Oak", ()).into(), ()).build();
        let layout = laid_out(&document(view::column().child(open).button("Next", ())));
        let [oak, next] = ["Oak", "Next"].map(|label| around(&layout, label).rect);
        assert!(near(oak[1][1], next[0][1]), "{oak:?} {next:?}");
    }

    fn planets() -> Tree<&'static str> {
        let moons = ["Io", "Europa"].map(|name| view::tree_item(name, name).selected(name == "Io"));
        let planets = [
            view::tree_item("Earth", "Earth").children([view::tree_item("Moon", "Moon")]),
            view::tree_item("Jupiter", "Jupiter").expanded(true).children(moons),
        ];
        view::tree().node(view::tree_item("Sun", "Sun").expanded(true).children(planets))
    }

    /// A tree goes in a chevron's width a level, under what is expanded alone; each row is
    /// pressed as itself, and the selected one is chosen.
    #[test]
    fn a_tree_goes_in_by_its_levels() {
        let mut app = Used::new(|| planets().build());
        let names = ["Sun", "Earth", "Jupiter", "Io", "Europa"];
        let [sun, earth, jupiter, io, europa] = names.map(|name| rect_of(&app.layout, name)[0][0]);
        let level = earth - sun;
        assert!(level > EM && near(jupiter, earth) && near(io - jupiter, level) && near(europa, io));
        assert_eq!(names.map(|name| around(&app.layout, name).rect[1][0]), [WIDTH; 5]);
        let view = app.view();
        assert_eq!((icons(&view, Icon::ChevronRight).len(), icons(&view, Icon::ChevronDown).len()), (1, 2));
        assert_eq!(accented(&view), around(&app.layout, "Io").rect);
        assert_eq!([0, 1, 2, 3, 4].map(|row| app.press(row)), names.map(Some));
    }

    /// Rows can be read, open, closed, chosen or with nothing in them, and disabled.
    #[test]
    fn folds_can_be_read() {
        let section =
            view::accordion().section("a", true, view::text("b"), ()).section("c", false, view::text("d"), ());
        let tree = view::tree().node(
            view::tree_item("e", ()).expanded(true).selected(true).children([view::tree_item("f", ()).selected(true)]),
        );
        let mut document = document(view::column().child(section.build()).child(tree.build()));
        assert_document_readable(&document);
        // The selected row of the tree, and the open one of the accordion.
        for row in [[1, 0, 0], [0, 0, 0]] {
            let row = row.into_iter().fold(&mut *document.root, |node, at| &mut node.children[at]);
            row.props.insert("disabled".into(), Value::Bool(true));
        }
        assert_document_readable(&document);
    }

    /// A tree deeper than what is laid out is left out from there on, and what comes after
    /// it is not.
    #[test]
    fn a_tree_is_followed_only_so_deep() {
        let deepest = view::tree_item("x", ());
        let item = (0..60).fold(deepest, |item, _| view::tree_item("x", ()).expanded(true).children([item]));
        let mut document = document(view::column());
        let tree = s4_rui::View::new(view::tree().node(item).build()).into_protocol();
        document.root.children = vec![tree, s4_rui::View::new(view::text::<()>("after")).into_protocol()];
        let layout = laid_out(&document);
        assert!(drawn(&layout, None).cut());
        assert!(rect_of(&layout, "after")[1][0] > 0.0);
    }
}
