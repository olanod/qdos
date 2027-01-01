//! The word that the card it is in is the app's bar, `qdos.bar`: where the shell may show something else for a while,
//! as what can be done with a text that the user selected.

/// The kind of the word.
pub(super) const BAR: &str = "qdos.bar";

#[cfg(test)]
mod tests {
    use s4_protocol::Icon as Named;
    use s4_rui::{Node, extension, view};

    use crate::{Icon, View, kinds::system::tests::of, view::testing::*};

    /// The bar is the card that says so. Left out, nothing of it is drawn or pressed, but all else stays.
    #[test]
    fn a_bar_is_left_out() {
        let page = |says: bool| {
            let way = view::row().child(view::text("").icon(Named::Home)).button("Beds", ());
            let word: Option<Node<()>> = says.then(|| extension::node("qdos.bar", 1).unwrap().into());
            let way = word.into_iter().fold(way, |way, word| way.child(view::row().child(word)));
            view::column().button("Sow", ()).child(view::card().body(way))
        };
        for says in [false, true] {
            let (layout, mut kept) = of(page(says), None);
            let view = layout.draw(&mut kept);
            let card = layout.items.iter().rfind(|item| item.parent == Some(0));
            assert_eq!(view.bar(), card.map(|card| card.rect).filter(|_| says));
            let shown = |view: &View| view.targets().iter().filter(|(_, shows)| shows.is_some()).count();
            assert_eq!((shown(&view), icons(&view, Icon::Home).len()), (2, 1));
            kept.leave_out_bar(true);
            assert!(kept.changed());
            let without = layout.draw(&mut kept);
            let left = usize::from(!says);
            assert_eq!((shown(&without), icons(&without, Icon::Home).len()), (1 + left, left));
            assert_eq!((without.bar(), &without.targets()[0]), (view.bar(), &view.targets()[0]));
        }
    }
}
