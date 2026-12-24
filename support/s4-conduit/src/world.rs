//! What an app says of the world behind the panels: that there is to be one. S4 has no words for a
//! world yet, so these are qdos's own. They are named here alone.

use s4_protocol::{TypeRef, WidgetInstance};
use s4_rui::{BuildError, NodeBuilder, extension};

const WORLD: &str = "qdos.world";
const MAJOR: u16 = 1;

/// The world behind the panels, there while it is a child of the root of the app's view: the shell's own
/// floor and sky. It takes no room in the view.
///
/// It is left out where the app may not have one. One app may: the one a distro gives the grant `world`,
/// or in a window the one that the program which opens it names.
/// It is never an error: S4 takes the kind. Nothing goes in it: what does is not shown.
///
/// ```
/// use s4_conduit::{
///     s4_rui::{BuildError, View, view},
///     world,
/// };
///
/// fn page(outside: bool) -> Result<View<()>, BuildError> {
///     let page = view::column().text("The garden");
///     Ok(View::new(if outside { page.child(world()?) } else { page }))
/// }
/// ```
pub fn world<M>() -> Result<NodeBuilder<M>, BuildError> {
    extension::node(WORLD, MAJOR).map(NodeBuilder::optional)
}

/// Its kind, for both sides to say that they speak it.
pub(crate) fn kind() -> Option<TypeRef> {
    crate::kind(WORLD, MAJOR)
}

/// Whether the view whose `root` this is has a world.
pub(crate) fn is_in(root: &WidgetInstance) -> bool {
    root.children.iter().any(|child| child.kind.as_str() == WORLD && child.kind.major() == MAJOR)
}
