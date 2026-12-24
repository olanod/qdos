//! The icons that an app has before its texts, by the names S4 has for them. Each is a character
//! of the text it is in, so that it is in its size and its role, and moves, wraps and is cut
//! with it.

use std::borrow::Cow;

use s4_protocol::WidgetInstance;

use super::Props;
use crate::Icon;

/// A label's `text` after the icon `name`, which stays with its first word: the text alone if the
/// name is not one of S4's.
pub(super) fn after<'a>(name: Option<&str>, text: &'a str) -> Cow<'a, str> {
    match name.and_then(named) {
        Some(icon) if text.is_empty() => icon.sign().to_string().into(),
        Some(icon) => format!("{}\u{A0}{text}", icon.sign()).into(),
        None => text.into(),
    }
}

/// The label of `node`, a button, after its icon; or the icon alone, if the app says so and there
/// is one.
pub(super) fn label(node: &WidgetInstance) -> Cow<'_, str> {
    let (icon, label) = (node.text("icon"), node.text("label").unwrap_or_default());
    match icon.and_then(named) {
        Some(icon) if node.flag("icon-only") == Some(true) => icon.sign().to_string().into(),
        _ => after(icon, label),
    }
}

/// What `node`, a text, says, after its icon.
pub(super) fn text(node: &WidgetInstance) -> Cow<'_, str> {
    after(node.text("icon"), node.text("text").unwrap_or_default())
}

/// The icon that S4 calls `name`.
fn named(name: &str) -> Option<Icon> {
    Some(match name {
        "home" => Icon::Home,
        "back" => Icon::Back,
        "forward" => Icon::Forward,
        "menu" => Icon::Menu,
        "more" => Icon::More,
        "search" => Icon::Search,
        "settings" => Icon::Settings,
        "help" => Icon::Help,
        "add" => Icon::Plus,
        "remove" => Icon::Minus,
        "close" => Icon::Cross,
        "check" => Icon::Check,
        "edit" => Icon::Edit,
        "delete" => Icon::Delete,
        "copy" => Icon::Copy,
        "share" => Icon::Share,
        "send" => Icon::Send,
        "undo" => Icon::Undo,
        "refresh" => Icon::Refresh,
        "download" => Icon::Download,
        "upload" => Icon::Upload,
        "play" => Icon::Play,
        "pause" => Icon::Pause,
        "stop" => Icon::Stop,
        "person" => Icon::Person,
        "people" => Icon::People,
        "chat" => Icon::Chat,
        "mail" => Icon::Mail,
        "calendar" => Icon::Calendar,
        "clock" => Icon::Clock,
        "folder" => Icon::Folder,
        "file" => Icon::File,
        "picture" => Icon::Picture,
        "chart" => Icon::Chart,
        "code" => Icon::Code,
        "map" => Icon::Map,
        "link" => Icon::Link,
        "lock" => Icon::Lock,
        "bell" => Icon::Bell,
        "star" => Icon::Star,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use s4_protocol::{Icon as Named, Value, WidgetInstance};
    use s4_rui::{ListItem, MenuItem, TableCell, TableRow, Tabs, view};

    use super::named;
    use crate::{Icon, Rect, glyph, view::testing::*};

    /// S4's icons, each another one, of which the atlas has the glyph.
    #[test]
    fn every_name_is_an_icon() {
        let mut signs: Vec<_> = Named::ALL.iter().map(|icon| named(icon.name()).expect(icon.name()).sign()).collect();
        assert!(signs.iter().all(|&sign| glyph(sign).c == sign));
        signs.sort_unstable();
        signs.dedup();
        assert_eq!(signs.len(), Named::ALL.len());
    }

    /// Every text and every button, whatever they are in, has its icon before what it says; and a name
    /// that is none of S4's leaves that alone.
    #[test]
    fn an_icon_is_before_its_text() {
        fn name(node: &mut WidgetInstance, icon: &str) {
            if ["s4.text", "s4.button"].contains(&node.kind.as_str()) {
                node.props.insert("icon".into(), Value::Text(icon.into()));
            }
            node.children.iter_mut().for_each(|child| name(child, icon));
        }
        let page = view::column()
            .text("a text")
            .child(view::alert("a body").icon(view::text("")))
            .child(view::link("a link", "s4:/link"))
            .button("a button", ())
            .child(view::list(vec![ListItem::new("a row")], |_| ()))
            .child(view::menu("Menu", vec![MenuItem::item("an item")], |_| ()))
            .child(view::select(["an option"], 0, false, |_| ()))
            .child(view::segmented(["a segment"], 0, |_| ()))
            .child(view::table(vec!["Column"], vec![TableRow::new(vec![TableCell::text("a cell")])], |_| (), |_| ()))
            .child(view::accordion().section("a section", false, view::text("what it holds"), ()))
            .child(view::breadcrumb("a crumb", ()))
            .child(view::steps(0).step("a step", ()));
        let mut root = s4_rui::View::new(page).into_protocol();
        let plain = laid_out(&committed(root.clone()));
        name(&mut root, "no-such-icon");
        assert_eq!(texts(&laid_out(&committed(root.clone()))), texts(&plain));
        name(&mut root, "bell");
        let bell = |text: &str| match text {
            "Menu" | "Column" | "1" => text.into(),
            "" => Icon::Bell.sign().to_string(),
            _ => format!("{}\u{A0}{text}", Icon::Bell.sign()),
        };
        let said: Vec<_> = texts(&plain).into_iter().map(bell).collect();
        assert_eq!(texts(&laid_out(&committed(root))), said);
    }

    /// A tab has its own icon, or none.
    #[test]
    fn tabs_have_an_icon_each() {
        let tabs = |icons: &[Option<Named>]| {
            let tabs: Tabs<()> = view::tabs(vec!["Beds", "Pots"], 0, view::text("Peas"), |_| ());
            laid_out(&document(tabs.icons(icons.iter().copied()).build()))
        };
        assert_eq!(texts(&tabs(&[])), ["Beds", "Pots", "Peas"]);
        let map = format!("{}\u{A0}Pots", Icon::Map.sign());
        assert_eq!(texts(&tabs(&[None, Some(Named::Map)])), ["Beds", &map, "Peas"]);
    }

    /// A button shows its icon alone, in a round one, if the app says so; but its label if there is no
    /// such icon.
    #[test]
    fn a_button_may_be_its_icon_alone() {
        let page = |icon: &str| {
            let button = view::button("Save", ()).icon(Named::Download).icon_only();
            let mut root = s4_rui::View::new(view::column().child(view::row().child(button))).into_protocol();
            root.children[0].children[0].props.insert("icon".into(), Value::Text(icon.into()));
            laid_out(&committed(root))
        };
        let (layout, sign) = (page("download"), Icon::Download.sign().to_string());
        assert_eq!(texts(&layout), [&sign]);
        let [[left, top], [right, bottom]] = around(&layout, &sign).rect;
        assert!(near(right - left, ROW) && near(bottom - top, ROW));
        assert_eq!(texts(&page("no-such-icon")), ["Save"]);
    }

    /// An icon is drawn as its text is: in its role, an em of its size a side, its middle that of the
    /// line, clear of the first letter.
    #[test]
    fn an_icon_looks_as_its_text() {
        let layout = laid_out(&document(view::column().padding(1.0).child(view::text("I").icon(Named::Stop))));
        let view = drawn(&layout, None);
        let ink = &level(&view).ink;
        let [icon, letter] = &ink[ink.len() - 2..] else { panic!("{ink:?}") };
        assert_eq!(icon.color, letter.color);
        // Without the field around the shapes, 7 of 48 texels to an em.
        let inside = |[from, to]: Rect| [from.map(|at| at + 7.0 / 48.0 * EM), to.map(|at| at - 7.0 / 48.0 * EM)];
        let ([from, to], [letter, _]) = (inside(icon.rect), inside(letter.rect));
        assert!(near(to[0] - from[0], EM) && near(to[1] - from[1], EM) && to[0] < letter[0], "{from:?} {to:?}");
        assert!(near((from[1] + to[1]) / 2.0, 1.5 * LINE), "{from:?} {to:?}");
    }
}
