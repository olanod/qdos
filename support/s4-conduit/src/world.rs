//! What an app says of the world behind the panels: that there is to be one, and what stands in it. S4
//! has no words for a world yet, so these are qdos's own. They are named here alone.

use std::{ops::RangeInclusive, time::Duration};

use models::{Group, Model, Name, Pose, limits};
use s4_protocol::{
    FILES_PROPERTY, FiniteF64, Identifier, Integer, NodeId, TypeRef, UiEvent, Value, WidgetInstance, spatial::Transform,
};
use s4_rui::{BuildError, File, Key, Node, NodeBuilder, extension};

use crate::LIMITS;

/// S4 sends no larger file, and the shell would never hear of it. A group's is smaller.
const _: () = assert!(limits::MODEL_BYTES <= LIMITS.max_flow_credit as usize);

const WORLD: &str = "qdos.world";
const THING: &str = "qdos.thing";
const MAJOR: u16 = 1;
/// A thing's property, as a `Transform` of S4 is written. Its files are in S4's own.
const POSE: &str = "pose";
/// Whether that is from the eye wherever its world goes.
const IN_SKY: &str = "in-sky";
/// The name of the screen of its model that its child shows on.
const SCREEN: &str = "screen";
/// How many characters of text go across that.
const COLUMNS: &str = "columns";
/// The clip that it plays, and the one after that, by their names; and a number, which changes for the clip to
/// play again.
const CLIP: &str = "clip";
const THEN: &str = "then";
const AGAIN: &str = "again";
/// Where in its clip it is to be, and how many milliseconds it takes to come there.
const AT: &str = "at";

/// The world's, if it says so: whether the shell's floor is there.
const HAS_FLOOR: &str = "floor";
/// The world's too: from where it is seen, as a way of places, each a `POSE` and how many milliseconds it takes to
/// come there; and whether a haze comes in place of the way.
const SEEN: &str = "seen";
const FADES: &str = "fades";
/// The world's too: whether its app is to be told once it is there, by an action of this name, with the `POSE`.
const ARRIVES: &str = "arrives";
/// The world's too: whether its app is to be told as the user pulls at it, by actions of this name, each with the
/// numbers of a [`Pull`].
const PULLED: &str = "pulled";

/// How high the shell's own floor is, in metres from the eye of who sees it.
pub const FLOOR: f32 = -0.95;

/// How far from the eye a thing may reach, in metres, or from the origin of a world that [`goes`] elsewhere, in its
/// own; and how far away that origin may be. Haze hides what is far, but lies low: at the height of the floor hardly
/// anything is seen past 60 m, high in the sky almost all.
pub const REACH: f32 = 200.0;

/// How many places a way may have on which a world [`goes`].
pub const WAY: usize = 8;

/// How long it may take to each: a shorter or a longer time is as the nearest of these, but for none at all.
pub const TIMES: RangeInclusive<Duration> = Duration::from_millis(300)..=Duration::from_secs(5);

/// How many times the length of its clip a thing may be from the start of that at the most, either way.
const FAR: f64 = 1e6;

/// How many characters of text may go across a view on the screen of a thing: the fewest if its app says nothing.
pub const ACROSS: RangeInclusive<u32> = 18..=36;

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

/// Has the `world`, one [`without_floor`], seen from elsewhere, and go there by a `way`: each pose is where the world's
/// origin is from the eye, with the turn and the even scale of all things that stand in it. Without this the origin is
/// at the eye.
///
/// **The way.** The world rests at the last pose. If that is another than it had, it goes there softly:
///
/// - It passes the poses before without a stop, and takes so long to each from the one before.
/// - It turns about its origin, so that who is over a round ground stays over it. What is to stay in view on the way,
///   though it is not at the origin, needs some poses in between.
/// - It begins once all things that are named with it are there: at once, if their files came [`ahead`]. No file is
///   sent again.
/// - A way named meanwhile goes on from where the world is, as fast as it was, but no nearer or farther, larger or
///   smaller than at any pose named.
/// - Without any time to its last pose the world follows: it is there in a few frames, as under the fingers of a user
///   who [`pulled`] at it. That is not the end of a way: what a screen in the world shows stays, and no app is told
///   that it [`arrives`].
///
/// **To look out for:**
///
/// - The first pose is there at once. Name one from the first view of the world on, as another world is made for it
///   later.
/// - A way with a pose that is none, too far away, or scaled beyond [`models::limits::SCALE`] is refused as a whole:
///   the world stays where it is, and the shell's log says why.
/// - The panels stay where they are.
/// - Someone who sits still with glasses on may feel ill as the world goes about them: [`fades`] spares them that.
///
/// **A small scale** is how to see all of a large ground. One of 25 m to its middle would be hidden by haze from 80 m
/// away; but at a quarter it looks the same from 20 m, and clear. In the glasses it then is a small one nearby, like a
/// globe, as the user's two eyes are as far apart as ever.
///
/// ```
/// use std::time::Duration;
///
/// use s4_conduit::{
///     models::Pose,
///     s4_rui::{BuildError, NodeBuilder},
///     world::{goes, without_floor},
/// };
///
/// /// A round ground, whose middle is the world's origin, from its top or from afar.
/// fn round<M>(afar: bool) -> Result<NodeBuilder<M>, BuildError> {
///     let on_top = Pose { at: [0.0, -26.5, 0.0], ..Pose::IDENTITY };
///     let globe = Pose { at: [0.0, 0.0, -20.0], scale: [0.25; 3], ..Pose::IDENTITY };
///     Ok(goes(without_floor()?, &[(if afar { globe } else { on_top }, Duration::from_secs(2))]))
/// }
/// ```
pub fn goes<M>(world: NodeBuilder<M>, way: &[(Pose, Duration)]) -> NodeBuilder<M> {
    let to = |&(pose, time): &(Pose, Duration)| {
        let millis = within(time).as_millis() as u64;
        Value::Array(vec![numbers(pose), Value::Integer(millis.into())])
    };
    world.prop(SEEN, Value::Array(way.iter().map(to).collect()))
}

/// The same as a [`world`] that [`goes`] to this pose, but without the way: a haze comes before all of it and goes
/// again, in so long together, and it has the new pose from the middle of that time on.
pub fn fades<M>(world: NodeBuilder<M>, pose: Pose, time: Duration) -> NodeBuilder<M> {
    goes(world, &[(pose, time.max(*TIMES.start()))]).prop(FADES, Value::Bool(true))
}

/// Tells the app each time that the `world`, one that [`goes`] or [`fades`] elsewhere, is there: by the message that
/// `map` makes of the way's last pose, once the world rests at it and no haze is before it any more. So something can
/// begin there, or what was left behind can go, however long it took.
///
/// - The first pose counts too, as the world shows; and so does one named again before the world set out, as it is
///   there still. Else it comes only if the last pose is another than before.
/// - Ask for it from the first view of the world on: of a place where the world rested already as the app began to ask
///   it never hears.
/// - It comes once, also if the view changes just then; but not for a pose if the app named another before the world
///   was there, nor from a shell that draws no world.
/// - The app may have named another pose as it comes: look whether it is the one named last, which it equals.
///
/// ```
/// use std::time::Duration;
///
/// use s4_conduit::{
///     models::Pose,
///     s4_rui::{BuildError, NodeBuilder},
///     world::{arrives, goes, without_floor},
/// };
///
/// #[derive(Clone)]
/// enum Message {
///     Arrived(Pose),
/// }
///
/// fn garden(to: Pose) -> Result<NodeBuilder<Message>, BuildError> {
///     arrives(goes(without_floor()?, &[(to, Duration::from_secs(2))]), Message::Arrived)
/// }
/// ```
pub fn arrives<M>(
    world: NodeBuilder<M>,
    map: impl Fn(Pose) -> M + Send + 'static,
) -> Result<NodeBuilder<M>, BuildError> {
    world.prop(ARRIVES, Value::Bool(true)).on_structured_action(ARRIVES, move |at| pose(&at).map(&map))
}

/// How the user pulls at a world, by whatever they do it with. With the glasses they only press.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pull {
    /// How far they did since they began: not at all as they take hold of it, or if they only press.
    pub by: Move,
    /// How fast as they let go, in a second; none until then.
    pub speed: Option<Move>,
}

/// How far, or how fast, a world is pulled.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Move {
    /// In radians, as in the middle of what the user sees, and `up` too.
    pub right: f32,
    pub up: f32,
    /// How often it came twice as near, or if negative, went twice as far away.
    pub nearer: f32,
}

impl From<[f32; 3]> for Move {
    fn from([right, up, nearer]: [f32; 3]) -> Move {
        Move { right, up, nearer }
    }
}

impl From<Move> for [f32; 3] {
    fn from(Move { right, up, nearer }: Move) -> [f32; 3] {
        [right, up, nearer]
    }
}

/// Tells the app as the user pulls at the `world` where no panel is, with a finger or a mouse's button, two fingers, or
/// a wheel: by the message that `map` makes of each [`Pull`]. What the world does then is the app's to say, as by a way
/// without any time ([`goes`]).
///
/// **What comes, in order:**
///
/// 1. The first, as a finger or the button is put down there, with no way yet. Whatever the world does by itself should
///    stop then until the end, as nothing is to move under a finger. Add and take away nothing in answer to it, or a
///    press on a [`screen`](Thing::screen) may be lost.
/// 2. Those as they pull. Each says all that the user did since they began, and the next is sent only once the app has
///    taken the last, so there may be fewer.
/// 3. The end, which always comes if the app was told of that pull before. The one after it begins anew.
///
/// **To look out for:**
///
/// - The app hears of each press beside the panels too, also of one on a screen, which is pressed all the same: an end
///   with no way and no speed, after the press.
/// - With the glasses, which can't pull, it hears of a press beside the panels by that end alone, with no first before
///   it; and of one on a screen by nothing but the press.
/// - At a side of a phone from where a swipe aside goes back, it doesn't hear of the first finger as that is put down,
///   as it may be the phone's: only once it goes up or down, and then with that way, or as it presses. Of a swipe aside
///   it hears nothing. So the world may go on under a finger that rests there.
/// - It doesn't hear of a pull that began before it asked, and it may hear of none while it names a new place each
///   millisecond.
///
/// ```
/// use s4_conduit::{
///     s4_rui::{BuildError, NodeBuilder},
///     world::{Pull, pulled, without_floor},
/// };
///
/// #[derive(Clone)]
/// enum Message {
///     Pulled(Pull),
/// }
///
/// fn garden() -> Result<NodeBuilder<Message>, BuildError> {
///     pulled(without_floor()?, Message::Pulled)
/// }
/// ```
pub fn pulled<M>(
    world: NodeBuilder<M>,
    map: impl Fn(Pull) -> M + Send + 'static,
) -> Result<NodeBuilder<M>, BuildError> {
    world.prop(PULLED, Value::Bool(true)).on_structured_action(PULLED, move |of| pull(&of).map(&map))
}

/// A thing in a [`world`], which looks as `body` does and stands at `pose`: in metres, as seen from the
/// eye of who looks straight ahead, with x to the right, y up, and what is ahead towards -z.
///
/// It shows once its files have come, and as another body's come it keeps the last until all are there, if
/// there is room for both. That goes by the node: give things that come and go a key each. The shell
/// doesn't draw one that is out of the bounds of [`models::limits`], reaches further than [`REACH`],
/// or is too much beside the others, and its log says why.
pub fn thing<M>(body: &Body, pose: Pose) -> Result<Thing<M>, BuildError> {
    let node = extension::node(THING, MAJOR)?.optional().files(body.0.iter().cloned());
    Ok(Thing(node.prop(POSE, numbers(pose))))
}

/// The files of a `body` that a [`world`] will soon need, as its child: they come ahead, and nothing shows of them. A
/// [`thing`] that has this body later shows at once, and a way that is named with it begins at once.
///
/// - Name these after all things, as files come in the order of the document.
/// - Go on naming one until the document has a thing of that body, or the files are dropped.
/// - What a thing had and is named ahead now is there already, and counts too.
///
/// **The room** for what comes ahead is less, so that it leaves some to what things need:
/// [`AHEAD_FILES`](crate::AHEAD_FILES) files, and [`AHEAD_BYTES`](crate::AHEAD_BYTES) in all. A file past that doesn't
/// come, and the log says so. Nor does it once a thing has that body, which then isn't drawn: only after a view that
/// names it neither ahead nor in a thing.
///
/// **With all else** that the view names, stay within:
///
/// - [`VIEW_FILES`](crate::VIEW_FILES) for all its files. Past that those of new things wait, and its way with them,
///   until it names fewer.
/// - [`WORLD_BYTES`](crate::WORLD_BYTES) and [`AHEAD_BYTES`](crate::AHEAD_BYTES) added up, for the files of things and
///   what comes ahead. Past that all that is only ahead goes as a file of a thing comes, and is as one that didn't
///   come.
pub fn ahead<M>(body: &Body) -> Result<NodeBuilder<M>, BuildError> {
    Ok(extension::node(THING, MAJOR)?.optional().files(body.0.iter().cloned()))
}

/// The pose as a property. One that is no number is no place to be at: the shell is told of none.
fn numbers(Pose { at, turn, scale }: Pose) -> Value {
    floats(Transform { translation: at, rotation: turn, scale }.to_array())
}

/// None of them unless each is a number.
fn floats(numbers: impl IntoIterator<Item = f32>) -> Value {
    let numbers = numbers.into_iter().map(|number| FiniteF64::new(number.into()).map(Value::Float));
    Value::Array(numbers.collect::<Result<_, _>>().unwrap_or_default())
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

    /// It stands in the sky, as a moon does: its pose is from the eye for good, not in the world.
    ///
    /// - It keeps that place and that size, in metres of the eye, however its world [`goes`], is turned or scaled, or
    ///   follows as the user [`pulled`] at it. So it is still against the sky, and looks as far away as that: a thing
    ///   in the world, however far, turns with the world and looks as near as what one turns.
    /// - It must not reach further than [`REACH`], though it may look much larger and further away: from there both
    ///   eyes see the same of it.
    /// - Haze hides less of it the higher up it is, and all of it as the world [`fades`]. What is nearer hides it, and
    ///   it hides what is further off. It has no shade on the floor.
    /// - A view on its [`screen`](Thing::screen) that is more than a picture doesn't show while the world goes
    ///   elsewhere, though the thing stays still. That and all else is as with any thing.
    ///
    /// It is in its new place at once, as any thing with another pose. One that is to begin to stand here, or to end,
    /// without a jump needs the pose there at which it shows now. That is its pose in the world, moved by the one from
    /// which the world is seen; and the world has to be at rest.
    pub fn in_sky(self) -> Self {
        Self(self.0.prop(IN_SKY, Value::Bool(true)))
    }

    /// Its model's screen of this name shows `view`: a picture, or a few short lines, or a button. With a name that its
    /// model doesn't have, the shell's log says so.
    ///
    /// **An image alone** (`view::image`) fills the screen from its middle, and what of it is past the screen's outline
    /// is left out.
    ///
    /// - It is in the world as the rest of the thing, from however far away: what is before it hides it.
    /// - Until it came, and if the shell can't show it, the model's own screen shows.
    /// - Any number of things may have one, and all of them count to the room that a view has for pictures
    ///   ([`VIEW_PIXELS`](crate::VIEW_PIXELS)).
    ///
    /// **Any other view** is on one screen in a world: that of the first thing which names one.
    ///
    /// - It fills the screen, cut by its outline, with some 18 characters across or as many as
    ///   [`columns`](Thing::columns) says, and stands in its middle, up and down; if it is too high for that, its end
    ///   is cut off. How large a screen is for a view of some size, [`models::screen_around`] says.
    /// - The user reads it only from near by: from further off, or far aside, and while the world goes elsewhere, the
    ///   model's own screen shows.
    /// - Keep the way to it free: what stands or moves before the screen, such as an arm in a clip, hides what is
    ///   behind the text, but the text itself is drawn over it.
    /// - Volumes don't show in it, nor pictures.
    ///
    /// **Buttons and links** can be pressed there, and nothing else: a switch, a field or a choice only shows.
    ///
    /// - A look at the screen and a press are for the button under the look; beside all, for the only one, if there is
    ///   just one.
    /// - Name what it does on a panel too, as neither the keys nor the voice come to a screen.
    /// - A press may come for what the screen said a moment ago, if the buttons are the same since. So a question that
    ///   changes should change its button too: "Clear" and "Water" rather than "Yes" for both.
    ///
    /// ```
    /// use s4_conduit::{
    ///     s4_rui::view,
    ///     world::Thing,
    /// };
    ///
    /// fn waters<M: Clone + 'static>(can: Thing<M>, open: M) -> Thing<M> {
    ///     can.screen("front", view::column().text("2 of 5 beds").child(view::button("The plan", open)))
    /// }
    /// ```
    pub fn screen(self, name: &str, view: impl Into<Node<M>>) -> Self {
        Self(self.0.prop(SCREEN, Value::Text(name.into())).child(view))
    }

    /// The view on its [`screen`](Thing::screen) has so many characters of text across, within [`ACROSS`], and
    /// all of it is as much smaller: so there is room for a page on a thing that is large or near.
    pub fn columns(self, number: u32) -> Self {
        self.says(COLUMNS, Value::Integer(number.into()))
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

    /// It doesn't play its clip, but goes to this `place` in it and stays there: 0 is the clip's start, and 1 its end.
    /// So it moves without another pose, for which its world would be made anew.
    ///
    /// - It goes softly, forwards or back, and takes so long, up to the most of [`TIMES`]. As it first shows it is
    ///   there at once.
    /// - Without any time it follows: it is there in a few frames, as under the finger of who [`pulled`] at it.
    /// - If another place is named meanwhile, it goes on to that from where it is, as fast as it was: so it may first
    ///   go on the other way for a moment, and where it is too fast to stop there in time, it is there sooner.
    /// - A clip that repeats is a ring: 1.25 is where 0.25 is, but a whole round further on.
    /// - A thing that played goes the shorter way round to its first place. Once none is named, or one that is no
    ///   number, it plays on from where it is. What is to come [`then`](Thing::then) waits for that.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use s4_conduit::world::Thing;
    ///
    /// /// One of six seats of a wheel, whose clip `round` takes a seat once about it.
    /// fn seat<M>(seat: Thing<M>, nth: u8, turned: f64) -> Thing<M> {
    ///     seat.clip("round").at(turned + f64::from(nth) / 6.0, Duration::from_millis(400))
    /// }
    /// ```
    pub fn at(self, place: f64, time: Duration) -> Self {
        let millis = Value::Integer((time.as_millis() as u64).into());
        let place = FiniteF64::new(place).map(|place| Value::Array(vec![Value::Float(place), millis]));
        self.says(AT, place.unwrap_or(Value::Null))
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
    /// From where it is seen, if the app says that.
    pub seen: Option<Seen>,
    /// Whether its app is told as the user pulls at it.
    pub pulled: bool,
    pub things: Vec<Named>,
    /// The files of each body that it names [`ahead`]: its model's, then those of the model's groups.
    pub ahead: Vec<Vec<Name>>,
}

impl World {
    /// The files of each body that it names, of its things and ahead.
    pub fn bodies(&self) -> impl Iterator<Item = &Vec<Name>> {
        self.things.iter().map(|thing| &thing.files).chain(&self.ahead)
    }
}

/// From where a world is seen as the document has it: as [`goes`] and [`fades`] say.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    /// The places, each if it is a pose, and how long it takes to come there: at most one more than a [`WAY`] has.
    pub way: Vec<(Option<Pose>, Duration)>,
    pub fades: bool,
}

/// A thing as the document names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub node: NodeId,
    /// Its model's file, then those of the model's groups, in its order: as the app says.
    pub files: Vec<Name>,
    /// Where it stands, if the app says a place.
    pub pose: Option<Pose>,
    /// Whether that is from the eye, not in the world.
    pub in_sky: bool,
    pub plays: Plays,
    /// The name of the screen that shows a view, and that.
    pub screen: Option<(String, WidgetInstance)>,
    /// How many characters of text go across that.
    pub columns: u32,
}

/// What a [`Thing`] plays: the names of its clip and of the one after that, and the number that changes for
/// the clip to play again. Or where in its clip it is to be instead, and how long it takes to come there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plays {
    pub clip: Option<String>,
    pub then: Option<String>,
    pub again: u64,
    pub at: Option<(f64, Duration)>,
}

/// Its kinds, for both sides to say that they speak them.
pub(crate) fn kinds() -> impl Iterator<Item = TypeRef> {
    [WORLD, THING].into_iter().filter_map(|name| crate::kind(name, MAJOR))
}

/// The world of the view whose `root` this is, if it has one. A thing of which the document names no
/// files has none.
pub(crate) fn of(root: &WidgetInstance) -> Option<World> {
    let world = root.children.iter().find(|child| is(child, WORLD))?;
    let things = world.children.iter().filter(|child| is(child, THING));
    let (things, ahead): (Vec<_>, Vec<_>) = things.partition(|thing| thing.props.contains_key(POSE));
    let (things, ahead) = (things.into_iter().map(named).collect(), ahead.into_iter().map(files).collect());
    let seen = world.props.get(SEEN).map(|way| {
        let way = if let Value::Array(way) = way { way.iter().take(WAY + 1).map(place).collect() } else { vec![] };
        Seen { way, fades: asks(world, FADES) }
    });
    let floor = world.props.get(HAS_FLOOR) != Some(&Value::Bool(false));
    Some(World { floor, seen, pulled: asks(world, PULLED), things, ahead })
}

/// Where the world of the view with this `root` is to be in the end, by a way that takes a time, and what tells its app
/// that it is there, if that asks for it.
pub(crate) fn arrives_at(root: &WidgetInstance) -> Option<(Pose, UiEvent)> {
    let world = root.children.iter().find(|child| is(child, WORLD))?;
    let Some(Value::Array(way)) = world.props.get(SEEN) else { return None };
    let (to, time) = place(way.last()?);
    let to = to.filter(|_| !time.is_zero())?;
    Some((to, tells(world, ARRIVES, numbers(to))?))
}

/// Whether the app of the view with this `root` asks to be told as the user pulls at its world.
pub(crate) fn is_pulled(root: &WidgetInstance) -> bool {
    root.children.iter().find(|child| is(child, WORLD)).is_some_and(|world| asks(world, PULLED))
}

/// What tells it how they do, if it asks for that.
pub(crate) fn pulls(root: &WidgetInstance, Pull { by, speed }: Pull) -> Option<UiEvent> {
    let world = root.children.iter().find(|child| is(child, WORLD))?;
    let numbers = [by].into_iter().chain(speed).flat_map(<[f32; 3]>::from);
    tells(world, PULLED, floats(numbers))
}

/// What tells the app this `value` at its `world`, if it asks for what has this `name`.
fn tells(world: &WidgetInstance, name: &str, value: Value) -> Option<UiEvent> {
    let name = Identifier::new(name).ok().filter(|_| asks(world, name))?;
    Some(UiEvent::Action { node: world.id, name, value })
}

fn asks(node: &WidgetInstance, name: &str) -> bool {
    node.props.get(name) == Some(&Value::Bool(true))
}

fn is(node: &WidgetInstance, kind: &str) -> bool {
    node.kind.as_str() == kind && node.kind.major() == MAJOR
}

/// One of a way.
fn place(value: &Value) -> (Option<Pose>, Duration) {
    let (at, millis) = match value {
        Value::Array(place) => match &place[..] {
            [at, Value::Integer(Integer::Unsigned(millis))] => (pose(at), *millis),
            _ => (None, 0),
        },
        _ => (None, 0),
    };
    (at, within(Duration::from_millis(millis)))
}

/// The time of a way that is nearest to this, if it is any.
fn within(time: Duration) -> Duration {
    if time.is_zero() { time } else { time.clamp(*TIMES.start(), *TIMES.end()) }
}

fn files(node: &WidgetInstance) -> Vec<Name> {
    let files = if let Some(Value::Array(files)) = node.props.get(FILES_PROPERTY) { files } else { return vec![] };
    files.iter().map(name).collect::<Option<_>>().unwrap_or_default()
}

fn named(node: &WidgetInstance) -> Named {
    // Of a name that is too long for a clip there is so much that it is still none's.
    let cut = |text: &String| text.chars().take(limits::NAME + 1).collect();
    let text = |name| if let Some(Value::Text(text)) = node.props.get(name) { Some(cut(text)) } else { None };
    let number = |name| match node.props.get(name) {
        Some(&Value::Integer(Integer::Unsigned(number))) => number,
        _ => 0,
    };
    let [fewest, most] = [ACROSS.start(), ACROSS.end()].map(|&end| end.into());
    let columns = number(COLUMNS).clamp(fewest, most) as u32;
    let at = if let Some(Value::Array(at)) = node.props.get(AT) { held(at) } else { None };
    let plays = Plays { clip: text(CLIP), then: text(THEN), again: number(AGAIN), at };
    let screen = text(SCREEN).zip(node.children.first().cloned());
    let (pose, in_sky) = (node.props.get(POSE).and_then(pose), asks(node, IN_SKY));
    Named { node: node.id, files: files(node), pose, in_sky, plays, screen, columns }
}

fn held(at: &[Value]) -> Option<(f64, Duration)> {
    let &[Value::Float(place), Value::Integer(Integer::Unsigned(millis))] = at else { return None };
    Some((place.get().clamp(-FAR, FAR), Duration::from_millis(millis).min(*TIMES.end())))
}

fn name(file: &Value) -> Option<Name> {
    if let Value::Bytes(name) = file { name.as_slice().try_into().ok() } else { None }
}

fn pose(value: &Value) -> Option<Pose> {
    let Transform { translation, rotation, scale } = Transform::from_array(read(value)?.try_into().ok()?);
    Some(Pose { at: translation, turn: rotation, scale })
}

fn pull(value: &Value) -> Option<Pull> {
    match read(value)?[..] {
        [a, b, c] => Some(Pull { by: [a, b, c].into(), speed: None }),
        [a, b, c, d, e, f] => Some(Pull { by: [a, b, c].into(), speed: Some([d, e, f].into()) }),
        _ => None,
    }
}

/// The numbers that [`floats`] wrote.
fn read(value: &Value) -> Option<Vec<f32>> {
    let Value::Array(numbers) = value else { return None };
    let number = |number: &Value| if let Value::Float(number) = number { Some(number.get() as f32) } else { None };
    numbers.iter().map(number).collect()
}
