//! `s4.tabs`: its labels beside each other over a line, each after its icon if the app names one,
//! and with a × at its end if tabs can be closed, and under the line the panel of the active one,
//! once the app sends it.

use std::iter;

use s4_protocol::{LayoutSpec, WidgetInstance};
use taffy::{FlexDirection, FlexWrap, LengthPercentage, Style};

use super::{
    Props,
    choice::{Choice, chosen},
    icons,
    looks::*,
};
use crate::{
    Icon, Part, Role,
    layout::{At, Item, Metrics, Surface, Tree, What},
    press::{Does, Press},
};

impl Tree {
    pub(super) fn tabs(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let Metrics { ch, line, em, .. } = self.metrics;
        let choice = Choice::new(node, "select", "active");
        let radius = CONTROL_RADIUS * line;
        let closable = node.flag("closable") == Some(true);
        let mut style = self.style(node.layout, at);
        style.gap.height = LengthPercentage::length(BY_LINE * line);
        let inside = self.add(choice.all(ROOM), style, at)?;
        let style = Style {
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            // A × is nearer its own label than the next one.
            gap: gap(if closable { 2.0 } else { 1.0 } * ch, 0.0),
            flex_shrink: 0.0,
            ..Style::default()
        };
        let strip = self.group(style, inside)?;
        let cross = |role| What::Icon(Icon::Cross, role);
        // As many as the labels, if there are any.
        let icons = node.texts("icons").map(Some).chain(iter::repeat(None));
        (0..).zip(node.texts("labels")).zip(icons).try_for_each(|((index, label), icon)| {
            let mut style = self.control(LayoutSpec::default(), strip);
            if closable {
                // The × is as high as the tab, and at its end.
                style.padding = taffy::Rect { left: style.padding.left, ..padding(0.0, 0.0) };
            }
            let label = self.after(icon.and_then(icons::named), label, em, Role::Text, None);
            let tab = self.labelled(choice.beside(index, radius), label, style, strip)?;
            if closable {
                let press = Press::new(node.id, Part::Close(index), Does::Choose("close"));
                let close =
                    Item { press: Some(press), ..Item::new(None, What::Box(Surface { radius, ..Surface::default() })) };
                self.icon_control(close, chosen(index, cross(Role::Muted), cross(Role::Text)), tab)?;
            }
            Some(())
        })?;
        self.line(None, inside)?;
        self.children(node, inside)
    }
}

#[cfg(test)]
mod tests {
    use s4_rui::{Tabs, view};

    use crate::{Kept, Key, Part, view::testing::*};

    #[derive(Clone, Debug, PartialEq)]
    enum Tab {
        Select(u32),
        Close(u32),
    }

    fn tabs() -> Tabs<Tab> {
        view::tabs(vec!["Body", "Parts"], 1, view::text("What it is made of"), Tab::Select)
    }

    /// The labels go across, over the panel, and the one pressed is the active one, at once.
    #[test]
    fn tabs_are_over_their_panel() {
        let mut app = Used::new(|| view::column().child(tabs().build()));
        let [body, parts] = ["Body", "Parts"].map(|name| around(&app.layout, name).rect);
        assert!(body[0] == [0.0; 2] && body[1][0] < parts[0][0] && parts[1][1] == ROW, "{body:?} {parts:?}");
        assert!(rect_of(&app.layout, "What it is made of")[0][1] > ROW);
        assert_eq!(accented(&app.view()), parts);
        assert_eq!([1, 0].map(|target| app.press(target)), [Some(Tab::Select(1)), Some(Tab::Select(0))]);
        assert_eq!(accented(&app.view()), body);
    }

    /// Each tab that can be closed has what closes it at its end, as large as a control, and
    /// pressing it does not activate the tab.
    #[test]
    fn a_tab_is_closed_at_its_end() {
        let mut app = Used::new(|| view::column().child(tabs().on_close(Tab::Close).build()));
        let [_, end] = around(&app.layout, "Body").rect;
        let [from, to] = app.view().targets()[1].1.unwrap();
        assert!(to == end && near(to[0] - from[0], ROW) && near(to[1] - from[1], ROW), "{from:?} {to:?} {end:?}");
        assert_eq!([1, 3].map(|target| app.press(target)), [Some(Tab::Close(0)), Some(Tab::Close(1))]);
        assert_eq!(accented(&app.view()), around(&app.layout, "Parts").rect);
    }

    /// Closing a tab is asked at once and not kept, as another may be at its index later; the
    /// tab chosen is kept.
    #[test]
    fn a_close_is_not_kept() {
        let layout =
            laid_out(&document(view::tabs(vec!["a", "b"], 1, view::text("c"), |_| ()).on_close(|_| ()).build()));
        let mut kept = Kept::default();
        let targets = layout.draw(&mut kept).targets().to_vec();
        for (part, asked) in [(Part::Close(0), true), (Part::Item(0), false)] {
            kept.focus_on(targets.iter().map(|&(target, _)| target).find(|target| target.part == part));
            let view = layout.draw(&mut kept);
            assert_eq!(layout.key(&view, &mut kept, Key::Enter).is_some(), asked, "{part:?}");
        }
    }

    /// Its labels can be read, active or not, and what closes them.
    #[test]
    fn tabs_can_be_read() {
        assert_readable(view::tabs(vec!["a", "b"], 1, view::text("c"), |_| ()).on_close(|_| ()).build());
    }
}
