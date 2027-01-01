//! What an app says of its panel: where it stands, what on it goes back, and where the shell's own menu has a place.
//! S4 has no words for that, so these are qdos's own.

use s4_protocol::{TypeRef, Value, WidgetInstance};
use s4_rui::{BuildError, Command, Node, NodeBuilder, extension, view};

const STANDS: &str = "qdos.stands";
const MAJOR: u16 = 1;
const PLACE: &str = "place";
const SIDE: &str = "side";
const TOP: &str = "top";
const BOTTOM: &str = "bottom";
/// The command that goes back, as the shell knows it.
const BACK: &str = "qdos.back";
const SYSTEM: &str = "qdos.system";
const TABBED: &str = "qdos.tabbed";
const BAR: &str = "qdos.bar";
/// The command that opens the app's main menu, as the shell knows it.
const MAIN_MENU: &str = "qdos.menu";

/// Which way the user swipes with a finger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Swipe {
    Left,
    Right,
    Up,
    Down,
}

impl Swipe {
    /// The command for it, as the shell knows it.
    const fn command(self) -> &'static str {
        match self {
            Swipe::Left => "qdos.swipe.left",
            Swipe::Right => "qdos.swipe.right",
            Swipe::Up => "qdos.swipe.up",
            Swipe::Down => "qdos.swipe.down",
        }
    }
}

/// Where a panel stands that is not where any other is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Aside, so that what the app has straight ahead in its [`world`](crate::world::world) is free.
    ///
    /// - In a window the panel is at the right, or below in a high one, and what is straight ahead shows in
    ///   the middle of the rest. The app is not told how much that is: of a square window about 8° across.
    /// - On the glasses the panel is at the right, turned to the user. Two metres away, from 0.8 m left of
    ///   what is straight ahead to 0.25 m right of it is free, whatever other apps show, and more farther
    ///   away, but for the keys on the screen, while the user types. With the head turned a little to the
    ///   panel, both are in sight. This is so for the first app: the panel of another is further round the
    ///   user, and what is straight ahead stays where it is.
    Side,
    /// Further up, with no surface of its own: only what stands on it shows, as a card does, and what is behind
    /// shows between that. A card first in it is a bar at the top, and one further down is in front of what the
    /// app has straight ahead.
    ///
    /// - In a window the panel begins at the upper edge.
    /// - On the glasses it begins 11° above what is straight ahead, 1° within what an eye sees, and ends 8° below
    ///   that.
    ///
    /// Where nothing stands on it the look and the pointer go past it, but not while something is open there, as
    /// a menu: a press beside that closes it.
    ///
    /// Text that is on no card has whatever is behind it for its ground.
    Top,
    /// The same further down: a card last in it, after something that grows to take the rest of the height, is a bar at
    /// the bottom, and what opens from there opens upwards.
    ///
    /// - In a window the panel ends at the lower edge.
    /// - On the glasses it begins 8° above what is straight ahead, and ends 11° below that, 1° within what an eye
    ///   sees.
    ///
    /// A toast is at the upper left there, off the bar.
    Bottom,
}

impl Place {
    /// Whether the panel has no surface of its own there.
    pub fn is_clear(self) -> bool {
        matches!(self, Place::Top | Place::Bottom)
    }
}

/// Has the panel of the app's view stand at this `place`, while this is a child of the root of the view. It
/// takes no room in it. The panel goes there as this comes, and back once it is gone; a shell that has no
/// such place shows the panel as any other.
///
/// The panel may have another size there, which the shell tells once it has the view that says so, and again
/// when it changes: `App::view` goes by the columns and rows of its `ViewContext` each time.
///
/// ```
/// use s4_conduit::{
///     panel::{Place, stands},
///     s4_rui::{BuildError, View, view},
/// };
///
/// fn page(works: bool) -> Result<View<()>, BuildError> {
///     let page = view::column().text("The bench");
///     Ok(View::new(if works { page.child(stands(Place::Side)?) } else { page }))
/// }
/// ```
pub fn stands<M>(place: Place) -> Result<NodeBuilder<M>, BuildError> {
    let place = match place {
        Place::Side => SIDE,
        Place::Top => TOP,
        Place::Bottom => BOTTOM,
    };
    Ok(extension::node(STANDS, MAJOR)?.optional().prop(PLACE, Value::Text(place.into())))
}

/// Has a press of this `button` go back, for which the app is told this `message`; and so does an Escape, or
/// whatever else goes back where the shell is, as on a phone. That does no more than a press of the button would:
/// nothing while it is disabled or out of sight. First it ends typing, closes what is open, or dismisses what can
/// be; and of several buttons that go back, it is for the front one, or else the last.
///
/// A dialog, a drawer or a popover goes first, with its × and its own `on_dismiss`. Without one it takes the Escape or
/// the Back all the same, and nothing happens: the shell can't know that the app doesn't listen.
///
/// ```
/// use s4_conduit::{
///     panel::goes_back,
///     s4_rui::{BuildError, ButtonVariant, View, view},
/// };
///
/// enum Message {
///     Beds,
/// }
///
/// fn bed() -> Result<View<Message>, BuildError> {
///     let back = view::button("All beds", Message::Beds).variant(ButtonVariant::Secondary);
///     Ok(View::new(view::column().text("Beans").child(goes_back(back, Message::Beds)?)))
/// }
/// ```
pub fn goes_back<M>(button: impl Into<Node<M>>, message: M) -> Result<Node<M>, BuildError> {
    button.into().command(Command::new(BACK, "Back", message)?)?.invoke(BACK)
}

/// A place for the shell's own menu, of the Wi-Fi, the sound and the power: a tile in the app's
/// [main menu](main_menu). What it shows is the shell's, and a press of it opens the shell's menu. The app is told of
/// neither.
///
/// It looks as a card to press, with signs over a word, "System", and is as large as those, unless the app gives it a
/// size: at least 8 units wide and 3 high, or they stick out. Among the [tabs](tabbed) of a popover it is as those, its
/// signs alone; the shell's menu then stands in the page's place until a press on another, and one on its own does
/// nothing. Where the shell has no such menu, as on a phone, it is taken out, and leaves no room.
///
/// ```
/// use s4_conduit::{
///     panel::{main_menu, system},
///     s4_rui::{BuildError, View, view},
/// };
///
/// #[derive(Clone)]
/// enum Message {
///     Menu,
///     Beds,
/// }
///
/// fn page(open: bool) -> Result<View<Message>, BuildError> {
///     let page = view::column().child(main_menu(view::button("Garden", Message::Menu), Message::Menu)?);
///     let menu = view::row().button("Beds", Message::Beds).child(system()?);
///     Ok(View::new(if open { page.child(menu) } else { page }))
/// }
/// ```
pub fn system<M>() -> Result<NodeBuilder<M>, BuildError> {
    Ok(extension::node(SYSTEM, MAJOR)?.optional())
}

/// What a popover holds that has tabs at its edge: the `page` of the open one, and the `tabs`, each a [`tab`] or the
/// [place](system) for the shell's own menu.
///
/// The tabs are a strip down the popover's right edge, darker than the page, their signs alone and at its lower end. It is
/// 5.3 units wide, and beside the page there are 2 lines of room in all, the borders with them. The popover has no ×: a
/// press on what opened it is to close it, and one beside it or an Escape still tells its `on_dismiss`. Where it is
/// above what opened it, as over a bar, its tabs stay where they are however high each page is.
///
/// ```
/// use s4_conduit::{
///     panel::{system, tab, tabbed},
///     s4_rui::{BuildError, Icon, Node, view},
/// };
///
/// #[derive(Clone)]
/// enum Message {
///     Menu,
///     Tab(bool),
/// }
///
/// fn menu(has_tools: bool) -> Result<Node<Message>, BuildError> {
///     let beds = tab(view::text("").icon(Icon::Map), "Beds", !has_tools, Message::Tab(false));
///     let tools = tab(view::text("").icon(Icon::Settings), "Tools", has_tools, Message::Tab(true));
///     let page = view::text(if has_tools { "A saw" } else { "Beans" });
///     let menu = view::popover(view::button("Garden", Message::Menu)).on_dismiss(Message::Menu);
///     Ok(menu.content(tabbed(page, [beds, tools, system()?.into()])?).build())
/// }
/// ```
pub fn tabbed<M>(page: impl Into<Node<M>>, tabs: impl IntoIterator<Item = Node<M>>) -> Result<Node<M>, BuildError> {
    let tabs = tabs.into_iter().fold(view::column(), NodeBuilder::child);
    let says = extension::node(TABBED, MAJOR)?.optional();
    Ok(view::row().child(page).child(tabs).child(says).build())
}

/// One of the [tabs](tabbed) of a popover, whose press tells the app this `message`: its `sign`, an icon or a picture, and
/// its `name`, which only who can't see the sign is told. An icon has the colour of the open tab or of the others by
/// itself.
pub fn tab<M>(sign: impl Into<Node<M>>, name: impl Into<String>, is_open: bool, message: M) -> Node<M> {
    view::column().child(sign).on_press(name, message).selected(is_open).build()
}

/// Has a press of this `button` open the app's main menu, which has the [place](system) for the shell's own: the app is
/// told this `message`. While the button shows on the panel that the user faces, the shell leaves out its own sign, and
/// has a dot on the button as something of the system's needs notice. If no place shows within 2 s of a press, its sign
/// is back until one does; the first press after a place showed doesn't count, as it may close the menu.
pub fn main_menu<M>(button: impl Into<Node<M>>, message: M) -> Result<Node<M>, BuildError> {
    button.into().command(Command::new(MAIN_MENU, "Menu", message)?)?.invoke(MAIN_MENU)
}

/// Says that the card it is in, however deep, is the app's bar, and takes no room there. The shell may show something
/// of its own in place of that for a while, as what can be done with a text that the user selected, of which the app is
/// told nothing. In no card it does nothing.
///
/// ```
/// use s4_conduit::{
///     panel::bar,
///     s4_rui::{BuildError, View, view},
/// };
///
/// fn page() -> Result<View<()>, BuildError> {
///     let way = view::card().body(view::row().text("Garden").child(bar()?));
///     Ok(View::new(view::column().text("Beans").child(way)))
/// }
/// ```
pub fn bar<M>() -> Result<NodeBuilder<M>, BuildError> {
    Ok(extension::node(BAR, MAJOR)?.optional())
}

/// Has the app told this `message` as the user swipes so with a finger that they put down on this `node`: once for each
/// swipe, as soon as it is far enough. `label` says what it does. A press there is as ever.
///
/// The shell does nothing else with such a swipe, so it is not for what is to be scrolled that way. One sideways that
/// begins on a scroll that goes across is always for that, though it is in this `node`. While a menu or a popover is open,
/// nothing beside it is swiped.
///
/// Not everyone has a finger there: a mouse, the keys and the glasses don't swipe. So something to press is to do the same.
///
/// ```
/// use s4_conduit::{
///     panel::{Swipe, swiped},
///     s4_rui::{BuildError, View, view},
/// };
///
/// #[derive(Clone)]
/// enum Message {
///     Next,
/// }
///
/// fn bed() -> Result<View<Message>, BuildError> {
///     let bar = view::row().text("Beans").child(view::button("Next bed", Message::Next));
///     Ok(View::new(view::column().child(swiped(bar, Swipe::Left, "Next bed", Message::Next)?)))
/// }
/// ```
pub fn swiped<M>(node: impl Into<Node<M>>, to: Swipe, label: &str, message: M) -> Result<Node<M>, BuildError> {
    node.into().command(Command::new(to.command(), label, message)?)
}

/// The kinds that any shell takes, for both sides to say that they speak them.
pub(crate) fn kinds() -> impl Iterator<Item = TypeRef> {
    [STANDS, TABBED, BAR].into_iter().filter_map(|name| crate::kind(name, MAJOR))
}

/// That of the place for the shell's own menu.
pub(crate) fn system_kind() -> Option<TypeRef> {
    crate::kind(SYSTEM, MAJOR)
}

/// Where the view whose `root` this is has its panel stand, if it says a place that there is.
pub(crate) fn of(root: &WidgetInstance) -> Option<Place> {
    let is = |node: &&WidgetInstance| node.kind.as_str() == STANDS && node.kind.major() == MAJOR;
    match root.children.iter().find(is)?.props.get(PLACE)? {
        Value::Text(place) if place == SIDE => Some(Place::Side),
        Value::Text(place) if place == TOP => Some(Place::Top),
        Value::Text(place) if place == BOTTOM => Some(Place::Bottom),
        _ => None,
    }
}
