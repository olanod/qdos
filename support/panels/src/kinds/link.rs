//! `s4.text` with an address, `href`, or that names a command: a link, a text to press, in the
//! accent and with a chevron after it, so that it is not told by its colour alone. Pressed, it
//! sends the app the address, as S4's own client does, or runs the command. One
//! that is disabled is faint, as is one with no address whose command is.

use s4_protocol::{CrossAlign, WidgetInstance};
use taffy::{AlignItems, JustifyContent};

use super::{Props, looks::*};
use crate::{
    Icon, Part, Role,
    layout::{At, Item, Surface, Tree, What},
    press::{Does, Press},
};

impl Tree {
    pub(super) fn link(&mut self, node: &WidgetInstance, does: Does, at: At) -> Option<()> {
        let link = What::Box(Surface { radius: CONTROL_RADIUS * self.metrics.line, ..Surface::default() });
        let disabled = self.is_disabled(node);
        let press = (!disabled).then(|| Press::new(node.id, Part::Whole, does));
        let role = if disabled { Role::Faint } else { Role::Accent };
        let mut style = at.hug(self.control(node.layout, at));
        // As a text's lines do, it goes over in the room there is: in its box, or else with it.
        let over = match node.layout.align {
            Some(CrossAlign::Center) => Some((AlignItems::CENTER, JustifyContent::CENTER)),
            Some(CrossAlign::End) => Some((AlignItems::FLEX_END, JustifyContent::FLEX_END)),
            _ => None,
        };
        if let Some((with, within)) = over {
            // Where `hug` has the box only as wide as its text, the box goes over.
            if style.align_self.is_some() && style.size.width.is_auto() {
                style.align_self = Some(with);
            }
            style.justify_content = style.justify_content.or(Some(within));
        }
        let inside = self.add(Item { press, ..Item::new(Some(node.id), link) }, style, at)?;
        let size = at.size * self.metrics.em;
        let text = self.aligned(node.text("text").unwrap_or_default(), size, role, node.layout.align);
        self.part(text, inside)?;
        self.icon(What::Icon(Icon::ChevronRight, role), size, inside)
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

    /// One that is centred, or at the end, is so in the room there is, whether its box is as
    /// wide as the app says or as its text.
    #[test]
    fn a_link_is_aligned() {
        let link = |align| view::link::<()>("Packing", "s4:/packing").align(align);
        let middle = |link: s4_rui::Node<()>| {
            let layout = laid_out(&document(view::column().child(link)));
            let ([left, _], icon) = (rect_of(&layout, "Packing"), layout.items.last().unwrap().rect);
            (left[0] + icon[1][0]) / 2.0
        };
        assert!(near(middle(link(CrossAlign::Center)), WIDTH / 2.0));
        assert!(near(middle(link(CrossAlign::Center).width_units(20.0)), 160.0));
        let (start, end) = (middle(link(CrossAlign::Start)), middle(link(CrossAlign::End)));
        assert!(near(start, middle(view::link("Packing", "s4:/packing"))) && near(end, WIDTH - start), "{start} {end}");
    }

    /// Pressed, it sends its address; disabled, it is faint, and no target.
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
        assert_eq!(marks(&layout), [Mark::Text("Packing", Role::Faint), Mark::Icon(Icon::ChevronRight, Role::Faint)]);
        assert!(drawn(&layout, None).targets().is_empty());
    }
}
