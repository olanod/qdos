//! The world behind the panels: a floor of hexagons under a sky, and the things on it, drawn by
//! `world.wgsl` first of all, so that nothing of an app's is ever behind it. The shade of leaves
//! sways on the floor, and clouds drift.

use std::{
    cmp::Reverse,
    f32::consts::{FRAC_PI_2, TAU},
    ffi::CStr,
    iter, mem,
    ops::{Deref, Range},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use ash::vk;
use models::{Detail, Group, Material, Model, Placed, Pose, limits};
use s4_conduit::{
    s4_protocol::NodeId,
    world::{FLOOR, Plays, REACH},
};
use scenery::{HIGHEST, HILLS, HORIZON, LOWEST, TILES, Texture, Textures};
use spatial::Matrix;

use super::{
    Binding, Draws, Gpu, Images, Mesh, Pipeline, STAGES, Staging, bytes, images, linear, mesh,
    moves::{Moves, Place},
    picture::{PART, lock},
    pipeline, set_layout, staged,
};
use crate::{
    Result,
    rare::{self, Rare},
    scene::Eye,
    watch::{self, Watch},
};

const SHADERS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/world.spv"));

/// How far away the floor ends, all but in haze there, and the sky is, in metres. What is further is over the
/// sky all the same, as that is drawn first and has no depth.
const FAR: f32 = 60.0;
const SKY: f32 = 70.0;
/// How long the leaves take to sway once, across and away, and how far, of their picture; and
/// how long the clouds take to drift by the whole of theirs.
const SWAYS: [Duration; 2] = [Duration::from_millis(10_500), Duration::from_millis(13_400)];
const SWAY: f32 = 0.012;
const DRIFTS: Duration = Duration::from_secs(625);
/// How long until it is drawn again where nothing else asks for a frame: the clouds and the shade go by
/// a pixel or two at most in that time, and their edges are soft. It is also how it comes to show once
/// it is made, which nothing else tells of.
const AGAIN: Duration = Duration::from_millis(100);
/// The colour of a thing's screen, as no view is on it yet.
const DARK: [u8; 3] = [17, 44, 37];
/// How dark the shade under a thing is that stands on the floor; and how high over it one is that
/// has none.
const SHADE: f32 = 0.6;
const ALOFT: f32 = 1.5;
/// How much of a sphere round the eye the glasses' view is, as a solid angle.
const VIEW: f32 = 0.28;
/// How many views the shades of a world cover before they fade, all of them together: one thing near can
/// have a shade as large as the view. As they are blended, each is drawn in full, whatever is over it: one
/// view of shade takes the A733's GPU 2.3 ms a frame. Reckoned by where the viewer is, not by where they
/// look, so that none goes as they turn their head.
const SHADED: f32 = 1.0;
/// How many more until none is left.
const FADES: f32 = 0.1;
/// How large a thing `looks` at the least to be drawn in high detail: about where the glasses stop
/// showing the difference.
const SMALL: f32 = 0.17;
/// The most things that a world draws, and the most corners and triangles of all of them together.
/// It is an outer limit and no promise of 60 frames a second: five agents of 48,000 triangles take the
/// A733's GPU some 2 ms a frame, but as many that all face the eye, each a few pixels large, take 6, and
/// it has 4 left beside the panels and the rest of a world.
const MOST: [usize; 3] = [32, 40_000, 50_000];
/// The most parts of all of them together: the thread of the frames reckons where each is, for every frame.
pub(super) const PARTS: usize = 256;
/// How many of the things that an app names in its world are looked at.
pub(crate) const GIVEN: usize = 64;
/// How many of a world's faults a line of the log has.
const FAULTS: usize = 3;

/// A corner of the floor, or of the sky from the eye, and where in its first picture.
#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    at: [f32; 3],
    uv: [f32; 2],
}

impl Vertex {
    const BINDING: Binding<'static> = Binding {
        stride: size_of::<Vertex>(),
        rate: vk::VertexInputRate::VERTEX,
        attributes: &[
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Vertex, at)),
            (vk::Format::R32G32_SFLOAT, mem::offset_of!(Vertex, uv)),
        ],
    };
}

/// A corner of a thing, in the frame of the part that moves it.
#[repr(C)]
#[derive(Clone, Copy)]
struct Corner {
    at: [f32; 3],
    normal: [f32; 3],
    /// Its colour, as open to the light as it is, and as its alpha which of the light's balls it is
    /// lit as.
    color: [u8; 4],
}

impl Corner {
    const BINDING: Binding<'static> = Binding {
        stride: size_of::<Corner>(),
        rate: vk::VertexInputRate::VERTEX,
        attributes: &[
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Corner, at)),
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Corner, normal)),
            (vk::Format::R8G8B8A8_UNORM, mem::offset_of!(Corner, color)),
        ],
    };
}

/// A corner of the shade under a thing: where on the floor, where from the shade's middle, whose
/// edge is 1 away, and how dark that is.
#[repr(C)]
#[derive(Clone, Copy)]
struct Shade {
    at: [f32; 3],
    out: [f32; 2],
    dark: f32,
}

impl Shade {
    const BINDING: Binding<'static> = Binding {
        stride: size_of::<Shade>(),
        rate: vk::VertexInputRate::VERTEX,
        attributes: &[
            (vk::Format::R32G32B32_SFLOAT, mem::offset_of!(Shade, at)),
            (vk::Format::R32G32_SFLOAT, mem::offset_of!(Shade, out)),
            (vk::Format::R32_SFLOAT, mem::offset_of!(Shade, dark)),
        ],
    };

    /// That of a thing with these ends, round and a little wider than it.
    fn under([[left, right], [bottom, _], [back, front]]: Ends) -> [Shade; 4] {
        let dark = SHADE * (1.0 - (bottom - FLOOR) / ALOFT).clamp(0.0, 1.0);
        [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]].map(|out| {
            let [x, z] = [(left, right, out[0]), (back, front, out[1])]
                .map(|(from, to, out)| (from + to) / 2.0 + 0.6 * (to - from) * out);
            Shade { at: [x, FLOOR, z], out, dark }
        })
    }

    /// How much of a view one with these corners covers at the most, whichever way one looks.
    fn covers([from, .., to]: &[Shade; 4]) -> f32 {
        // The solid angle over the floor between straight below the eye and there.
        let until = |x: f32, z: f32| (x * z / (-FLOOR * (x * x + z * z + FLOOR * FLOOR).sqrt())).atan();
        let ([left, _, back], [right, _, front]) = (from.at, to.at);
        let covers = until(right, front) - until(left, front) - until(right, back) + until(left, back);
        (covers / VIEW).min(1.0)
    }

    /// The same with so many views of shade `left`, less what it covers: past those it fades
    /// over `FADES`, and then there is none, nor any after it. A thing that comes down below
    /// `ALOFT` counts whole at once, as its shade costs, however faint: it may take that of one after it.
    fn fitted(shade: [Shade; 4], left: &mut f32) -> Option<[Shade; 4]> {
        *left -= Shade::covers(&shade);
        let part = (1.0 + *left / FADES).min(1.0);
        (part > 0.0).then(|| shade.map(|corner| Shade { dark: part * corner.dark, ..corner }))
    }
}

/// What `world.wgsl` is told of a frame, as it lays it out.
#[repr(C)]
struct Told {
    clip: Matrix,
    eye: [f32; 3],
    drift: f32,
    horizon: [f32; 3],
    sky_to: f32,
    sway: [f32; 2],
}

/// The things of a world, and whether the shell's floor is under them. Others are other `Things`, also if
/// a single one has changed.
#[derive(Clone)]
pub struct Things {
    pub floor: bool,
    each: Arc<[Thing]>,
    /// What they play, by their nodes. They are the same things as it changes.
    pub plays: Arc<[(NodeId, Plays)]>,
    /// Why others are not among them, for the log.
    pub refused: Arc<[String]>,
}

impl Things {
    pub fn new(floor: bool, each: impl IntoIterator<Item = Thing>) -> Things {
        Things { floor, each: each.into_iter().collect(), plays: Arc::default(), refused: Arc::default() }
    }

    /// Whether they are these, and not only like them; but none are as good as none.
    pub fn are(&self, other: &Things) -> bool {
        let none = self.is_empty() && other.is_empty();
        let same = self.floor == other.floor && self.refused == other.refused;
        same && (none || Arc::ptr_eq(&self.each, &other.each))
    }
}

/// None, on the shell's floor: the shell's own world.
impl Default for Things {
    fn default() -> Self {
        Things::new(true, [])
    }
}

impl Deref for Things {
    type Target = [Thing];

    fn deref(&self) -> &[Thing] {
        &self.each
    }
}

/// The world behind the panels, and the next, as its things change: a thread makes each, as that takes a
/// while. It is only a backdrop: if none can be made, that is said, and all goes on without.
pub struct Backdrop {
    world: Option<Arc<World>>,
    /// Where the next comes, if one is asked for.
    made: Option<Receiver<World>>,
    /// The thread, and where it is asked. It ends once nothing can ask it.
    maker: Option<(Sender<Asked>, JoinHandle<()>)>,
    /// What is in the world made last, or in the next.
    things: Things,
    watch: Watch,
}

/// What the maker's thread is asked.
enum Asked {
    /// To make a world of these things, and where it is to go.
    Make(Things, Sender<World>),
    /// To free what is done with: so much at once would hold a frame up.
    Free(Box<dyn Send>),
    /// To have the log say how far the world gives way; or nothing more of the last world, as that is gone.
    Says(String),
    Gone,
    /// To have the log say, if there is a line, which things are to play a clip that they don't have.
    Plays(Option<String>),
}

impl Backdrop {
    /// Begins to make the first, of these `things`, for `gpu`.
    pub fn begin(gpu: &Gpu, things: &Things) -> Backdrop {
        let (device, memory, render_pass) = (gpu.device.clone(), gpu.memory, gpu.render_pass);
        let ((ask, asked), (next, made)) = (mpsc::channel(), mpsc::channel());
        let _ = ask.send(Asked::Make(things.clone(), next));
        let makes = move || {
            // SAFETY: the GPU's own, which is valid for good.
            let ground = unsafe { Ground::new(device, memory, render_pass, Textures::compute()) };
            let Ok(ground) = ground.inspect_err(|e| eprintln!("no world behind the panels: {e}")) else { return };
            let ground = Arc::new(ground);
            // Of what is not drawn at all, of what is left out for the panels, and of clips.
            let mut log = [(); 3].map(|()| Rare::default());
            loop {
                let now = Instant::now();
                log.iter_mut().filter_map(|line| line.due(now)).for_each(|line| eprintln!("{line}"));
                let after = log.iter().filter_map(|line| line.after(now)).min();
                let Ok(first) = rare::next(&asked, after) else { return };
                // Only the one asked for last is waited for.
                let mut last = None;
                for one in first.into_iter().chain(asked.try_iter()) {
                    match one {
                        Asked::Make(things, next) => last = Some((things, next)),
                        Asked::Free(done) => drop(done),
                        Asked::Says(line) => log[1].says(Some(line)),
                        Asked::Plays(line) => log[2].says(line),
                        Asked::Gone => {
                            last = None;
                            log.iter_mut().for_each(|line| line.says(None));
                        }
                    }
                }
                if let Some((things, next)) = last {
                    let (world, faults) = World::new(ground.clone(), &things);
                    log[0].says(in_a_line(&faults));
                    // One that nobody waits for any more is dropped here.
                    let _ = next.send(world);
                }
            }
        };
        let failed = |e: &_| eprintln!("no world behind the panels: no thread to make it: {e}");
        let thread = thread::Builder::new().name("backdrop".into()).spawn(makes).inspect_err(failed);
        let maker = thread.ok().map(|thread| (ask, thread));
        Backdrop { world: None, made: Some(made), maker, things: things.clone(), watch: Watch::new(0) }
    }

    /// How long after a frame with it the next is due: at once as long as each copies a part of it, and while a
    /// thing in it moves, so that these are at the display's own pace. None if it isn't there, nor will be.
    pub fn again(&self) -> Option<Duration> {
        match &self.world {
            Some(world) if !world.is_there() || world.goes_on() => Some(Duration::ZERO),
            world => (world.is_some() || self.made.is_some()).then_some(AGAIN),
        }
    }

    /// Told, at `now`, how long the GPU `took` for the last frame, if that is known: the world gives way to
    /// the panels if it took too long, and comes back as there is room.
    pub fn took(&mut self, now: Duration, took: Option<Duration>) {
        if let Some(world) = &self.world
            && let Some(took) = self.watch.frame(now, took)
        {
            let line = world.gives_way(self.watch.step(), took);
            line.into_iter().for_each(|line| self.asks(Asked::Says(line)));
        }
    }

    /// The world to show, if one is to be shown, which `things` are to be in. The frames copy it to the GPU,
    /// and show it once it is there. As others are to be in it, it is the last one until the next is made;
    /// but if none is to be shown, the things go at once, so that the next doesn't begin with them; nor
    /// does it with a floor that it is not to have. What the things play changes in the world that shows.
    pub fn world(&mut self, things: Option<&Things>) -> Option<&Arc<World>> {
        match self.made.as_ref().map(Receiver::try_recv) {
            Some(Ok(world)) => {
                self.made = None;
                self.becomes(world);
            }
            // It can't be made: the log says why.
            Some(Err(TryRecvError::Disconnected)) => self.made = None,
            Some(Err(TryRecvError::Empty)) | None => {}
        }
        let world = self.world.as_ref()?;
        let bare = |floor| World::new(world.ground.clone(), &Things::new(floor, [])).0;
        let nothing = Things::new(self.things.floor, []);
        match things {
            None if !self.things.are(&nothing) => {
                let bare = bare(self.things.floor);
                // The next may have come by now.
                let done = (mem::replace(&mut self.things, nothing), self.made.take());
                self.asks(Asked::Free(Box::new(done)));
                self.becomes(bare);
                self.asks(Asked::Gone);
            }
            Some(things) if self.made.is_none() && !things.are(&self.things) => {
                if self.things.is_empty() && things.floor != self.things.floor {
                    let bare = bare(things.floor);
                    self.becomes(bare);
                }
                let last = mem::replace(&mut self.things, things.clone());
                self.asks(Asked::Free(Box::new(last)));
                let (next, made) = mpsc::channel();
                self.asks(Asked::Make(things.clone(), next));
                // Without the thread it says so.
                self.made = Some(made);
            }
            Some(things) if things.are(&self.things) && !Arc::ptr_eq(&things.plays, &self.things.plays) => {
                self.things.plays = things.plays.clone();
                // The next is told as it comes: those that show may still have other clips.
                if self.made.is_none() {
                    self.asks(Asked::Plays(world.plays(&self.things.plays)));
                }
            }
            _ => {}
        }
        self.world.as_ref().filter(|_| things.is_some())
    }

    /// Goes on with this world. The last frames may still use the last one: then they are who frees it.
    fn becomes(&mut self, world: World) {
        let (step, steps) = (self.watch.step(), world.steps.len());
        if let Some(last) = step.min(steps).checked_sub(1) {
            let what = &world.steps[last];
            let line = format!("The world comes as it gives way by {} of {steps} steps. The last: {what}", last + 1);
            self.asks(Asked::Says(line));
        }
        self.watch.changed(steps);
        world.step.store(step, Ordering::Relaxed);
        if let Some(last) = &self.world {
            world.goes_on_from(last);
        }
        self.asks(Asked::Plays(world.plays(&self.things.plays)));
        let last = self.world.replace(Arc::new(world));
        self.asks(Asked::Free(Box::new(last)));
    }

    fn asks(&self, one: Asked) {
        if let Some((ask, _)) = &self.maker {
            let _ = ask.send(one);
        }
    }
}

/// The shell and its window keep it until they end. They then wait for the thread, up to as long as it
/// makes what it was asked for, as the driver must not still be at work for it while the process ends.
impl Drop for Backdrop {
    fn drop(&mut self) {
        if let Some((ask, thread)) = self.maker.take() {
            drop(ask);
            // Its panic is said by itself.
            let _ = thread.join();
        }
    }
}

/// A thing in the world.
#[derive(Clone)]
pub struct Thing {
    /// Its node in its app's document, by which it is the same as it changes.
    pub node: NodeId,
    /// Which of its app's it is, for the log.
    pub nth: usize,
    /// As `Model::read` accepted it: only then has each part its parent before it, so that the way up ends.
    pub model: Arc<Model>,
    /// Those that the model names, in its order, as `Group::read` gave them.
    pub groups: Vec<Arc<Group>>,
    /// Where it stands: as seen from the eye, with y up and what is ahead towards -z.
    pub pose: Pose,
}

/// What of a world stays as its things change: its sky and its floor, what draws these, shades and
/// things, and what of the pictures for them is left to copy to the GPU. Dropped, it is destroyed: once
/// no world has it.
struct Ground {
    device: Arc<ash::Device>,
    memory: vk::PhysicalDeviceMemoryProperties,
    /// Of the sky, the floor, the shades and the things, in the order that they are drawn in.
    pipelines: Vec<Pipeline>,
    sky: Drawn,
    floor: Drawn,
    pictures: Images,
    /// Of the pictures.
    layout: vk::DescriptorSetLayout,
    sampler: vk::Sampler,
    left: Mutex<Vec<Staging>>,
}

impl Ground {
    /// That with these pictures, of which nothing is copied yet.
    ///
    /// # Safety
    /// `device` is valid, `memory` its GPU's, and `render_pass` its.
    unsafe fn new(
        device: Arc<ash::Device>,
        memory: vk::PhysicalDeviceMemoryProperties,
        render_pass: vk::RenderPass,
        Textures { tiles, leaves, sky, clouds, light }: Textures,
    ) -> Result<Ground> {
        // As `world.wgsl` has them.
        let pictures = [tiles, leaves, sky, clouds, light];
        // SAFETY: as the caller ensures; no padding in a `Vertex`, which is of floats.
        unsafe {
            let (mut textures, mut left) = (Vec::new(), Vec::new());
            for Texture { size, levels } in pictures {
                let levels: Vec<_> = levels.iter().map(|level| level.as_flattened()).collect();
                let (texture, staging) = staged(&device, &memory, vk::Format::R8G8B8A8_UNORM, size, &levels, PART)?;
                textures.push(texture);
                left.push(staging);
            }
            let [sky, floor] =
                [dome(), floor()].map(|(corners, triangles)| mesh(&device, &memory, &corners, &triangles));
            let (sky, floor) = (Drawn::whole(sky?), Drawn::whole(floor?));
            let repeated = linear(vk::SamplerAddressMode::REPEAT);
            let (layout, sampler) = set_layout(&device, textures.len() as u32, &repeated)?;
            let pictures = images(&device, layout, textures).inspect_err(|_| {
                device.destroy_descriptor_set_layout(layout, None);
                device.destroy_sampler(sampler, None);
            })?;
            // Before the rest that may fail, so that all of it goes with it.
            let (pipelines, left) = (Vec::new(), Mutex::new(left));
            let mut ground = Ground { device, memory, pipelines, sky, floor, pictures, layout, sampler, left };
            let sets = &[layout];
            for draws in [
                draws(c"vs_sky", c"fs_sky"),
                draws(c"vs_floor", c"fs_floor"),
                Draws { bindings: &[Shade::BINDING], blended: true, ..draws(c"vs_shade", c"fs_shade") },
                Draws { bindings: &[Corner::BINDING, Place::BINDING], closed: true, ..draws(c"vs_thing", c"fs_thing") },
            ] {
                ground.pipelines.push(pipeline(&ground.device, render_pass, &Draws { sets, ..draws })?);
            }
            Ok(ground)
        }
    }

    /// The meshes of the thing's shade on the `floor`, if there is one, and of the thing in high detail and
    /// in low, as far as it has them, with so much `left` for things and for shades, of which it takes what
    /// is drawn at first. It is in high detail only if that leaves what the `others` take at the least. What is
    /// about the viewer has no shade. All is reckoned as the thing is at rest, and its shade stays as it moves.
    fn meshes(
        &self,
        thing: &Thing,
        floor: bool,
        faults: &mut Vec<String>,
        (left, unshaded): &mut ([usize; 3], f32),
        others: [usize; 3],
    ) -> Result<(Weighs, Option<Drawn>, [Option<Drawn>; 2])> {
        let shapes = thing.placed(left, others)?;
        let ends = shapes.iter().flatten().next().ok_or("nothing of it is to be seen")?.ends;
        let (under, about) = (Shade::under(ends), is_about(ends));
        let mut shade = None;
        if floor && !about && under[0].dark > 0.0 {
            shade = Shade::fitted(under, unshaded);
            if shade.is_none() {
                faults.push(format!("thing {} of the world has no shade: there is too much of it already", thing.nth));
            }
        }
        let triangles = shapes.each_ref().map(|shape| shape.as_ref().map(|shape| shape.triangles.len() / 3));
        let weighs = Weighs { nth: thing.nth, triangles, shaded: shade.is_some(), away: away(ends), about };
        let (device, memory) = (&self.device, &self.memory);
        // SAFETY: its device, which is valid; no padding in a `Shade` or a `Corner`: they are of floats, and
        // of four bytes.
        let shade = shade.map(|shade| unsafe { mesh(device, memory, &shade, &grid(1, 1)) });
        let [high, low] = shapes.map(|shape| {
            shape.map(|Shape { corners, triangles, parts, .. }| -> Result<Drawn> {
                // SAFETY: as above.
                let mesh = unsafe { mesh(device, memory, &corners, &triangles)? };
                Ok(Drawn { mesh, parts })
            })
        });
        Ok((weighs, shade.transpose()?.map(Drawn::whole), [high.transpose()?, low.transpose()?]))
    }
}

/// The world: its ground, the shade under its things, then these. Dropped, it is destroyed: once no
/// frame uses it (`Used`).
pub struct World {
    ground: Arc<Ground>,
    /// Whether that's floor is drawn.
    floor: bool,
    shades: Steps,
    /// The meshes of its things, and what these do: the parts of one after the other are the instances.
    things: Steps,
    stands: Mutex<Vec<Stands>>,
    /// Whether a thing is on the move.
    goes_on: AtomicBool,
    /// The steps by which it gives way to the panels, each what it leaves out more than the last; and
    /// how many of them it is drawn at.
    steps: Vec<String>,
    step: AtomicUsize,
}

impl World {
    /// The world of these things, on this ground, and what of them is not drawn, and why: what is not a
    /// whole model, is too small or too large, reaches too far, has nothing to be seen, is one too many or
    /// has too many parts beside the others, or whose mesh can't be made.
    fn new(ground: Arc<Ground>, things: &Things) -> (World, Vec<String>) {
        let (floor, mut faults) = (things.floor, things.refused.to_vec());
        let (mut weights, mut made, mut left) = (Vec::new(), Vec::new(), (MOST, SHADED));
        let mut stands: Vec<Stands> = Vec::new();
        for (nth, thing) in things.iter().enumerate() {
            let mut less = left;
            let others = beside(thing, things[nth + 1..].iter(), left.0);
            let first: usize = stands.iter().map(|stands| stands.model.parts.len()).sum();
            let meshes = if first + thing.model.parts.len() > PARTS {
                Err("there is no room for its parts".into())
            } else {
                ground.meshes(thing, floor, &mut faults, &mut less, others)
            };
            match meshes {
                Ok((weighs, shade, mut drawn)) => {
                    left = less;
                    weights.push(weighs);
                    let instances = drawn.iter_mut().flatten().flat_map(|drawn| &mut drawn.parts);
                    instances.for_each(|(instance, _)| *instance += first as u32);
                    made.push((shade, drawn));
                    stands.push(Stands::new(thing));
                }
                Err(e) => faults.push(format!("thing {} of the world is not drawn: {e}", thing.nth)),
            }
        }
        let (steps, drawn) = steps(&weights);
        let (mut shades, mut things) = (Vec::new(), Vec::new());
        for (((shade, [high, low]), [shaded, highs, lows]), stands) in made.into_iter().zip(drawn).zip(&mut stands) {
            stands.gone = highs.end.max(lows.end);
            shades.extend(shade.map(|shade| (shaded, shade)));
            things.extend(high.map(|high| (highs, high)));
            things.extend(low.map(|low| (lows, low)));
        }
        let (stands, goes_on, step) = (Mutex::new(stands), AtomicBool::new(false), AtomicUsize::new(0));
        (World { ground, floor, shades, things, stands, goes_on, steps, step }, faults)
    }

    /// Whether all of it is copied: it can be drawn.
    pub fn is_there(&self) -> bool {
        lock(&self.ground.left).is_empty()
    }

    /// Records in `commands` that as much of it is copied as there is of `most` bytes, which it takes
    /// from those. It is copied only once these are `submitted`.
    ///
    /// # Safety
    /// `commands` are of its device, being recorded outside a render pass, and submitted before any
    /// others that use it.
    pub(super) unsafe fn copy(&self, commands: vk::CommandBuffer, most: &mut u64) {
        // SAFETY: as the caller ensures.
        lock(&self.ground.left).iter_mut().for_each(|left| unsafe { left.copy(commands, most) });
    }

    /// Told that the commands which copy are submitted. What it was copied from, of the pictures that
    /// are now there: no longer to be used once they are done.
    pub(super) fn submitted(&self) -> Vec<Staging> {
        lock(&self.ground.left).extract_if(.., Staging::submitted).collect()
    }

    /// Gives way to the panels by so many of its `steps` from the next frame on: what the log is to say of
    /// it, as the last frames `took` the GPU so long. None if nothing can be left out of it.
    pub(super) fn gives_way(&self, step: usize, took: Duration) -> Option<String> {
        let (before, took) = (self.step.swap(step, Ordering::Relaxed), 1000.0 * took.as_secs_f32());
        let what = self.steps.get(step.min(before))?;
        let (bound, steps) = (watch::BOUND.as_millis(), self.steps.len());
        let frames = format!("frames take the GPU {took:.1} ms of {bound}");
        Some(if step > before {
            format!("The world gives way by {step} of {steps} steps, as {frames}. The last: {what}")
        } else {
            format!("The world has room again, as {frames}: it gives way by {step} of {steps} steps. Until now: {what}")
        })
    }

    /// Has its things play this from the next frame on, by their nodes: what the log is to say of those that don't
    /// have what they are to play, if there are any.
    fn plays(&self, plays: &[(NodeId, Plays)]) -> Option<String> {
        let mut faults = Vec::new();
        let mut all = lock(&self.stands);
        for stands in &mut *all {
            let Some((_, plays)) = plays.iter().find(|(node, _)| *node == stands.node) else { continue };
            for name in [&plays.clip, &plays.then].into_iter().flatten() {
                if stands.model.clip(name).is_none() {
                    faults.push(format!("thing {} of the world has no clip {name:?}", stands.nth));
                }
            }
            stands.plays = plays.clone();
        }
        // The next frame tells.
        self.goes_on.store(!all.is_empty(), Ordering::Relaxed);
        in_a_line(&faults)
    }

    /// Has its things go on as they moved in the `last` world, which shows no more.
    fn goes_on_from(&self, last: &World) {
        let mut last = lock(&last.stands);
        for stands in &mut *lock(&self.stands) {
            if let Some(last) = last.iter_mut().find(|last| last.node == stands.node) {
                stands.moves = mem::take(&mut last.moves);
            }
        }
    }

    /// Whether the next frame has something in it elsewhere.
    fn goes_on(&self) -> bool {
        self.goes_on.load(Ordering::Relaxed)
    }

    /// Writes where the parts of the things that are drawn are at `time`, each in its instance's place.
    pub(super) fn places(&self, time: Duration, to: &mut [Place]) {
        let (step, mut goes_on, mut left) = (self.step.load(Ordering::Relaxed), false, to);
        for Stands { node, model, pose, plays, moves, gone, .. } in &mut *lock(&self.stands) {
            let (to, rest) = left.split_at_mut(model.parts.len());
            left = rest;
            if step < *gone {
                let poses = moves.poses(*node, model, plays, time);
                goes_on |= moves.goes_on(model);
                to.copy_from_slice(&Place::all(pose, &model.parts, poses));
            }
        }
        self.goes_on.store(goes_on, Ordering::Relaxed);
    }

    /// Records it at `time` for `eye`, whose part of the screen is set, with the `places` of its parts
    /// in this buffer from there on.
    ///
    /// # Safety
    /// It is there, and `commands` are of its device, being recorded in its render pass; the buffer is one of
    /// vertices of that device, and has the `PARTS` there.
    pub(super) unsafe fn record(
        &self,
        commands: vk::CommandBuffer,
        eye: &Eye,
        time: Duration,
        places: (vk::Buffer, u64),
    ) {
        let Ground { device, pipelines, sky, floor, pictures, .. } = &*self.ground;
        let (told, step) = (told(eye, time, self.floor), self.step.load(Ordering::Relaxed));
        let layers = [
            vec![sky],
            Vec::from_iter(self.floor.then_some(floor)),
            drawn_at(step, &self.shades),
            drawn_at(step, &self.things),
        ];
        for (&Pipeline { layout, handle }, all) in pipelines.iter().zip(layers) {
            // SAFETY: as the caller ensures; what it is told is floats only.
            unsafe {
                let graphics = vk::PipelineBindPoint::GRAPHICS;
                device.cmd_bind_pipeline(commands, graphics, handle);
                device.cmd_bind_descriptor_sets(commands, graphics, layout, 0, &[pictures.set], &[]);
                device.cmd_push_constants(commands, layout, STAGES, 0, bytes(&told));
                device.cmd_bind_vertex_buffers(commands, 1, &[places.0], &[places.1]);
                for Drawn { mesh, parts } in all {
                    mesh.bind(commands);
                    for &(instance, Range { start, end }) in parts {
                        device.cmd_draw_indexed(commands, end - start, 1, start, 0, instance);
                    }
                }
            }
        }
    }
}

impl Drop for Ground {
    fn drop(&mut self) {
        // SAFETY: they are its own, and not in use.
        unsafe {
            for &Pipeline { layout, handle } in &self.pipelines {
                self.device.destroy_pipeline(handle, None);
                self.device.destroy_pipeline_layout(layout, None);
            }
            self.device.destroy_descriptor_set_layout(self.layout, None);
            self.device.destroy_sampler(self.sampler, None);
        }
    }
}

/// How a layer of the world is drawn by these shaders: over what is, not blended, and without depth.
const fn draws(vertex: &'static CStr, fragment: &'static CStr) -> Draws<'static> {
    let constants = size_of::<Told>();
    let bindings = &[Vertex::BINDING];
    Draws { shaders: SHADERS, vertex, fragment, constants, sets: &[], bindings, closed: false, blended: false }
}

/// What the things after `thing` take at the least, as far as there is room for them beside it, with so
/// much `left`.
fn beside<'a>(thing: &Thing, after: impl Iterator<Item = &'a Thing>, left: [usize; 3]) -> [usize; 3] {
    let least = thing.least();
    after.map(Thing::least).fold([0; 3], |all, one| {
        let with = [0, 1, 2].map(|n| all[n] + one[n]);
        if (0..3).all(|n| least[n] + with[n] <= left[n]) { with } else { all }
    })
}

/// The first of the `faults` in a line, and how many there are more.
fn in_a_line(faults: &[String]) -> Option<String> {
    let (first, more) = faults.split_at(faults.len().min(FAULTS));
    let more = (!more.is_empty()).then(|| format!("and {} more faults", more.len()));
    let line = first.iter().cloned().chain(more).collect::<Vec<_>>().join("; ");
    (!line.is_empty()).then_some(line)
}

/// A mesh, and which of its indices are of which instance: that is where they are, if it is a thing's.
struct Drawn {
    mesh: Mesh,
    parts: Parts,
}

type Parts = Vec<(u32, Range<u32>)>;

impl Drawn {
    fn whole(mesh: Mesh) -> Drawn {
        let parts = vec![(0, 0..mesh.indices)];
        Drawn { mesh, parts }
    }
}

/// Each with the steps of its world that it is drawn at.
type Steps = Vec<(Range<usize>, Drawn)>;

/// Those drawn at a step; past its world's last, none.
fn drawn_at(step: usize, all: &Steps) -> Vec<&Drawn> {
    all.iter().filter(|(steps, _)| steps.contains(&step)).map(|(_, drawn)| drawn).collect()
}

/// A thing that is drawn: where it stands, and what it does there.
struct Stands {
    node: NodeId,
    nth: usize,
    model: Arc<Model>,
    pose: Pose,
    plays: Plays,
    moves: Moves,
    /// The step of its world from which on it is not drawn.
    gone: usize,
}

impl Stands {
    /// At rest, until it is told what it plays, and how long it is drawn.
    fn new(&Thing { node, nth, ref model, pose, .. }: &Thing) -> Stands {
        Stands { node, nth, model: model.clone(), pose, plays: Plays::default(), moves: Moves::default(), gone: 0 }
    }
}

/// Corners, each in the frame of its part, and the triangles between them, each by three of their numbers;
/// which of these each part moves; and the ends of all of it in the world, at rest.
struct Shape {
    corners: Vec<Corner>,
    triangles: Vec<u16>,
    parts: Parts,
    ends: Ends,
}

/// What of a thing the GPU's time goes to.
struct Weighs {
    nth: usize,
    /// How many it has in high detail and in low, as far as these are ever drawn.
    triangles: [Option<usize>; 2],
    shaded: bool,
    away: f32,
    /// Whether the viewer is on, in or under it.
    about: bool,
}

/// The steps by which a world of these things gives way, by what is seen least, and what each leaves out:
/// high detail, but for that of the nearest thing which has both and isn't about the viewer; the shades;
/// that too; and then thing by thing, the one of the most triangles first, but what is about the viewer
/// after all others. And at how many steps taken each thing's shade is drawn, and the thing in high detail
/// and in low.
fn steps(things: &[Weighs]) -> (Vec<String>, Vec<[Range<usize>; 3]>) {
    let both = (0..things.len()).filter(|&n| things[n].triangles.iter().all(Option::is_some));
    // A ground of both is not what one looks at, near as it is.
    let nearest = both.clone().filter(|&n| !things[n].about);
    let nearest = nearest.min_by(|&a, &b| things[a].away.total_cmp(&things[b].away));
    let mut says = Vec::new();
    // The number of the step that leaves `what` out, if there is any of it.
    let mut step = |any: bool, what: String| {
        says.extend(any.then_some(what));
        if any { says.len() } else { usize::MAX }
    };
    let others = step(both.count() > usize::from(nearest.is_some()), "only the nearest thing is in high detail".into());
    let shades = step(things.iter().any(|thing| thing.shaded), "no thing has a shade".into());
    let last = step(nearest.is_some(), "the nearest thing is in low detail too".into());
    let least = |n: usize| things[n].triangles.iter().flatten().last().copied().unwrap_or_default();
    let mut by_weight: Vec<_> = (0..things.len()).collect();
    by_weight.sort_by_key(|&n| (things[n].about, Reverse(least(n))));
    let mut gone = vec![0; things.len()];
    for n in by_weight {
        gone[n] = step(true, format!("thing {} is gone, of {} triangles", things[n].nth, least(n)));
    }
    let drawn = (0..things.len()).map(|n| {
        let thin = match things[n].triangles {
            [Some(_), Some(_)] => {
                if Some(n) == nearest {
                    last
                } else {
                    others
                }
            }
            [Some(_), None] => gone[n],
            [None, _] => 0,
        };
        [0..shades.min(gone[n]), 0..thin, thin..gone[n]]
    });
    let drawn = drawn.collect();
    (says, drawn)
}

impl Thing {
    /// Whether it is this one, of the same files and in the same place, whatever it plays.
    pub fn is(&self, other: &Thing) -> bool {
        let same = |(one, other): (&Arc<Group>, &Arc<Group>)| Arc::ptr_eq(one, other);
        (self.node, self.nth, self.pose) == (other.node, other.nth, other.pose)
            && Arc::ptr_eq(&self.model, &other.model)
            && self.groups.len() == other.groups.len()
            && self.groups.iter().zip(&other.groups).all(same)
    }

    /// How many things, corners and triangles it takes in high detail and in low.
    fn takes(&self) -> [[usize; 3]; 2] {
        [Detail::High, Detail::Low].map(|detail| {
            self.groups_in(detail).fold([1, 0, 0], |[things, corners, triangles], (_, group)| {
                [things, corners + group.corners.len(), triangles + group.triangles.len()]
            })
        })
    }

    /// The same in the least that it can be drawn in.
    fn least(&self) -> [usize; 3] {
        let [high, low] = self.takes();
        if low[2] > 0 { low } else { high }
    }

    /// Its shape in high detail and in low, as far as it has them: only in low where it looks small, or
    /// there is no room for more beside what the `others` take, which come after it. With so many things,
    /// corners and triangles `left`, what the first of these takes is gone. What there is no room for is refused
    /// before any of its corners is placed.
    fn placed(&self, left: &mut [usize; 3], others: [usize; 3]) -> Result<[Option<Shape>; 2]> {
        self.model.check(&self.groups.iter().map(|group| &**group).collect::<Vec<_>>())?;
        let Pose { at, turn, scale } = self.pose;
        if !at.iter().all(|c| c.is_finite()) || !turn.iter().map(|c| c * c).sum::<f32>().is_normal() {
            return Err("it is nowhere, or faces nowhere".into());
        }
        if !scale.iter().all(|scale| limits::SCALE.contains(scale)) {
            return Err("it is too small or too large".into());
        }
        if self.model.clips.iter().any(|clip| !clip.tracks.is_empty()) && self.may_reach() >= REACH {
            return Err("it may reach too far as it moves".into());
        }
        let takes = self.takes();
        if takes.iter().all(|[.., triangles]| *triangles == 0) {
            return Err("nothing of it is to be seen".into());
        }
        let fits =
            |takes: [usize; 3], others: [usize; 3]| takes[2] > 0 && (0..3).all(|n| takes[n] + others[n] <= left[n]);
        // One that has a single detail is drawn in that, whatever comes after it.
        let low = fits(takes[1], [0; 3]);
        let high = fits(takes[0], if low { others } else { [0; 3] });
        let low = low.then(|| self.in_detail(Detail::Low)).transpose()?;
        let small = low.as_ref().is_some_and(|low| looks(low.ends) < SMALL);
        let high = (high && !small).then(|| self.in_detail(Detail::High)).transpose()?;
        let first = high.as_ref().or(low.as_ref()).ok_or("there is no room for it")?;
        for (left, takes) in left.iter_mut().zip([1, first.corners.len(), first.triangles.len() / 3]) {
            *left -= takes;
        }
        Ok([high, low])
    }

    /// How far from the eye it may reach at the most, in whatever clips it is: each part turned as may be.
    fn may_reach(&self) -> f32 {
        let far = |at: [f32; 3]| at.iter().map(|c| c * c).sum::<f32>().sqrt();
        let Model { parts, groups, clips, .. } = &*self.model;
        // How far each part's own reach from it, and then those that move with it too.
        let mut reach = vec![0.0f32; parts.len()];
        for (placed, group) in groups.iter().zip(&self.groups) {
            let reach = &mut reach[usize::from(placed.part)];
            *reach = group.corners.iter().map(|corner| far(corner.at)).fold(*reach, f32::max);
        }
        let in_its = |poses: &mut dyn Iterator<Item = &Pose>, reach: f32| {
            let most = |[at, scale]: [f32; 2], pose: &Pose| {
                [at.max(far(pose.at)), pose.scale.into_iter().fold(scale, f32::max)]
            };
            let [at, scale] = poses.fold([0.0; 2], most);
            at + scale * reach
        };
        let mut all = 0.0f32;
        for (n, part) in parts.iter().enumerate().rev() {
            let tracks = clips.iter().flat_map(|clip| &clip.tracks).filter(|track| usize::from(track.part) == n);
            let mut poses = tracks.flat_map(|track| &track.keys).map(|key| &key.pose).chain([&part.rest]);
            let own = in_its(&mut poses, reach[n]);
            let under = part.parent.map_or(&mut all, |parent| &mut reach[usize::from(parent)]);
            *under = under.max(own);
        }
        in_its(&mut iter::once(&self.pose), all)
    }

    /// The groups that it has in this detail, and how its model places each.
    fn groups_in(&self, detail: Detail) -> impl Iterator<Item = (&Placed, &Group)> {
        let groups = self.model.groups.iter().zip(self.groups.iter().map(|group| &**group));
        groups.filter(move |(placed, _)| placed.detail == detail)
    }

    /// The corners and triangles that it has in this detail. It ends at the first corner too far away.
    fn in_detail(&self, detail: Detail) -> Result<Shape> {
        let within = |at: [f32; 3]| at.iter().map(|c| c * c).sum::<f32>() < REACH * REACH;
        let (mut corners, mut triangles, mut parts) = (Vec::new(), Vec::new(), Parts::new());
        let mut ends = [[f32::MAX, f32::MIN]; 3];
        let places = Place::all(&self.pose, &self.model.parts, self.model.parts.iter().map(|part| part.rest));
        let mut groups: Vec<_> = self.groups_in(detail).collect();
        groups.sort_by_key(|(placed, _)| placed.part);
        for (placed, group) in groups {
            let (first, from) = (corners.len() as u16, triangles.len() as u32);
            triangles.extend(group.triangles.iter().flatten().map(|corner| first + corner));
            let to = triangles.len() as u32;
            let part = placed.part.into();
            match parts.last_mut() {
                Some((last, indices)) if *last == part => indices.end = to,
                _ => parts.push((part, from..to)),
            }
            let ball = match placed.material {
                Material::Satin => 0,
                Material::Metal => 1,
                Material::Glows | Material::Screen(_) => 2,
                Material::Glazed => 3,
            };
            let place = places[usize::from(placed.part)];
            for corner in &group.corners {
                let [r, g, b] = match placed.material {
                    Material::Satin | Material::Metal | Material::Glazed => {
                        corner.color.map(|c| (u16::from(c) * (128 + u16::from(corner.open) / 2) / 255) as u8)
                    }
                    Material::Glows => corner.color,
                    Material::Screen(_) => DARK,
                };
                let at = place.at(corner.at);
                if !within(at) {
                    return Err("it reaches too far".into());
                }
                for ([low, high], at) in ends.iter_mut().zip(at) {
                    (*low, *high) = (low.min(at), high.max(at));
                }
                corners.push(Corner { at: corner.at, normal: corner.normal, color: [r, g, b, ball] });
            }
        }
        Ok(Shape { corners, triangles, parts, ends })
    }
}

/// The least and the most of a thing's corners along each axis, in the world.
type Ends = [[f32; 2]; 3];

/// How large what has these ends looks from the eye, about: its longest side to its distance.
fn looks(ends: Ends) -> f32 {
    ends.map(|[low, high]| high - low).into_iter().fold(0.0, f32::max) / away(ends)
}

/// How far from the eye the middle of these ends is.
fn away(ends: Ends) -> f32 {
    ends.map(|[low, high]| (low + high) / 2.0).iter().map(|c| c * c).sum::<f32>().sqrt()
}

/// Whether the viewer is on, in or under what has these ends.
fn is_about([across, _, along]: Ends) -> bool {
    [across, along].iter().all(|&[from, to]| from <= 0.0 && to >= 0.0)
}

/// How the world is at `time`, seen by `eye`; without its `floor` the sky is clear down to the horizon.
fn told(eye: &Eye, time: Duration, floor: bool) -> Told {
    let through = |period: Duration| time.div_duration_f64(period).fract() as f32;
    let sky_to = if floor { 2.0 } else { (HIGHEST - HILLS) / (HIGHEST - LOWEST) };
    let sway = SWAYS.map(|period| SWAY * (TAU * through(period)).sin());
    Told { clip: eye.world_behind, eye: eye.at, drift: through(DRIFTS), horizon: HORIZON, sky_to, sway }
}

/// The floor: rings round the viewer, closer together near by, as the haze is reckoned at their
/// corners.
fn floor() -> (Vec<Vertex>, Vec<u16>) {
    let (rings, around) = (32, 72);
    let vertices = (0..=rings).flat_map(|ring| {
        (0..=around).map(move |n| {
            let (sin, cos) = (TAU * n as f32 / around as f32).sin_cos();
            let out = FAR * (ring as f32 / rings as f32).powi(3);
            let [x, z] = [out * cos, out * sin];
            Vertex { at: [x, FLOOR, z], uv: [x / TILES[0], z / TILES[1]] }
        })
    });
    (vertices.collect(), grid(around, rings))
}

/// The dome of the sky, from the eye, closer near the horizon.
fn dome() -> (Vec<Vertex>, Vec<u16>) {
    let (up, across) = (24, 64);
    let vertices = (0..=up).flat_map(|row| {
        (0..=across).map(move |column| {
            let (turned, part) = (column as f32 / across as f32, row as f32 / up as f32);
            let rise = LOWEST + part * part * (FRAC_PI_2 - LOWEST);
            let ((sin, cos), (y, out)) = ((TAU * turned).sin_cos(), rise.sin_cos());
            // Clear of the picture's edges, over which it would go on.
            let v = ((HIGHEST - rise) / (HIGHEST - LOWEST)).clamp(0.004, 0.996);
            Vertex { at: [out * sin, y, -out * cos].map(|c| SKY * c), uv: [turned, v] }
        })
    });
    (vertices.collect(), grid(across, up))
}

/// The triangles of a grid of `across` by `up` cells, whose vertices are row by row.
fn grid(across: usize, up: usize) -> Vec<u16> {
    let cells = (0..up).flat_map(|row| (0..across).map(move |column| (row * (across + 1) + column) as u16));
    let next = across as u16 + 1;
    cells.flat_map(|at| [at, at + 1, at + next + 1, at, at + next + 1, at + next]).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use models::{Part, name};

    use super::*;
    use crate::{
        gpu::moves::tests::clip,
        scene::{CUBE, Point},
    };

    /// How many of the leaves' pictures there are to a metre of the floor, and of the clouds' to
    /// a turn round the sky, as `world.wgsl` has them.
    const LEAVES: f32 = 0.17;
    const CLOUDS: f32 = 3.0;

    /// The colour of a `cube`.
    pub const RED: [u8; 3] = [200, 30, 30];

    /// A red cube, 1 m wide, on a part that is 1 m above the model's own.
    pub fn cube(material: Material, detail: Detail) -> (Model, Group) {
        let (points, triangles) = &*CUBE;
        let corner = |&Point { at, normal }| models::Corner { at, normal, color: RED, open: 255 };
        let triangles = triangles.chunks_exact(3).map(|corners| [corners[0], corners[1], corners[2]]).collect();
        let group = Group { corners: points.iter().map(corner).collect(), triangles };
        let part = |parent, up| Part { parent, rest: Pose { at: [0.0, up, 0.0], ..Pose::IDENTITY }, role: None };
        let parts = vec![part(None, 0.0), part(Some(0), 1.0)];
        let groups = vec![Placed { group: name(&group.write().unwrap()), part: 1, material, detail }];
        (Model { parts, groups, screens: vec![], clips: vec![] }, group)
    }

    fn thing(model: &Model, groups: &[&Group], pose: Pose) -> Thing {
        let groups = groups.iter().map(|&group| Arc::new(group.clone())).collect();
        Thing { node: 0, nth: 0, model: Arc::new(model.clone()), groups, pose }
    }

    /// A thing that has both details is drawn in high while it looks large, by its size as by its
    /// distance, and can then thin out; it is in low from further on, or where there is no room for the
    /// high, also beside what comes after it. One with a single detail is drawn in that.
    #[test]
    fn a_thing_that_looks_small_is_in_low_detail() {
        let (high, group) = cube(Material::Satin, Detail::High);
        let mut both = high.clone();
        both.groups.push(Placed { detail: Detail::Low, ..both.groups[0] });
        // The low one of a single triangle, so that it is told apart.
        let low = Group { corners: group.corners.clone(), triangles: group.triangles[..1].to_vec() };
        let triangles = |model: &Model, groups: &[&Group], away: f32, size: f32, room: usize, others: [usize; 3]| {
            let pose = Pose { at: [0.0, -size, -away], scale: [size; 3], ..Pose::IDENTITY };
            let shapes = thing(model, groups, pose).placed(&mut [2, 100, room], others).unwrap();
            shapes.map(|shape| shape.map_or(0, |shape| shape.triangles.len() / 3))
        };
        assert_eq!([5.0, 7.0].map(|away| triangles(&both, &[&group, &low], away, 1.0, 12, [0; 3])), [[12, 1], [0, 1]]);
        assert_eq!(
            [5.0, 7.0].map(|away| triangles(&both, &[&group, &low], 2.0 * away, 2.0, 12, [0; 3])),
            [[12, 1], [0, 1]]
        );
        assert_eq!(triangles(&both, &[&group, &low], 5.0, 1.0, 11, [0; 3]), [0, 1]);
        assert_eq!(triangles(&high, &[&group], 7.0, 1.0, 12, [0; 3]), [12, 0]);
        // Room is left for one more, unless there is no other detail.
        assert_eq!(
            [12, 13].map(|room| triangles(&both, &[&group, &low], 5.0, 1.0, room, [1, 3, 1])),
            [[0, 1], [12, 1]]
        );
        assert_eq!(triangles(&high, &[&group], 5.0, 1.0, 12, [1, 3, 1]), [12, 0]);
    }

    /// Things that there is no room for don't take the high detail of one that there is; the others do.
    #[test]
    fn room_is_left_for_what_fits() {
        let (model, group) = cube(Material::Satin, Detail::High);
        let [first, second] = [0.0, 1.0].map(|_| thing(&model, &[&group], Pose::IDENTITY));
        let one = first.least();
        let left = |things: usize| one.map(|of| things * of);
        let after = || iter::repeat_n(&second, 40);
        assert_eq!(beside(&first, after(), left(3)), left(2));
        assert_eq!(beside(&first, after(), left(1)), [0; 3]);
        assert_eq!(beside(&first, after().take(1), left(3)), one);
    }

    /// However many faults a world has, the log's line is short.
    #[test]
    fn faults_are_in_one_line() {
        let faults = |n: usize| in_a_line(&vec!["a fault".to_owned(); n]);
        assert!(faults(0).is_none());
        assert_eq!(faults(2).unwrap(), "a fault; a fault");
        assert_eq!(faults(65).unwrap(), "a fault; a fault; a fault; and 62 more faults");
    }

    /// A thing is where its pose has it, its parts where they rest. It
    /// takes itself, its corners and its triangles of what is left, and one that there is no room for, that
    /// has no size, that reaches too far, or of which nothing is to be seen, is refused and takes none.
    #[test]
    fn a_thing_is_placed_or_refused() {
        let (model, group) = cube(Material::Metal, Detail::Low);
        // A quarter turn to the left, and twice as large.
        let turn = [0.0, 0.5f32.sqrt(), 0.0, 0.5f32.sqrt()];
        let pose = Pose { at: [3.0, 0.0, -5.0], turn, scale: [2.0; 3] };
        let cube = thing(&model, &[&group], pose);
        let mut left = [3, 60, 30];
        let [None, Some(shape)] = cube.placed(&mut left, [0; 3]).unwrap() else { panic!() };
        let Shape { corners, triangles, parts, ends } = shape;
        assert_eq!((corners.len(), triangles.len(), left), (24, 36, [2, 36, 18]));
        assert_eq!(parts, [(1, 0..36)]);
        let near = |a: [f32; 2], b: [f32; 2]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        assert!(ends.iter().zip([[2.0, 4.0], [1.0, 3.0], [-6.0, -4.0]]).all(|(a, b)| near(*a, b)), "{ends:?}");
        for (corner, from) in corners.iter().zip(&group.corners) {
            assert_eq!((corner.at, corner.normal, corner.color), (from.at, from.normal, [200, 30, 30, 1]));
        }
        let refused = |thing: &Thing, mut left| {
            let before = left;
            assert!(thing.placed(&mut left, [0; 3]).is_err());
            assert_eq!(left, before);
        };
        for left in [[0, 36, 18], [2, 23, 18], [2, 36, 11]] {
            refused(&cube, left);
        }
        for pose in [
            Pose { at: [0.0, 0.0, -REACH], ..pose },
            Pose { scale: [2.0, 0.0, 2.0], ..pose },
            Pose { turn: [0.0; 4], ..pose },
            Pose { at: [0.0, f32::NAN, 0.0], ..pose },
        ] {
            refused(&thing(&model, &[&group], pose), left);
        }
        refused(&thing(&model, &[], pose), left);
        let nothing = Model { groups: vec![], ..model.clone() };
        refused(&thing(&nothing, &[], pose), left);
    }

    /// One that could come too far away in a clip, or between two, is refused, however near it rests.
    #[test]
    fn a_thing_that_may_move_too_far_is_refused() {
        let (mut model, group) = cube(Material::Metal, Detail::Low);
        let pose = Pose { at: [0.0, 0.0, -100.0], scale: [10.0; 3], ..Pose::IDENTITY };
        let placed = |model: &Model| thing(model, &[&group], pose).placed(&mut MOST.clone(), [0; 3]).map(|_| ());
        for (right, is) in [(8.0, true), (10.0, false)] {
            model.clips = vec![clip("away", false, 120, &[(0, 0.0), (60, right), (120, 0.0)])];
            assert_eq!(placed(&model).is_ok(), is, "{right}");
        }
        model.clips[0].tracks.clear();
        assert!(placed(&model).is_ok());
    }

    /// The triangles of a thing are part by part, whatever the order of its groups.
    #[test]
    fn each_part_has_its_triangles() {
        let (mut model, group) = cube(Material::Satin, Detail::High);
        model.groups = [1, 0, 1].map(|part| Placed { part, ..model.groups[0] }).to_vec();
        let shape = thing(&model, &[&group; 3], Pose::IDENTITY).in_detail(Detail::High).unwrap();
        assert_eq!(shape.parts, [(0, 0..36), (1, 36..108)]);
        assert_eq!(shape.ends, [[-0.5, 0.5], [-0.5, 1.5], [-0.5, 0.5]]);
        assert!((0..3).all(|nth| shape.triangles[36 * nth..][..36].iter().all(|&at| usize::from(at) / 24 == nth)));
    }

    /// A world gives way by what is seen least, each step a thing's detail, its shade or itself, that which
    /// the viewer stands on the last; and by no step that would leave nothing out.
    #[test]
    fn a_world_gives_way_step_by_step() {
        let weighs = |(nth, triangles, away)| Weighs { nth, triangles, shaded: nth < 4, away, about: nth == 5 };
        // The second given was refused; the nearest that has both details has the most triangles, but not in
        // low; and the last is the ground.
        let things = [
            (0, [Some(900), Some(300)], 2.0),
            (2, [Some(800), Some(400)], 5.0),
            (3, [Some(700), None], 4.0),
            (4, [None, Some(20)], 9.0),
            (5, [Some(8000), None], 1.0),
        ];
        let (says, drawn) = steps(&things.map(weighs));
        let begins =
            ["only the nearest", "no thing has", "the nearest", "thing 3", "thing 2", "thing 0", "thing 4", "thing 5"];
        assert!(says.len() == 8 && says.iter().zip(begins).all(|(says, begins)| says.starts_with(begins)), "{says:?}");
        // Of each: how many steps until its shade is gone, it is thinner, and gone.
        assert_eq!(
            drawn,
            [[0..2, 0..3, 3..6], [0..2, 0..1, 1..5], [0..2, 0..4, 4..4], [0..2, 0..0, 0..7], [0..2, 0..8, 8..8]]
        );
        // A ground of both details is thinned with the others, not in place of what is on it.
        let drawn = steps(&[(5, [Some(900), Some(90)], 1.0), (0, [Some(800), Some(80)], 2.0)].map(weighs)).1;
        assert_eq!([&drawn[0][1], &drawn[1][1]], [&(0..1), &(0..3)]);
        assert!(steps(&[]).0.is_empty());
        let (says, drawn) = steps(&[weighs((4, [Some(9), None], 1.0))]);
        assert_eq!((says.len(), drawn), (1, vec![[0..1, 0..1, 1..1]]));
    }

    /// The shade under a thing on the floor is as dark as any, and there is none under a high one.
    #[test]
    fn the_shade_is_under_its_thing() {
        let (model, group) = cube(Material::Satin, Detail::High);
        let shade = |up| {
            let thing = thing(&model, &[&group], Pose { at: [2.0, up, -6.0], ..Pose::IDENTITY });
            Shade::under(thing.placed(&mut MOST.clone(), [0; 3]).unwrap()[0].as_ref().unwrap().ends)
        };
        // Its underside is half a metre above the model's origin.
        let on_floor = shade(FLOOR - 0.5);
        let middle = [0, 1, 2].map(|n| on_floor.iter().map(|corner| corner.at[n]).sum::<f32>() / 4.0);
        assert!((middle[0] - 2.0).abs() < 1e-5 && middle[1] == FLOOR && (middle[2] + 6.0).abs() < 1e-5);
        assert!(on_floor.iter().all(|corner| (corner.dark - SHADE).abs() < 1e-5));
        assert!(shade(FLOOR + 2.0).iter().all(|corner| corner.dark == 0.0));
    }

    /// What is under the feet, over the head or all round is about the viewer, and what is beside is not.
    #[test]
    fn what_is_about_the_viewer() {
        let ends = |[from, to]: [[f32; 3]; 2]| [0, 1, 2].map(|axis| [from[axis], to[axis]]);
        for (at, is) in [
            ([[-9.0, -9.0, -40.0], [9.0, FLOOR, 2.0]], true),
            ([[-1.0, 2.0, -1.0], [1.0, 3.0, 1.0]], true),
            ([[-9.0, -9.0, -40.0], [9.0, FLOOR, -0.5]], false),
            ([[0.5, -1.0, -1.0], [1.0, 1.0, 1.0]], false),
        ] {
            assert_eq!(is_about(ends(at)), is, "{at:?}");
        }
    }

    /// A shade covers more of a view the nearer it is, and never more than all of it.
    #[test]
    fn a_shade_covers_a_part_of_the_view() {
        // That of a thing so wide, so far away.
        let shade = |wide: f32, away: f32| {
            let ends = [-0.5, 0.5].map(|end| end * wide);
            Shade::under([ends, [FLOOR; 2], ends.map(|end| end - away)])
        };
        let covers = |wide, away| Shade::covers(&shade(wide, away));
        // A small one: its size, as slanted and as far away as it is.
        let small = 0.12f32.powi(2) * -FLOOR / (9.0 + FLOOR * FLOOR).powf(1.5) / VIEW;
        assert!((covers(0.1, 3.0) / small - 1.0).abs() < 0.01);
        assert!(covers(0.5, 2.0) > 2.0 * covers(0.5, 3.0));
        assert!(covers(8.0, 0.0) == 1.0 && covers(100.0, 20.0) == 1.0);
    }

    /// The shades of a world cover so much at the most: one of the whole view is there in full, one that
    /// passes it goes, as do all after it, and none goes at once.
    #[test]
    fn the_shades_are_bounded() {
        let shade = |wide: f32, away: f32| {
            [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]].map(|out: [f32; 2]| Shade {
                at: [wide * out[0], FLOOR, wide * out[1] - away],
                out,
                dark: SHADE,
            })
        };
        let dark = |left: &mut f32, wide| Shade::fitted(shade(wide, 2.0), left).map_or(0.0, |shade| shade[0].dark);
        // As that of an agent some 1.2 m away, which has the whole view and all of its shade.
        let near = shade(0.8, 1.2);
        assert!(Shade::covers(&near) == 1.0 && Shade::fitted(near, &mut { SHADED }).unwrap()[0].dark == SHADE);
        let mut left = SHADED;
        assert_eq!([8.0, 8.0, 0.1].map(|wide| dark(&mut left, wide)), [SHADE, 0.0, 0.0]);
        let covers = Shade::covers(&shade(0.2, 2.0));
        let [whole, half, hardly] = [0.0, 0.5, 0.99].map(|past| dark(&mut (covers - past * FADES), 0.2) / SHADE);
        assert!(whole > 0.999 && (half - 0.5).abs() < 1e-3 && hardly > 0.0 && hardly < 0.02);
    }

    /// What moves goes on as smoothly after a month as at first, and by as little: less than
    /// 5 mm of the floor and a fiftieth of a degree of the sky from a window's picture to its next.
    #[test]
    fn it_moves_slowly_and_smoothly() {
        let [world, world_behind, on_head] = Default::default();
        let eye = Eye { x: 0, width: 1, at: [0.0; 3], world, world_behind, on_head };
        for start in [Duration::ZERO, Duration::from_secs(30 * 24 * 3600)] {
            for nth in 0..200 {
                let [now, next] = [nth, nth + 1].map(|nth| told(&eye, start + nth * Duration::from_millis(100), true));
                let sways = [0, 1].map(|way| (next.sway[way] - now.sway[way]).abs() / LEAVES);
                assert!(sways.iter().all(|&by| by < 0.005) && sways != [0.0; 2], "{sways:?} m");
                let drifts = (next.drift - now.drift).rem_euclid(1.0) / CLOUDS * 360.0;
                assert!(drifts > 0.0 && drifts < 0.02, "{drifts}°");
            }
        }
    }
}
