//! `s4.text` with an address, `href`: a link, a text to press, in the accent and with a
//! chevron after it, so that it is not told by its colour alone. Pressed, it sends the app
//! the address, as S4's own client does; one that is disabled is but a text.

use s4_protocol::WidgetInstance;

use super::{Props, looks::*};
use crate::{
    Icon, Part, Role,
    layout::{At, Item, Surface, Tree, What},
    press::{Does, Press},
};

impl Tree {
    pub(super) fn link(&mut self, node: &WidgetInstance, href: &str, at: At) -> Option<()> {
        let link = What::Box(Surface { radius: CONTROL_RADIUS * self.metrics.line, ..Surface::default() });
        let press = Some(Press::new(node.id, Part::Whole, Does::Follow(href.into())));
        let style = at.hug(self.control(node.layout, at));
        let inside = self.add(Item { press, ..Item::new(Some(node.id), link) }, style, at)?;
        let size = at.size * self.metrics.em;
        let text = self.text(node.text("text").unwrap_or_default(), size, Role::Accent);
        self.part(text, inside)?;
        self.icon(What::Icon(Icon::ChevronRight, Role::Accent), size, inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::{UiEvent, Value};
    use s4_rui::view;

    use super::*;
    use crate::{Kept, Key, view::testing::*};

    /// A link is told from a text, and can be read.
    #[test]
    fn a_link_is_no_plain_text() {
        let page = || view::column::<()>().text("Trips").child(view::link("Packing", "s4:/packing"));
        let link = [Mark::Text("Packing", Role::Accent), Mark::Icon(Icon::ChevronRight, Role::Accent)];
        assert_eq!(marks(&laid_out(&document(page()))), [&[Mark::Text("Trips", Role::Text)][..], &link].concat());
        assert_readable(page());
    }

    /// Pressed, it sends its address; disabled, it is only a text.
    #[test]
    fn a_link_sends_its_address() {
        let mut document = document(view::link::<()>("Packing", "s4:/packing"));
        let node = document.root.id;
        let layout = laid_out(&document);
        let mut kept = Kept::default();
        let view = redrawn(&layout, Some(whole(node)), &mut kept);
        let Some(UiEvent::Action { node: from, name, value }) = layout.key(&view, &mut kept, Key::Enter) else {
            panic!("nothing sent")
        };
        assert_eq!((from, name.as_str(), value), (node, "s4.link", Value::Text("s4:/packing".into())));

        document.root.props.insert("disabled".into(), Value::Bool(true));
        let layout = laid_out(&document);
        assert_eq!(marks(&layout), [Mark::Text("Packing", Role::Faint)]);
        assert!(drawn(&layout, None).targets().is_empty());
    }
}
