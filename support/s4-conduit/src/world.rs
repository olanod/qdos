//! What an app says of the world behind the panels: that there is to be one, and what stands in it. S4
//! has no words for a world yet, so these are qdos's own. They are named here alone.

use models::{Group, Model, Name, Pose, limits};
use s4_protocol::{FILES_PROPERTY, FiniteF64, Integer, NodeId, TypeRef, Value, WidgetInstance, spatial::Transform};
use s4_rui::{BuildError, File, Key, Node, NodeBuilder, extension};

use crate::LIMITS;

/// S4 sends no larger file, and the shell would never hear of it. A group's is smaller.
const _: () = assert!(limits::MODEL_BYTES <= LIMITS.max_flow_credit as usize);

const WORLD: &str = "qdos.world";
const THING: &str = "qdos.thing";
const MAJOR: u16 = 1;
/// A thing's property, as a `Transform` of S4 is written. Its files are in S4's own.
const POSE: &str = "pose";
/// The clip that it plays, and the one after that, by their names; and a number, which changes for the clip to
/// play again.
const CLIP: &str = "clip";
const THEN: &str = "then";
const AGAIN: &str = "again";

/// The world's, if it says so: whether the shell's floor is there.
const HAS_FLOOR: &str = "floor";

/// How high the shell's own floor is, in metres from the eye of who sees it.
pub const FLOOR: f32 = -0.95;

/// How far from the eye a thing may reach, in metres. Haze hides what is far, but lies low: at the height
/// of the floor hardly anything is seen past 60 m, high in the sky almost all.
pub const REACH: f32 = 200.0;

/// The world behind the panels, there while it is a child of the root of the app's view: the shell's own
/// floor and sky, and on it each [`thing`] that is its child. It takes no room in the view.
///
/// It is left out where the app may not have one. One app may: the one a distro gives the grant `world`,
/// or in a window the one that the program which opens it names.
/// It is never an error: S4 takes the kind.
///
/// ```
/// use s4_conduit::{
///     models::Pose,
///     s4_rui::{BuildError, View, view},
///     world::{Body, FLOOR, thing, world},
/// };
///
/// fn page(tree: &Body, outside: bool) -> Result<View<()>, BuildError> {
///     let page = view::column().text("The garden");
///     // On the floor, two metres ahead.
///     let pose = Pose { at: [0.0, FLOOR, -2.0], ..Pose::IDENTITY };
///     // It bows as it comes, and then sways in the wind.
///     let tree = thing(tree, pose)?.clip("bow").then("sway");
///     Ok(View::new(if outside { page.child(world()?.child(tree)) } else { page }))
/// }
/// ```
pub fn world<M>() -> Result<NodeBuilder<M>, BuildError> {
    extension::node(WORLD, MAJOR).map(NodeBuilder::optional)
}

/// A [`world`] without the shell's floor and the hills behind it, for an app that brings its own ground as
/// things: from under the feet to its horizon, over which the sky fades into haze. Its things have no shade
/// under them either, as that lies on the shell's floor.
///
/// Name the ground before what stands on it: there is room for so much in a world, and what is named first
/// gets it. A model's own coordinates end 20 m from its middle: a larger ground needs a `scale`.
pub fn without_floor<M>() -> Result<NodeBuilder<M>, BuildError> {
    Ok(world()?.prop(HAS_FLOOR, Value::Bool(false)))
}

/// A thing in a [`world`], which looks as `body` does and stands at `pose`: in metres, as seen from the
/// eye of who looks straight ahead, with x to the right, y up, and what is ahead towards -z.
///
/// It shows once its files have come, and as another body's come it keeps the last until all are there, if
/// there is room for both. That goes by the node: give things that come and go a key each. The shell
/// doesn't draw one that is out of the bounds of [`models::limits`], reaches further than [`REACH`],
/// or is too much beside the others, and its log says why.
pub fn thing<M>(body: &Body, pose: Pose) -> Result<Thing<M>, BuildError> {
    let Pose { at, turn, scale } = pose;
    let numbers = Transform { translation: at, rotation: turn, scale }.to_array();
    // One that is no number is no place to stand at: the shell is told of none.
    let numbers = numbers.map(|number| FiniteF64::new(number.into()).map(Value::Float));
    let pose = numbers.into_iter().collect::<Result<_, _>>().unwrap_or_default();
    let node = extension::node(THING, MAJOR)?.optional().files(body.0.iter().cloned());
    Ok(Thing(node.prop(POSE, Value::Array(pose))))
}

/// A [`thing`], to be a child of its [`world`]. It rests unless it plays a clip of its model.
///
/// One clip goes over into the next softly, in some 0.3 s. A clip goes on as the thing has another place or
/// another body, whose clip of the same name it then plays from there on.
pub struct Thing<M>(NodeBuilder<M>);

impl<M> Thing<M> {
    /// By which it is the same thing, among those of its world.
    pub fn key(self, key: impl Into<Key>) -> Self {
        Self(self.0.key(key))
    }

    /// It plays the clip of this name, from when it first shows. One that repeats goes on, and begins
    /// anywhere in it, so that things which play the same don't move as one; any other holds its last pose.
    /// With a name that its model doesn't have it rests, and the shell's log says so.
    ///
    /// Named together with another body it begins with that: until all files of that came, the last one goes on
    /// in what it played.
    pub fn clip(self, name: &str) -> Self {
        self.says(CLIP, Value::Text(name.into()))
    }

    /// Once its clip is over, it plays the one of this name: the app need not wait for that. If that one
    /// ends too, it holds its last pose. After a clip that repeats it never comes.
    pub fn then(self, name: &str) -> Self {
        self.says(THEN, Value::Text(name.into()))
    }

    /// It plays its clip anew each time this is another number than before. As it first shows the clip plays
    /// once, whatever the number, and without one it is 0.
    pub fn again(self, number: u32) -> Self {
        self.says(AGAIN, Value::Integer(number.into()))
    }

    fn says(self, name: &str, value: Value) -> Self {
        Self(self.0.prop(name, value))
    }
}

impl<M> From<Thing<M>> for Node<M> {
    fn from(Thing(node): Thing<M>) -> Self {
        node.into()
    }
}

/// What a [`thing`] looks like: the files of a model and of its groups. Make it once and keep it, as it
/// reads all of them; a clone shares them. Each is sent to the shell once, for all the things that have it.
#[derive(Clone, Debug)]
pub struct Body(Vec<File>);

impl Body {
    /// Of `model` and the `groups` that it names, in its order. Fails unless these are they, and within the limits.
    pub fn new(model: &Model, groups: &[&Group]) -> models::Result<Body> {
        Ok(Body(model.files(groups)?.iter().map(|bytes| File::new(bytes, "")).collect()))
    }
}

/// A world as the document has it.
#[derive(Clone, Debug, PartialEq)]
pub struct World {
    /// Whether the shell's floor is there.
    pub floor: bool,
    pub things: Vec<Named>,
}

/// A thing as the document names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub node: NodeId,
    /// Its model's file, then those of the model's groups, in its order: as the app says.
    pub files: Vec<Name>,
    /// Where it stands, if the app says a place.
    pub pose: Option<Pose>,
    pub plays: Plays,
}

/// What a [`Thing`] plays: the names of its clip and of the one after that, and the number that changes for
/// the clip to play again.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plays {
    pub clip: Option<String>,
    pub then: Option<String>,
    pub again: u64,
}

/// Its kinds, for both sides to say that they speak them.
pub(crate) fn kinds() -> impl Iterator<Item = TypeRef> {
    [WORLD, THING].into_iter().filter_map(|name| crate::kind(name, MAJOR))
}

/// The world of the view whose `root` this is, if it has one. A thing of which the document names no
/// files has none.
pub(crate) fn of(root: &WidgetInstance) -> Option<World> {
    let is = |node: &&WidgetInstance, kind| node.kind.as_str() == kind && node.kind.major() == MAJOR;
    let world = root.children.iter().find(|child| is(child, WORLD))?;
    let things = world.children.iter().filter(|child| is(child, THING)).map(named).collect();
    Some(World { floor: world.props.get(HAS_FLOOR) != Some(&Value::Bool(false)), things })
}

fn named(node: &WidgetInstance) -> Named {
    let files = match node.props.get(FILES_PROPERTY) {
        Some(Value::Array(files)) => files.iter().map(name).collect(),
        _ => None,
    };
    // Of a name that is too long for a clip there is so much that it is still none's.
    let cut = |text: &String| text.chars().take(limits::NAME + 1).collect();
    let text = |name| if let Some(Value::Text(text)) = node.props.get(name) { Some(cut(text)) } else { None };
    let again = if let Some(&Value::Integer(Integer::Unsigned(number))) = node.props.get(AGAIN) { number } else { 0 };
    let plays = Plays { clip: text(CLIP), then: text(THEN), again };
    Named { node: node.id, files: files.unwrap_or_default(), pose: pose(node), plays }
}

fn name(file: &Value) -> Option<Name> {
    if let Value::Bytes(name) = file { name.as_slice().try_into().ok() } else { None }
}

fn pose(node: &WidgetInstance) -> Option<Pose> {
    let Some(Value::Array(numbers)) = node.props.get(POSE) else { return None };
    let number = |number: &Value| if let Value::Float(number) = number { Some(number.get() as f32) } else { None };
    let numbers: Vec<_> = numbers.iter().map(number).collect::<Option<_>>()?;
    let Transform { translation, rotation, scale } = Transform::from_array(numbers.try_into().ok()?);
    Some(Pose { at: translation, turn: rotation, scale })
}
