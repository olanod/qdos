//! The icons that an app has before its texts and its labels, by the names S4 has for them.

use s4_protocol::{CrossAlign, WidgetInstance};

use super::{Props, looks::varied};
use crate::{
    Icon, Role,
    layout::{Text, Tree, What},
};

impl Tree {
    /// What `node`, a text or a button, says, after its icon, if it has one, as its variant has a
    /// text of `size` and `role`. A button that is to show its icon alone says nothing, unless it
    /// has none.
    pub(super) fn said(&mut self, node: &WidgetInstance, size: f32, role: Role, align: Option<CrossAlign>) -> What {
        let icon = of(node);
        let quiet = icon.is_some() && node.flag("icon-only") == Some(true);
        let says = node.text("text").or_else(|| node.text("label")).filter(|_| !quiet);
        let (size, role, weight) = varied(node, size, role);
        let text = self.bounded(says.unwrap_or_default());
        What::Text(Text { icon, weight, ..Text::new(text, size, role, align) })
    }

    /// `text` after `icon`, if there is one.
    pub(super) fn after(&mut self, icon: Option<Icon>, text: &str, size: f32, role: Role) -> What {
        What::Text(Text { icon, ..Text::new(self.bounded(text), size, role, None) })
    }
}

/// The icon that `node` names, if there is such a one.
pub(super) fn of(node: &WidgetInstance) -> Option<Icon> {
    named(node.text("icon")?)
}

/// The icon that S4 calls `name`.
pub(super) fn named(name: &str) -> Option<Icon> {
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
        "moon" => Icon::Moon,
        "wifi" => Icon::Wifi,
        "wifi-off" => Icon::WifiOff,
        // S4 has no words for these.
        "qdos.cut" => Icon::Cut,
        "qdos.paste" => Icon::Paste,
        "qdos.select-all" => Icon::SelectAll,
        "sound" => Icon::Sound,
        "sound-off" => Icon::SoundOff,
        "microphone" => Icon::Microphone,
        "microphone-off" => Icon::MicrophoneOff,
        "power" => Icon::Power,
        "battery" => Icon::Battery,
        "globe" => Icon::Globe,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use s4_protocol::{Icon as Named, Value, WidgetInstance};
    use s4_rui::{ListItem, MenuItem, TableCell, TableRow, Tabs, view};

    use super::named;
    use crate::{Icon, Quad, Rect, Role, layout::Layout, measure, view::testing::*};

    /// The texts of `layout`, each with its icon.
    fn with_icons(layout: &Layout) -> Vec<(Option<Icon>, &str)> {
        layout.items.iter().filter_map(|item| item.what.text()).map(|text| (text.icon, text.text.as_str())).collect()
    }

    /// Each of S4's names is an icon, and each another one.
    #[test]
    fn every_name_is_an_icon() {
        let icons: Vec<_> = Named::ALL.iter().map(|icon| named(icon.name()).unwrap()).collect();
        for (at, icon) in icons.iter().enumerate() {
            assert!(!icons[..at].contains(icon), "{icon:?}");
        }
    }

    /// Every text and every button, whatever they are in, has its icon; and a name that is none of
    /// S4's leaves it as it is.
    #[test]
    fn an_icon_is_before_its_text() {
        fn name(node: &mut WidgetInstance, icon: &str) {
            if ["s4.text", "s4.button"].contains(&node.kind.as_str()) {
                node.props.insert("icon".into(), Value::Text(icon.into()));
            }
            node.children.iter_mut().for_each(|child| name(child, icon));
        }
        let cells = vec![TableRow::new(vec![TableCell::text("what is in a cell")])];
        let table = view::table(vec!["Column"], cells, |_| (), |_| ()).build();
        let page = view::column()
            .text("a text")
            .child(view::alert("a body").icon(view::text("")))
            .child(view::link("a link", "s4:/link"))
            .button("a button", ())
            .child(view::list(vec![ListItem::new("a row")], |_| ()))
            .child(view::menu("Menu", vec![MenuItem::item("an item")], |_| ()))
            .child(view::select(["an option"], 0, false, |_| ()))
            .child(view::segmented(["a segment"], 0, |_| ()))
            .child(view::row().child(table))
            .child(view::accordion().section("a section", false, view::text("what it holds"), ()))
            .child(view::breadcrumb("a crumb", ()))
            .child(view::steps(0).step("a step", ()));
        let mut root = s4_rui::View::new(page).into_protocol();
        let plain = laid_out(&committed(root.clone()));
        name(&mut root, "no-such-icon");
        assert_eq!(with_icons(&laid_out(&committed(root.clone()))), with_icons(&plain));
        name(&mut root, "bell");
        let bell = |text| (Some(Icon::Bell).filter(|_| !["Menu", "Column", "1"].contains(&text)), text);
        let named = laid_out(&committed(root));
        assert_eq!(with_icons(&named), texts(&plain).into_iter().map(bell).collect::<Vec<_>>());
        // Each has the room for it.
        assert!(named.items.iter().filter_map(|item| item.what.text()).all(|text| text.lines.len() == 1));
    }

    /// A tab has its own icon, or none.
    #[test]
    fn tabs_have_an_icon_each() {
        let tabs = |icons: &[Option<Named>]| {
            let tabs: Tabs<()> = view::tabs(vec!["Beds", "Pots"], 0, view::text("Peas"), |_| ());
            laid_out(&document(tabs.icons(icons.iter().copied()).build()))
        };
        assert_eq!(with_icons(&tabs(&[])), [(None, "Beds"), (None, "Pots"), (None, "Peas")]);
        let icons = [None, Some(Named::Map)];
        assert_eq!(with_icons(&tabs(&icons)), [(None, "Beds"), (Some(Icon::Map), "Pots"), (None, "Peas")]);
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
        let layout = page("download");
        assert_eq!(with_icons(&layout), [(Some(Icon::Download), "")]);
        let [[left, top], [right, bottom]] = around(&layout, "").rect;
        assert!(near(right - left, ROW) && near(bottom - top, ROW));
        assert_eq!(with_icons(&page("no-such-icon")), [(None, "Save")]);
    }

    /// An icon is drawn as its text is: in its role, as high as its size, beside the middle of its
    /// first line, a space before that; and what is after it goes on under it.
    #[test]
    fn an_icon_looks_as_its_text() {
        let words = "Peas are sown in rows, a hand apart, once the soil is warm";
        for (wide, lines) in [(20.0, 3.0), (40.0, 2.0)] {
            let text = view::text(words).icon(Named::Stop).width_units(wide);
            let layout = laid_out(&document(view::column().child(text)));
            let view = drawn(&layout, None);
            let [[_, _], [_, bottom]] = rect_of(&layout, words);
            assert!(near(bottom, lines * LINE), "{bottom}");
            let ink = &level(&view).ink;
            let at = ink.iter().position(|quad| quad.uv == Icon::Stop.uv()).unwrap();
            let [icon, first, rest @ ..] = &ink[at..] else { panic!("{ink:?}") };
            assert!(near(icon.rect[0][0], 0.0) && near(icon.rect[1][0], EM));
            assert!(near(icon.rect[0][1], (LINE - EM) / 2.0) && near(icon.rect[1][1], (LINE + EM) / 2.0));
            assert!([icon.color, first.color].iter().all(|&color| color == Role::Text.color()));
            let alone = crate::quads("P", EM, [EM * (1.0 + measure(" ")), 0.0], icon.color).next().unwrap();
            assert_eq!(first.rect, alone.rect);
            let left = |quad: &Quad| quad.rect[0][0];
            assert!(rest.iter().any(|quad| quad.rect[0][1] > LINE && left(quad) < left(first)), "{rest:?}");
            let right = |[_, [right, _]]: Rect| right <= wide as f32 * CH + 1.0;
            assert!(rest.iter().all(|quad| right(quad.rect)), "{rest:?}");
        }
    }

    /// In a box forced too narrow for an icon and the first word, the word goes under the icon, whole if
    /// a line of its own holds it.
    #[test]
    fn a_word_too_wide_beside_its_icon_goes_under_it() {
        for (word, says) in [("Beans", vec!["", "Beans", "grow"]), ("Peppercorns", vec!["Pepp", "ercorns", "grow"])] {
            let text = view::text(format!("{word} grow")).icon(Named::Stop).width_units(6.0);
            let layout = laid_out(&document(view::column().child(text)));
            let text = layout.items.iter().find_map(|item| item.what.text()).unwrap();
            let lines: Vec<_> = (0..).map_while(|line| text.line(line)).collect();
            assert_eq!(lines, says);
        }
    }

    /// No character of a text shows an icon, whoever gives it: those that S4's own client has its icons
    /// as, and all that are left to whoever uses them, show as any other that is unknown.
    #[test]
    fn no_character_is_an_icon() {
        assert!(('\u{E000}'..='\u{F8FF}').all(|c| *crate::glyph(c) == crate::font::REPLACEMENT));
    }
}
