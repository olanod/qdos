//! `s4.pagination`: the pages by number, the one shown chosen as in the other choices,
//! between a ‹ and a ›. Of more than seven, the first, the last and those around the one
//! shown are there, always as many and as wide, so that a › pressed again and again stays
//! where it is; the "…" for the others has a ring while the page gone to is one of them. A gap
//! that the app gives is dropped, as crumbs and steps drop theirs: there is as much between two,
//! both ways, as the focus's ring needs.

use std::ops::RangeInclusive;

use s4_protocol::{LayoutSpec, WidgetInstance};
use taffy::{Dimension, FlexDirection, FlexWrap, Style};

use super::{Props, choice::Choice, looks::*};
use crate::{
    Icon, Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
    measure,
    press::Step,
};

/// How many pages are there at most, with what is left out.
const SHOWN: u64 = 7;

impl Tree {
    pub(super) fn pagination(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, em, .. } = self.metrics;
        let choice = Choice::new(node, "page", "page");
        let [page, pages] = ["page", "pages"].map(|name| node.count(name).unwrap_or_default());
        let last = pages.saturating_sub(1);
        let radius = CONTROL_RADIUS * line;
        let step = Step::count("page", last);
        let style = Style {
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            gap: gap(APART * ch, APART * ch),
            ..self.style(node.layout, at)
        };
        let inside = self.add(choice.all(ROOM), style, at)?;
        let mut style = self.control(LayoutSpec::default(), inside);
        let beside = NARROW_BESIDE * ch;
        style.padding = padding(beside, 0.0);
        let widest = measure(&pages.to_string()) * em + 2.0 * beside;
        style.size.width = Dimension::length(widest.max(CONTROL_LINES * line));
        self.stepped(node.id, step, [Icon::ChevronLeft, Icon::ChevronRight], false, inside, |tree| {
            shown(page.min(last), pages).into_iter().try_for_each(|range| {
                let (from, to) = range.into_inner();
                let (item, label, role) = if from == to {
                    (choice.one(from, radius), from.saturating_add(1).to_string(), Role::Text)
                } else {
                    // Around it while the page gone to is one of these, until the app shows it.
                    let ring = What::Box(Surface { border: Some(Role::Accent), radius, ..Surface::default() });
                    (Item::turned(ROOM, ring, from as f64..=to as f64), "…".into(), Role::Muted)
                };
                let label = tree.text(&label, em, role);
                tree.labelled(item, label, style.clone(), inside).map(drop)
            })
        })
    }
}

/// The pages from the first to the last, each alone, or those that are left out together.
fn shown(page: u64, pages: u64) -> Vec<RangeInclusive<u64>> {
    if pages <= SHOWN {
        return (0..pages).map(|nth| nth..=nth).collect();
    }
    let last = pages - 1;
    // Those between the first and the last, `page` in their middle where it can be; the one
    // at either end stands for all from there on.
    let around = SHOWN - 3;
    let from = page.saturating_sub(around / 2).max(1).min(last - 1 - around);
    let to = from + around;
    let alone = (from + 1..to).map(|nth| nth..=nth);
    [0..=0, 1..=from].into_iter().chain(alone).chain([to..=last - 1, last..=last]).collect()
}

#[cfg(test)]
mod tests {
    use s4_rui::view;

    use crate::{Rect, view::testing::*};

    fn pager(pages: u32, page: u32) -> Used<u32> {
        Used::new(move || view::pagination(pages, page, |page| page))
    }

    /// All pages of a few are there, and of many the first, the last and those around the
    /// one shown, as many wherever it is.
    #[test]
    fn many_pages_are_left_out() {
        for (pages, page, there) in [
            (0, 0, ""),
            (1, 0, "1"),
            (7, 3, "1 2 3 4 5 6 7"),
            (8, 0, "1 2 3 4 5 … 8"),
            (8, 4, "1 … 4 5 6 7 8"),
            (20, 3, "1 2 3 4 5 … 20"),
            (20, 4, "1 … 4 5 6 … 20"),
            (20, 19, "1 … 16 17 18 19 20"),
        ] {
            assert_eq!(texts(&pager(pages, page).layout).join(" "), there, "{page} of {pages}");
        }
    }

    /// Pages there is no room for go under the first, as far from those as from each other.
    #[test]
    fn pages_that_wrap_are_as_far_under_as_beside() {
        let pages = view::pagination(20, 9, |_| ()).width_units(20.0);
        let layout = laid_out(&document(view::column().child(pages)));
        let boxes: Vec<_> = layout.items.iter().filter(|item| item.press.is_some()).map(|item| item.rect).collect();
        let [first, second] = [boxes[0], boxes[1]];
        let under = boxes.iter().find(|page| page[0][1] > first[0][1]).unwrap();
        let apart = second[0][0] - first[1][0];
        assert!(apart > 0.0 && near(under[0][1] - first[1][1], apart), "{boxes:?}");
    }

    /// A number pressed is chosen at once, and ‹ and › go a page from there; at an end they
    /// send nothing.
    #[test]
    fn a_press_goes_to_a_page() {
        let mut app = pager(3, 1);
        let [back, first, last, on] = [0, 1, 3, 4];
        assert_eq!(accented(&app.view()), around(&app.layout, "2").rect);
        assert_eq!([on, on, first].map(|target| app.press(target)), [Some(2), None, Some(0)]);
        assert_eq!(accented(&app.view()), around(&app.layout, "1").rect);
        assert_eq!([back, last, back].map(|target| app.press(target)), [None, Some(2), Some(1)]);
    }

    /// A page gone to that is left out is one of a "…", which says so until the app shows the
    /// page, or refuses to.
    #[test]
    fn a_page_left_out_is_gone_to() {
        let mut app = pager(20, 3);
        let on = app.view().targets().len() - 1;
        assert_eq!([on; 2].map(|on| app.press(on)), [Some(4), Some(5)]);
        for (events, chosen) in [(1, "…"), (2, "4")] {
            app.refuse(events);
            assert_eq!(accented(&app.view()), around(&app.layout, chosen).rect);
        }
    }

    /// › stays where it is as the pages go by.
    #[test]
    fn what_is_pressed_stays_in_its_place() {
        let on = |page| -> Option<Rect> { pager(20, page).view().targets().last().unwrap().1 };
        assert!(on(0).is_some() && (1..20).all(|page| on(page) == on(0)));
    }

    /// More pages than can be counted are drawn all the same.
    #[test]
    fn senseless_pages_are_drawn() {
        for [page, pages] in [[u64::MAX, u64::MAX], [u64::MAX - 1, u64::MAX], [u64::MAX, 0], [9, 8]] {
            let mut document = document(view::pagination(1, 0, |_| ()));
            for (name, count) in [("page", page), ("pages", pages)] {
                document.root.props.insert(name.into(), count.into());
            }
            let layout = laid_out(&document);
            let view = drawn(&layout, None);
            assert_in_panel(&view);
            assert_eq!(texts(&layout).last().copied().unwrap_or("0"), pages.to_string());
            assert!(view.targets().len() >= 2 && view.targets().iter().all(|(_, shown)| shown.is_some()));
        }
    }

    /// The numbers, what is left out, ‹ and › can be read.
    #[test]
    fn pagination_can_be_read() {
        assert_readable(view::column().child(view::pagination(20, 0, |_| ())).child(view::pagination(20, 19, |_| ())));
    }
}
