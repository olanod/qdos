//! `s4.select`: a button that shows the option chosen, and opens all of them under it, as
//! a list's rows. It shows another once the app says so.
//!
//! One that is `searchable` has a field over them. While it is open, what is typed goes there, and
//! only the options that have each word of it show ([`Layout::searched`]): capitals, accents and what
//! is between the words count for nothing, as one may have said them. Enter goes to those. The app is told
//! none of it, and it is forgotten once the select closes.

use std::borrow::Cow;

use s4_protocol::WidgetInstance;

use super::Props;
use crate::{
    Kept, Layout, Role,
    layout::{At, Item, Tree, What},
    view::shifted,
};

impl Tree {
    pub(super) fn select(&mut self, node: &WidgetInstance, at: At) -> Option<()> {
        let options = || (0..).zip(&node.children);
        let index = node.count("index");
        let (em, role) = (self.metrics.em, Role::Text);
        let chosen = match options().find(|&(at, _)| Some(at) == index) {
            Some((_, option)) => self.said(option, em, role, None),
            None => self.text("", em, role),
        };
        let value = Some(("index", index.map(|index| index as f64)));
        let rows = self.opener(node, chosen, value, node.flag("searchable") == Some(true), at)?;
        options().try_for_each(|(index, option)| self.row(node, "index", option, index, rows, Self::row_text))
    }
}

impl Layout {
    /// The same, but where the user searches the rows of what `kept` has open, with only those that have
    /// what they look for, one under another. All around them stays where it is.
    pub(crate) fn searched(&self, kept: &Kept) -> Cow<'_, Layout> {
        let sought = kept.sought().and_then(|(node, sought)| {
            let is = |item: &Item| item.what == What::Scroll && item.node == Some(node);
            Some((self.items.iter().position(is)?, plain(sought)))
        });
        let Some((scroll, sought)) = sought else { return Cow::Borrowed(self) };
        let words = || sought.split(|c: char| !c.is_alphanumeric());
        let has = |row: &[Item]| {
            let text = row.iter().filter_map(|item| item.what.text()).map(|text| plain(&text.text));
            let text = text.collect::<Vec<_>>().join(" ");
            words().all(|word| text.contains(word))
        };
        // Where each item is now, or else the next that is left; and one past the last.
        let (mut items, mut now) = (Vec::new(), Vec::new());
        let rows = scroll..self.items.get(scroll).map_or(0, |scroll| scroll.end);
        let (mut gone, mut up) = (0, 0.0);
        for (at, item) in self.items.iter().enumerate() {
            now.push(items.len());
            if at < gone {
                continue;
            }
            if item.parent == Some(scroll) && !self.items.get(at..item.end).is_some_and(has) {
                (gone, up) = (item.end, up + item.rect[1][1] - item.rect[0][1]);
                continue;
            }
            let up = if rows.contains(&at) { up } else { 0.0 };
            let [rect, content] = [item.rect, item.content].map(|rect| shifted(rect, [0.0, up]));
            items.push(Item { rect, content, ..item.clone() });
        }
        now.push(items.len());
        let now = |at: usize| now.get(at).copied().unwrap_or(at);
        for item in &mut items {
            (item.parent, item.end) = (item.parent.map(now), now(item.end));
        }
        Cow::Owned(Layout { items, shares: self.shares.clone(), swipes: self.swipes.clone(), ..*self })
    }
}

/// `text` in small letters without their signs, be those of the letter, for each that a panel shows, or
/// after it. A letter of its own, as ß, stays.
fn plain(text: &str) -> String {
    let letters = text.chars().flat_map(char::to_lowercase).filter(|c| !matches!(c, '\u{300}'..='\u{36F}'));
    letters
        .map(|c| match c {
            'à'..='å' | 'ª' => 'a',
            'ç' => 'c',
            'è'..='ë' => 'e',
            'ì'..='ï' => 'i',
            'ñ' => 'n',
            'ò'..='ö' | 'ø' | 'º' => 'o',
            'ù'..='ü' => 'u',
            'ý' | 'ÿ' => 'y',
            c => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use s4_rui::{Node, view};

    use super::plain;
    use crate::{Icon, Key, Part, Said, Target, font, view::testing::*};

    fn soils(index: u32) -> Node<u32> {
        view::select(["Clay", "Loam", "Sand", "Peat", "Chalk", "Silt"], index, false, |index| index)
    }

    /// A select shows the option chosen alone until it is pressed; then all of them, the
    /// focus on that one, which has the check; and the one pressed is what the app is told.
    #[test]
    fn a_select_opens_on_the_option_chosen() {
        let mut app = Used::new(|| view::column().child(soils(4)));
        let view = app.view();
        assert_eq!((view.levels().len(), view.targets().len()), (1, 1));
        app.key(Key::Tab);
        app.key(Key::Enter);
        let view = app.view();
        let chosen = app.kept.focus().unwrap();
        assert!(chosen.part == Part::Item(4) && view.shows(chosen));
        let checks: Vec<_> = view.levels()[1].ink.iter().filter(|quad| quad.uv == Icon::Check.uv()).collect();
        let [check] = checks[..] else { panic!("{checks:?}") };
        assert_eq!(view.target([check.rect[0][0] - LINE, check.rect[0][1]]), Some(chosen));
        app.key(Key::Up);
        assert_eq!(app.key(Key::Enter), Some(3));
        assert_eq!((app.view().levels().len(), app.kept.focus().unwrap().part), (1, Part::Whole));
    }

    /// The option that the app says is chosen shows in it, and scrolls nothing to it.
    #[test]
    fn a_select_shows_what_the_app_chose() {
        let page = |index| {
            document(more_lines(view::scroll(), 20).child(view::select(["Clay", "Loam"], index, false, |_| ())))
        };
        let (mut kept, [before, after]) = (Default::default(), [0, 1].map(|index| laid_out(&page(index))));
        let shows = |layout: &crate::Layout, name| {
            layout.items.iter().filter(|item| item.what.text().is_some_and(|text| text.text == name)).count()
        };
        assert_eq!([&before, &after].map(|layout| shows(layout, "Loam")), [1, 2]);
        before.draw(&mut kept);
        after.draw(&mut kept);
        assert_eq!(scrolled(&after, &kept, after.items[0].node.unwrap()), 0.0);
    }

    const TREES: [&str; 9] =
        ["Alder", "Bay willow", "Beech", "Black alder", "Crack willow", "Grey alder", "Pine", "White willow", "Yew"];

    fn trees(index: u32) -> Node<u32> {
        view::select(TREES, index, true, |index| index)
    }

    /// The options that are left, which are one right under another, and the first of them shows.
    fn left(app: &mut Used<u32>) -> Vec<&'static str> {
        let (view, layout) = (app.view(), app.layout.searched(&app.kept));
        let rows = layout.items.iter().filter_map(|item| Some((item.target()?, item.rect)));
        let rows: Vec<_> = rows.filter(|(target, _)| matches!(target.part, Part::Item(_))).collect();
        assert!(rows.windows(2).all(|two| near(two[0].1[1][1], two[1].1[0][1])), "{rows:?}");
        let option = |target: &Target| if let Part::Item(at) = target.part { TREES[at as usize] } else { "" };
        assert!(!app.kept.typing() || rows.first().is_none_or(|(first, _)| view.shows(*first)));
        rows.iter().map(|(target, _)| option(target)).collect()
    }

    /// While a select that can be searched is open, what is typed leaves the options that have each word
    /// of it, wherever the focus is in it; Enter goes to them, and another chooses. The app is told that
    /// alone, and the next time all are there again.
    #[test]
    fn a_select_is_searched_as_the_user_types() {
        let mut app = Used::new(|| view::column().child(trees(8)));
        app.key(Key::Tab);
        assert_eq!(app.key(Key::Enter), None);
        assert_eq!(left(&mut app), TREES);
        for (keys, trees) in [
            (&[Key::Char('W')][..], &["Bay willow", "Crack willow", "White willow", "Yew"][..]),
            (&[Key::Char('i'), Key::Space, Key::Char('b')], &["Bay willow"]),
            (&[Key::Char('x')], &[]),
            (&[Key::Backspace, Key::Backspace, Key::Char('-')], &["Bay willow", "Crack willow", "White willow"]),
        ] {
            assert!(keys.iter().all(|&key| app.key(key).is_none()));
            assert_eq!(left(&mut app), trees);
            assert!(app.kept.typing() && app.kept.focus().unwrap().part == Part::Search);
        }
        assert_eq!([Key::Enter, Key::Down, Key::Enter].map(|key| app.key(key)), [None, None, Some(4)]);
        assert!(!app.kept.typing() && !app.kept.any_opened());
        app.key(Key::Enter);
        assert_eq!(left(&mut app), TREES);
        // The arrow down goes to them too.
        assert!([Key::Char('w'), Key::Down].iter().all(|&key| app.key(key).is_none()));
        assert_eq!(app.kept.focus().unwrap().part, Part::Item(1));
        assert!(!app.kept.typing());
    }

    /// No accent counts, in what is typed nor in an option, which shows as the app wrote it.
    #[test]
    fn a_search_goes_by_letters_without_their_signs() {
        for (sought, option) in [
            ("alamo", "Álamo"),
            ("ÁLAMO", "Alamo"),
            ("a\u{301}lamo", "Álamo"),
            ("nino", "Niño"),
            ("niño", "Nin\u{303}o"),
            ("pinguino", "El pingüino"),
        ] {
            let mut app = Used::new(move || view::column().child(view::select(["Yew", option], 0, true, |at| at)));
            app.key(Key::Tab);
            app.key(Key::Enter);
            assert!(sought.chars().all(|c| app.key(Key::Char(c)).is_none()));
            assert_eq!(texts(&app.layout.searched(&app.kept)), ["Yew", option], "{sought}");
            assert_eq!([Key::Enter, Key::Enter].map(|key| app.key(key)), [None, Some(1)]);
        }
    }

    /// Each letter that a panel shows is one of a to z, but for those of their own.
    #[test]
    fn every_letter_has_a_plain_one() {
        let signed = [
            ("a", "ÀÁÂÃÄÅàáâãäåª"),
            ("c", "Çç"),
            ("e", "ÈÉÊËèéêë"),
            ("i", "ÌÍÎÏìíîï"),
            ("n", "Ññ"),
            ("o", "ÒÓÔÕÖØòóôõöøº"),
            ("u", "ÙÚÛÜùúûü"),
            ("y", "Ýýÿ"),
            ("æ", "Ææ"),
            ("ð", "Ðð"),
            ("þ", "Þþ"),
            ("ß", "ß"),
            ("µ", "µ"),
        ];
        for letter in font::GLYPHS.iter().map(|glyph| glyph.c).filter(|c| c.is_alphabetic()) {
            let small = letter.to_ascii_lowercase().to_string();
            let of = signed.iter().find(|(_, letters)| letters.contains(letter)).map(|(of, _)| *of);
            assert!(letter.is_ascii() || of.is_some(), "{letter}");
            assert_eq!(plain(&letter.to_string()), of.unwrap_or(&small));
        }
    }

    /// What was typed is gone however the select closes, and the user types no more.
    #[test]
    fn a_search_ends_as_its_select_closes() {
        let mut app = Used::new(|| view::column().child(trees(0)).button("Sow", 99));
        let [select, sow] = [0, 1].map(|n| app.view().targets()[n].0);
        for closes in 0..4 {
            app.select(Some(select));
            app.key(Key::Char('y'));
            assert_eq!(left(&mut app), ["Bay willow", "Grey alder", "Yew"]);
            let told = match closes {
                0 => app.select(Some(sow)),
                1 => app.key(Key::Escape).or_else(|| app.key(Key::Escape)),
                2 => app.key(Key::Tab),
                _ => app.select(Some(Target { part: Part::Item(5), ..select })),
            };
            assert_eq!(told, (closes == 3).then_some(5));
            assert!(!app.kept.typing() && !app.kept.any_opened() && !app.kept.is_due(), "{closes}");
            app.select(Some(select));
            assert_eq!(left(&mut app), TREES, "{closes}");
            app.key(Key::Escape);
        }
    }

    /// The gaze's user speaks there as in any field: how it is written counts for nothing. Of many, what
    /// is left shows from the first.
    #[test]
    fn a_search_can_be_spoken() {
        let many = |index| view::select((0..200).map(|n| format!("Bed {n}")), index, true, |index| index);
        let mut app = Used::new(|| view::column().child(many(150)));
        let select = app.view().targets()[0].0;
        app.select(Some(select));
        let view = app.view();
        let search = view.targets().iter().find(|(target, _)| target.part == Part::Search).unwrap().0;
        app.select(Some(search));
        assert!(app.layout.listen(&view, &mut app.kept));
        assert_eq!(app.layout.said(&mut app.kept, "Bed, 1."), Said::Whole);
        let shown: Vec<_> =
            app.view().targets().iter().filter(|(_, shown)| shown.is_some()).map(|at| at.0.part).collect();
        assert!(shown.contains(&Part::Item(1)) && shown.contains(&Part::Item(10)), "{shown:?}");
        assert!(!shown.contains(&Part::Item(2)));
        assert!(!app.kept.is_due());
    }

    #[test]
    fn a_select_can_be_read() {
        let mut app = Used::new(|| view::select(["Clay", "Loam"], 1, true, |_| ()));
        app.key(Key::Tab);
        assert_view_readable(&app.view());
        app.key(Key::Enter);
        assert_view_readable(&app.view());
        app.key(Key::Char('l'));
        assert_view_readable(&app.view());
    }
}
