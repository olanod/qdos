//! What the document says of a press, whatever kind of widget is pressed: that its node runs a
//! command, or, of one that is disabled, that it does nothing. A node may name a command by its
//! id, which it declares itself or a node that it is in. As S4's native client has it, that is
//! the nearest that declares one with this id which is enabled, and the app is told of a press as
//! this node's command. S4 refuses a document that names a command declared nowhere: here it would
//! be as one that is disabled.

use std::collections::BTreeMap;

use s4_protocol::{CoreWidget, Identifier, NodeId, Value, WidgetInstance};

use crate::{
    layout::MAX_DEPTH,
    press::{Does, Part, Press, Swipe},
};

/// The press of a node, for those that name a command; or None for one whose command is
/// disabled, or that is disabled itself, whether it names one or not: by the document, or by its
/// kind (`Tree::disable`). While only its command is disabled, a field is still typed in, and a
/// link with an address followed.
pub(crate) type Commands = BTreeMap<NodeId, Option<Press>>;

/// The swipes that `node` declares a command for, if that is enabled.
pub(crate) fn swipes(node: &WidgetInstance) -> Vec<Swipe> {
    let declares = |swipe: &Swipe| {
        let mut commands = node.interaction.commands.iter();
        commands.any(|command| command.enabled && command.id.as_str() == swipe.command())
    };
    Swipe::ALL.into_iter().filter(declares).collect()
}

/// The commands named in `root`.
pub(crate) fn named(root: &WidgetInstance) -> Commands {
    let mut commands = Commands::new();
    walk(root, 0, &mut BTreeMap::new(), &mut commands);
    commands
}

/// Adds what `node`, so deep, and those in it name, where the commands `enabled` are, each by
/// the node that declares it.
fn walk<'a>(
    node: &'a WidgetInstance,
    depth: usize,
    enabled: &mut BTreeMap<&'a Identifier, NodeId>,
    commands: &mut Commands,
) {
    if depth > MAX_DEPTH {
        return;
    }
    let own = node.interaction.commands.iter().filter(|command| command.enabled);
    let outer: Vec<_> = own.map(|command| (&command.id, enabled.insert(&command.id, node.id))).collect();
    let is = |flag: &str| node.props.get(flag) == Some(&Value::Bool(true));
    let runs = node.interaction.invoke.as_ref().map(|command| {
        let does = Does::Run { by: *enabled.get(command)?, command: command.clone() };
        Some(Press::new(node.id, Part::Around, does).selected(is("selected")))
    });
    // Whether its own press, to activate, does more than tell the app: it keeps that while only
    // its command is disabled.
    let has_own = match CoreWidget::from_type(&node.kind) {
        Some(CoreWidget::Field) => true,
        Some(CoreWidget::Text) => matches!(node.props.get("href"), Some(Value::Text(_))),
        _ => false,
    };
    match runs {
        _ if is("disabled") => {
            commands.insert(node.id, None);
        }
        None => {}
        Some(None) if has_own => {}
        Some(runs) => {
            commands.insert(node.id, runs);
        }
    }
    node.children.iter().for_each(|child| walk(child, depth + 1, enabled, commands));
    for (command, by) in outer {
        match by {
            Some(by) => enabled.insert(command, by),
            None => enabled.remove(command),
        };
    }
}

#[cfg(test)]
mod tests {
    use s4_protocol::{Document, Route, Viewport};
    use s4_rui::{ButtonVariant, Command, Node, NodeBuilder, Tone, view};

    use super::*;
    use crate::{Kept, Key, Layout, Part, Rect, Role, Target, view::testing::*};

    fn command<M>(id: &str, message: M) -> Command<M> {
        Command::new(id, id, message).unwrap()
    }

    /// `root` laid out, whether S4 would have it or not.
    fn unchecked(root: WidgetInstance, viewport: Viewport) -> Layout {
        let (route, root) = (Route::root(), Box::new(root));
        Layout::new(&Document { document: 1, route, revision: 1, input_ack: 0, root, focus: None }, viewport)
    }

    /// A card that opens a bed's page, with a button in it.
    fn bed(water: bool) -> NodeBuilder<&'static str> {
        let water = view::button("Water", "water").disabled(!water);
        let card = view::card().header(view::text("Beans")).body(water.build()).build();
        view::column().child(card.command(command("open", "open")).unwrap().invoke("open").unwrap())
    }

    fn middle([from, to]: Rect) -> [f32; 2] {
        [(from[0] + to[0]) / 2.0, (from[1] + to[1]) / 2.0]
    }

    /// A card that names a command is one target, wherever one looks on it but at the button in
    /// it, which stays its own; each sends what it is for, by the gaze and by the keys.
    #[test]
    fn a_card_runs_its_command_and_the_button_in_it_its_own() {
        let mut app = Used::new(|| bed(true));
        let layout = &app.layout;
        let (card, title, button) = (filled(layout)[0], rect_of(layout, "Beans"), around(layout, "Water").rect);
        for (at, sent) in [
            (middle(title), Some("open")),
            ([card[0][0] + 5.0, card[1][1] - 40.0], Some("open")),
            ([card[1][0] - 5.0, middle(card)[1]], Some("open")),
            (middle(button), Some("water")),
            ([card[1][0] / 2.0, card[1][1] + 5.0], None),
        ] {
            let on = app.view().target(at);
            assert_eq!(app.select(on), sent, "{at:?}");
        }
        app.kept.focus_on(None);
        assert_eq!(
            [Key::Tab, Key::Enter, Key::Tab, Key::Space].map(|key| app.key(key)),
            [None, Some("open"), None, Some("water")]
        );
        assert!(app.view().targets().iter().all(|(_, shown)| shown.is_some()));
        assert_readable(
            view::card().body(view::text("Beans")).build().command(command("a", ())).unwrap().invoke("a").unwrap(),
        );
    }

    /// No kind of widget is a target while it is disabled, whatever it is made of; and what is
    /// one has the ring while it has the focus.
    #[test]
    fn each_kind_is_disabled() {
        let moons = view::tree_item("Io", 0).children([view::tree_item("Moon", 0)]);
        let pages: [Node<u32>; 9] = [
            view::button("Oak", 0).into(),
            view::accordion().section("Oak", true, view::text("Hard"), 0).build(),
            view::tree().node(moons.expanded(true)).build(),
            view::steps(1).step("Oak", 0).step("Ash", 0).build(),
            view::breadcrumb("Oak", 0).crumb("Ash", 0).build(),
            view::text("Oak").invoke("go").unwrap(),
            view::row().text("Oak").invoke("go").unwrap().into(),
            view::avatar("Oak", Tone::Neutral, None).invoke("go").unwrap().into(),
            view::scroll().text("Oak").invoke("go").unwrap().into(),
        ];
        fn disable(node: &mut WidgetInstance) {
            node.props.insert("disabled".into(), Value::Bool(true));
            node.children.iter_mut().for_each(disable);
        }
        for (n, page) in pages.into_iter().enumerate() {
            let root = view::column().command(command("go", 0)).unwrap().child(page);
            let mut root = s4_rui::View::new(root).into_protocol();
            let layout = laid_out(&committed(root.clone()));
            for &(target, _) in drawn(&layout, None).targets() {
                let ringed = all(&drawn(&layout, Some(target))).iter().any(|quad| quad.color == Role::Focus.color());
                assert!(ringed, "{n}: {target:?}");
            }
            assert!(!drawn(&layout, None).targets().is_empty(), "{n}");
            root.children.iter_mut().for_each(disable);
            let targets = drawn(&unchecked(root, VIEWPORT), None).targets().to_vec();
            assert!(targets.is_empty(), "{n}: {targets:?}");
        }
    }

    /// Any kind of node runs the command it names, instead of activating itself; but one that
    /// does something else of its own, as a switch, does that.
    #[test]
    fn any_node_runs_its_command() {
        let nodes: [fn() -> Node<bool>; 8] = [
            || view::row().text("Beans").into(),
            || view::column().text("Beans").into(),
            || view::text("Beans"),
            || view::button("Beans", false).into(),
            || view::field("Beans", |_| false).into(),
            || view::avatar("Beans", Tone::Neutral, None),
            || view::scroll().text("Beans").into(),
            || view::badge("Beans", Tone::Neutral),
        ];
        for (n, node) in nodes.into_iter().enumerate() {
            let page = || view::column().command(command("open", true)).unwrap().child(node().invoke("open").unwrap());
            let mut app = Used::new(page);
            assert_eq!((app.view().targets().len(), app.press(0)), (1, Some(true)), "{n}");
        }
        let switch = || view::switch("Water", false, |on| if on { "on" } else { "off" });
        let page = || view::column().command(command("open", "open")).unwrap().child(switch().invoke("open").unwrap());
        assert_eq!(Used::new(page).press(0), Some("on"));
    }

    /// The innermost node that declares the command of a swipe is told of it, if that is enabled and nothing is open over
    /// it.
    #[test]
    fn the_innermost_is_swiped() {
        let swiped = |to: Swipe, message| command(to.command(), message);
        let page = |is_open: bool| {
            let bar = view::row().text("Beans").height_units(4.0).command(swiped(Swipe::Left, "next")).unwrap();
            let bar = bar.command(swiped(Swipe::Right, "last").enabled(false)).unwrap();
            let menu = view::popover(view::button("Menu", ""));
            let menu = if is_open { menu.content(view::text("Peas")) } else { menu };
            let page = view::column().child(bar).child(menu).text("Oak");
            let page = page.command(swiped(Swipe::Left, "page left")).unwrap();
            page.command(swiped(Swipe::Up, "page up")).unwrap()
        };
        let sent = |is_open, on: &str, swipe| {
            let mut app = Used::new(|| page(is_open));
            let at = middle(rect_of(&app.layout, on));
            app.swipe(at, swipe)
        };
        assert_eq!(sent(false, "Beans", Swipe::Left), Some("next"));
        assert_eq!(sent(false, "Beans", Swipe::Up), Some("page up"));
        assert_eq!(sent(false, "Oak", Swipe::Left), Some("page left"));
        assert_eq!([Swipe::Right, Swipe::Down].map(|swipe| sent(false, "Beans", swipe)), [None; 2]);
        assert_eq!(sent(true, "Beans", Swipe::Left), None);
    }

    /// The nearest that is enabled of the commands of one name is run, for the node that
    /// declares it, and only by what is in that.
    #[test]
    fn the_nearest_enabled_command_is_run() {
        let row = |own: Option<Command<&'static str>>| {
            let row = own.into_iter().fold(view::row().text("Beans"), |row, own| row.command(own).unwrap());
            row.child(view::button("Water", "").invoke("go").unwrap())
        };
        let page = || {
            let page = view::column().command(command("go", "outer")).unwrap();
            page.child(row(Some(command("go", "inner"))))
                .child(row(None))
                .child(row(Some(command("go", "disabled").enabled(false))))
        };
        let mut app = Used::new(page);
        assert_eq!([0, 1, 2].map(|row| app.press(row)), ["inner", "outer", "outer"].map(Some));
    }

    /// An Escape that ends or closes nothing else presses what goes back: the front one, or else the last, of those
    /// that show and can be pressed. The layout says before whether it does anything.
    #[test]
    fn an_escape_goes_back() {
        let back =
            |to| view::button("Back", "").command(command("qdos.back", to)).unwrap().invoke("qdos.back").unwrap();
        let tall = || (0..100).fold(view::scroll(), |scroll, _| scroll.text("Beans"));
        let toast = || view::toast(view::text("Sown")).action(back("sown")).build();
        let ask = || view::dialog().body(back("ask")).on_dismiss("dismiss").build();
        type Page<'a> = &'a dyn Fn() -> Node<&'static str>;
        let pages: [(Page, Option<&str>); 8] = [
            (&|| view::button("Beds", "beds").into(), None),
            (&|| back("beds").into(), Some("beds")),
            (&|| back("beds").disabled(true).into(), None),
            (&|| view::column().child(back("beds")).child(back("beans")).into(), Some("beans")),
            (&|| view::column().child(back("beds")).child(back("beans").disabled(true)).into(), Some("beds")),
            (&|| view::column().child(back("beds")).child(tall().child(back("beans"))).into(), Some("beds")),
            (&|| view::column().child(toast()).child(back("beds")).into(), Some("sown")),
            (&|| view::column().child(ask()).child(back("beds")).into(), Some("dismiss")),
        ];
        for (n, (page, to)) in pages.into_iter().enumerate() {
            let mut app = Used::new(page);
            let view = app.view();
            assert_eq!(app.layout.goes_back(&view, &app.kept), to.is_some(), "{n}");
            assert_eq!(app.key(Key::Escape), to, "{n}");
        }

        let mut app = Used::new(|| view::column().child(view::field("Beans", |_| "typed")).child(back("beds")));
        assert_eq!([Key::Tab, Key::Char('a'), Key::Escape].map(|key| app.key(key)).last(), Some(&None));
        assert_eq!(app.key(Key::Escape), Some("beds"));
    }

    /// What is disabled, or names a command that is, is no target, and nor is what it is in
    /// where it is; a button is dimmed for either. While only its command is, a field can still be
    /// typed in, and a link followed.
    #[test]
    fn what_is_disabled_runs_nothing() {
        let mut app = Used::new(|| bed(false));
        let (title, button) = (rect_of(&app.layout, "Beans"), around(&app.layout, "Water").rect);
        assert_eq!([title, button].map(|at| app.view().target(middle(at)).is_some()), [true, false]);
        assert_eq!(app.view().targets().len(), 1);

        let page =
            |node: NodeBuilder<()>| view::column().command(command("go", ()).enabled(false)).unwrap().child(node);
        let button = view::button("Go", ()).variant(ButtonVariant::Primary).invoke("go").unwrap();
        let nodes = view::column().child(button).child(view::text("Beans").invoke("go").unwrap());
        let layout = laid_out(&document(page(nodes.child(view::row().text("Peas").invoke("go").unwrap()))));
        assert!(drawn(&layout, None).targets().is_empty());
        assert_eq!(
            ["Go", "Beans", "Peas"].map(|name| item(&layout, name).what.text().unwrap().role),
            [Role::Faint, Role::Faint, Role::Text]
        );
        let field = Node::from(view::field("Beans", |_| ())).invoke("go").unwrap();
        let link = view::link("Peas", "s4:/peas").invoke("go").unwrap();
        let own = view::column().child(field).child(link);
        assert_eq!(drawn(&laid_out(&document(page(own))), None).targets().len(), 2);
    }

    /// Between the texts of a row whose command is disabled, one presses nothing: not the card
    /// around the row either, whose padding is its own.
    #[test]
    fn a_disabled_row_is_no_part_of_its_card() {
        let row = view::row().gap(4.0).text("Beans").text("Peas").command(command("water", ()).enabled(false)).unwrap();
        let card = view::card().body(row.invoke("water").unwrap().build()).build();
        let card = card.command(command("open", ())).unwrap().invoke("open").unwrap();
        let layout = laid_out(&document(view::column().child(card)));
        let ([_, [beans, bottom]], view) = (rect_of(&layout, "Beans"), drawn(&layout, None));
        assert_eq!(view.target([beans + 10.0, bottom - 5.0]), None);
        assert!(view.target([filled(&layout)[0][0][0] + 5.0, bottom - 5.0]).is_some());
    }

    /// Those in a composite are one stop for Tab, whether they run a command or activate; and one
    /// that names a command has a row's room around its text, unless the app says how much.
    #[test]
    fn a_node_that_runs_a_command_is_like_a_row() {
        let row = |name: &str, padding| view::column().padding(padding).text(name).invoke("go").unwrap();
        let bar = view::column().command(command("go", ())).unwrap();
        let bar = bar.child(row("Beans", 0.0)).child(row("Peas", 1.0)).button("Water", ());
        let page = view::column().child(bar.navigation_composite("bar").unwrap()).button("Next", ());
        let (layout, mut kept, view) = shown(page);
        let mut on = |key| {
            layout.key(&view, &mut kept, key);
            view.targets().iter().position(|&(target, _)| Some(target) == kept.focus())
        };
        assert_eq!([Key::Tab, Key::Down, Key::Down, Key::Tab].map(&mut on), [0, 1, 2, 3].map(Some));
        let left = |name| rect_of(&layout, name)[0][0];
        assert!(left("Beans") > left("Peas") && left("Peas") > 0.0);
        assert_eq!(rect_of(&layout, "Beans")[0], [2.0 * WIDTH / 40.0, LINE / 2.0]);
    }

    /// The keys enter several cards, rows or columns at the chosen one, and else at the first.
    #[test]
    fn the_keys_go_to_the_chosen_one() {
        let kinds: [fn() -> Node<()>; 3] = [
            || view::card().body(view::text("Bed")).build(),
            || view::row().text("Bed").into(),
            || view::column().text("Bed").into(),
        ];
        for (n, chosen) in (0..3).flat_map(|n| [(n, None), (n, Some(0)), (n, Some(2))]) {
            let bed = |nth| kinds[n]().selected(chosen == Some(nth)).invoke("go").unwrap();
            let beds = (0..3).fold(view::row().command(command("go", ())).unwrap(), |beds, nth| beds.child(bed(nth)));
            let page = view::column().child(beds.navigation_composite("beds").unwrap());
            let (layout, mut kept, view) = shown(page);
            layout.key(&view, &mut kept, Key::Tab);
            assert_eq!(kept.focus(), Some(view.targets()[chosen.unwrap_or(0)].0), "{n} {chosen:?}");
        }
    }

    /// An avatar is pressed on its disc, not beside that in a wider box.
    #[test]
    fn an_avatar_is_pressed_on_its_disc() {
        let avatar = view::avatar("Ada", Tone::Neutral, None).width_units(30.0).height_units(2.0);
        let page = view::column().command(command("go", ())).unwrap().child(avatar.invoke("go").unwrap());
        let layout = laid_out(&document(page));
        let (view, x) = (drawn(&layout, None), 15.0 * WIDTH / 40.0);
        let on = |x| view.target([x, LINE]).is_some();
        assert_eq!(
            [x - LINE - 2.0, x - LINE + 2.0, x + LINE - 2.0, x + LINE + 2.0].map(on),
            [false, true, true, false]
        );
    }

    /// A command that is declared nowhere, which S4 refuses, makes no target; a thousand nodes
    /// may name one, some in each other, and each is found; and what they
    /// are in shows as far as there are quads for it.
    #[test]
    fn hostile_documents_name_commands() {
        let lay_out = |mut root: WidgetInstance, viewport| {
            root.interaction.invoke = Some(Identifier::new("go").unwrap());
            unchecked(root, viewport)
        };
        let row = || s4_rui::View::new(view::row::<()>().text("Beans")).into_protocol();
        assert!(drawn(&lay_out(row(), VIEWPORT), None).targets().is_empty());

        let mut root = s4_rui::View::new(view::column().command(command("go", ())).unwrap()).into_protocol();
        for n in 0..1000 {
            let mut row = WidgetInstance { id: 1000 + n, ..text(0, "Beans") };
            row.interaction.invoke = Some(Identifier::new("go").unwrap());
            root.children.push(row);
        }
        let deep = (0..8).fold(text(5000, "Peas"), |inner, n| {
            let mut around = WidgetInstance::leaf(5001 + n, kind("s4.column"));
            around.interaction.invoke = Some(Identifier::new("go").unwrap());
            around.children.push(inner);
            around
        });
        root.children.insert(0, deep);
        let high = Viewport { rows: 4000, pixel_height: 4000 * 31, ..VIEWPORT };
        let layout = lay_out(root, high);
        let mut kept = Kept::default();
        let view = redrawn(&layout, None, &mut kept);
        let arounds = view.targets().iter().filter(|(target, _)| target.part == Part::Around).count();
        assert_eq!((view.targets().len(), arounds), (1009, 9));
        let on = view.target(middle(rect_of(&layout, "Peas"))).unwrap();
        assert_eq!(on, Target { node: 5001, part: Part::Around });

        // One deeper than is laid out is not walked to.
        let mut deep = text(1000, "Peas");
        for n in 0..2 * MAX_DEPTH as u64 {
            let mut around = WidgetInstance::leaf(n, kind("s4.column"));
            around.props.insert("disabled".into(), Value::Bool(true));
            around.children.push(deep);
            deep = around;
        }
        assert_eq!(named(&deep).len(), MAX_DEPTH + 1);

        // More in a card than there are quads for: some of it shows, and the card is a target.
        let lines = (0..12).fold(view::column(), |column, _| column.text("i".repeat(200)));
        let mut root = s4_rui::View::<()>::new(lines).into_protocol();
        root.interaction.commands =
            s4_rui::View::new(bed(true)).into_protocol().children.remove(0).interaction.commands;
        root.interaction.commands[0].id = Identifier::new("go").unwrap();
        let mut layout = lay_out(root, VIEWPORT);
        layout.max_quads = 500;
        let view = drawn(&layout, None);
        assert!(view.cut() && all(&view).len() > 300);
        assert!(view.target([WIDTH / 2.0, 200.0]).is_some());
    }
}
