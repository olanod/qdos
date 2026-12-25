//! What an app says of its panel: where it stands. S4 has no words for that, so these are qdos's own.

use s4_protocol::{TypeRef, Value, WidgetInstance};
use s4_rui::{BuildError, NodeBuilder, extension};

const STANDS: &str = "qdos.stands";
const MAJOR: u16 = 1;
const PLACE: &str = "place";
const SIDE: &str = "side";
const TOP: &str = "top";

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
    };
    Ok(extension::node(STANDS, MAJOR)?.optional().prop(PLACE, Value::Text(place.into())))
}

/// Its kind, for both sides to say that they speak it.
pub(crate) fn kind() -> Option<TypeRef> {
    crate::kind(STANDS, MAJOR)
}

/// Where the view whose `root` this is has its panel stand, if it says a place that there is.
pub(crate) fn of(root: &WidgetInstance) -> Option<Place> {
    let is = |node: &&WidgetInstance| node.kind.as_str() == STANDS && node.kind.major() == MAJOR;
    match root.children.iter().find(is)?.props.get(PLACE)? {
        Value::Text(place) if place == SIDE => Some(Place::Side),
        Value::Text(place) if place == TOP => Some(Place::Top),
        _ => None,
    }
}
