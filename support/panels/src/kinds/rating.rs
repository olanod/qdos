//! `s4.rating`: as many stars as there may be, the given ones filled, between a − and a +.
//! The stars only show.

use s4_protocol::WidgetInstance;
use taffy::{FlexWrap, Style};

use super::{Props, looks::*};
use crate::{
    Icon, Role,
    layout::{At, Item, Tree, What},
    press::Step,
};

/// The most stars S4 lets a rating have.
const MOST: u64 = 10;
/// How large a star is, in ems.
const STAR: f32 = 1.75;

impl Tree {
    pub(super) fn rating(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let star = STAR * self.metrics.em;
        let [value, max] = ["value", "max"].map(|name| node.count(name).unwrap_or_default().min(MOST));
        let step = Step::count("s4.select", max);
        let root = Item { value: Some((step.by, Some(value as f64))), ..Item::new(Some(node.id), ROOM) };
        let inside = self.add(root, self.stepped_row(star, node.layout, at), at)?;
        self.stepped(node.id, step, [Icon::Minus, Icon::Plus], false, inside, |tree| {
            let style = Style { flex_wrap: FlexWrap::Wrap, ..Style::default() };
            let stars = tree.group(style, inside)?;
            (1..=max).try_for_each(|nth| {
                let [empty, full] = [(Icon::Star, Role::Muted), (Icon::StarFull, Role::Accent)];
                let look = |(icon, role)| What::Icon(icon, role);
                let item = Item::turned(look(empty), look(full), nth as f64..=f64::INFINITY);
                tree.add(item, square(star), stars).map(drop)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::view;

    use super::*;
    use crate::{View, view::testing::*};

    /// How many stars are filled, and how many are not.
    fn stars(view: &View) -> [usize; 2] {
        [Icon::StarFull, Icon::Star].map(|icon| icons(view, icon).len())
    }

    /// − and + take and give a star, which shows at once, down to none and up to all.
    #[test]
    fn a_press_gives_a_star() {
        let [less, more] = [0, 1];
        let mut app = Used::new(|| view::rating(3, 1, |stars| stars));
        assert_eq!(stars(&app.view()), [1, 2]);
        assert_eq!([more, more, more].map(|target| app.press(target)), [Some(2), Some(3), None]);
        assert_eq!(stars(&app.view()), [3, 0]);
        assert_eq!([less; 4].map(|target| app.press(target)), [Some(2), Some(1), Some(0), None]);
        assert_eq!(stars(&app.view()), [0, 3]);
    }

    /// The stars can be read, filled or not.
    #[test]
    fn a_rating_can_be_read() {
        assert_readable(view::rating(5, 3, |_| ()));
    }
}
