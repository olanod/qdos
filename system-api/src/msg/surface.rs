//! Surfaces API — aipes declare what they want to render and where;
//! the OS owns final layout/composition.
//!
//! Aipes describe **role/intent**, not literal coordinates. Roles
//! drive default layout; hints refine within a role. The OS may
//! ignore any hint. Aipes that hard-depend on specific placement
//! will break across visual languages — the API is a suggestion
//! channel.
//!
//! The OS itself does not declare surfaces; OS UI elements (command
//! bar, suggestions, context cards, panels) are native Slint
//! components in the system UI shell. Surfaces are exclusively how
//! aipes contribute visual content.
//!
//! Aipes only ever supply **pixels** (or a tiny set of OS-rendered
//! procedural assets). They never ship HTML, scene descriptions, or
//! markup — anything richer than a pixel buffer is the aipe's
//! internal concern. This keeps the OS's renderer pipeline single
//! and the OS in full control of visual language.
//!
//! Surfaces are local to the host. They do not cross the P2P
//! boundary; remote aipes are observed via space/aipe events.

use rkyv::{Archive, Deserialize, Serialize};

use super::{AipeId, H3Cell};

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Msg {
    Request(Request),
    Response(Response),
    Event(Event),
}

/// Stable identifier issued by the OS when a surface is declared.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Archive, Serialize, Deserialize)]
pub struct SurfaceId(pub u64);

/// Opaque token referencing a conduit fd that travels out-of-band
/// with the parent IPC message (SCM_RIGHTS). The IPC transport
/// rewrites this token on send/receive; consumers obtain the real
/// fd from the transport. Wire form is u32; on the local process
/// side it's an index into a per-connection fd registry.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Archive, Serialize, Deserialize)]
pub struct ConduitHandle(pub u32);

// ── Requests (aipe → OS) ────────────────────────────────────────────────

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Request {
    /// Declare a new surface owned by `aipe`. Returns `SurfaceId`.
    Declare {
        aipe: AipeId,
        decl: Declaration,
    },
    /// Update an existing surface. Either field may be `None` to
    /// leave it unchanged. Swapping the conduit ring closes the old
    /// one on the OS side.
    Update {
        id: SurfaceId,
        content: Option<Content>,
        hints: Option<Hints>,
    },
    /// Withdraw a surface — OS stops rendering it and closes any
    /// associated conduit.
    Withdraw(SurfaceId),
    /// List surfaces an aipe currently owns.
    List(AipeId),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct Declaration {
    pub role: Role,
    pub content: Content,
    pub hints: Hints,
}

// ── Responses (OS → aipe) ────────────────────────────────────────────────

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Response {
    /// A surface was registered. `input_channel` is `Some` only
    /// when `hints.interactive` was set; the aipe opens its end of
    /// the channel to receive `InputEvent`s for this surface.
    Declared {
        id: SurfaceId,
        input_channel: Option<ConduitHandle>,
    },
    Updated,
    Withdrawn,
    Listed(Vec<SurfaceInfo>),
    Error(String),
}

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct SurfaceInfo {
    pub id: SurfaceId,
    pub aipe: AipeId,
    pub role: Role,
    pub hints: Hints,
    /// Content metadata sans the conduit handle — renderers need
    /// pixel dims/format to wrap a received ring fd, but the handle
    /// itself is meaningless across processes.
    pub content: ContentDesc,
}

/// What [`SurfaceInfo`] carries about the surface's content. Mirrors
/// [`Content`] except it drops the [`ConduitHandle`]: the daemon
/// extracts the actual fd at declare time and side-channels it to
/// renderers via SCM_RIGHTS, so the wire form for events doesn't
/// re-mention it.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum ContentDesc {
    Pixels {
        width: u32,
        height: u32,
        format: PixelFormat,
    },
    Procedural(ProceduralKind),
}

impl ContentDesc {
    /// Derive the broadcast-safe summary from the full [`Content`].
    pub fn from_content(c: &Content) -> Self {
        match c {
            Content::Pixels { width, height, format, .. } => Self::Pixels {
                width: *width,
                height: *height,
                format: *format,
            },
            Content::Procedural(k) => Self::Procedural(k.clone()),
        }
    }
}

// ── Roles ────────────────────────────────────────────────────────────────

/// What kind of surface this is. Drives the OS's default layout
/// policy and constrains what content variants are sensible.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub enum Role {
    /// 2D card placed at or near a 3D anchor (typically the aipe's hex).
    SpatialCard,
    /// Aipe is rendering its own pixels and wants the rectangular
    /// area composited as-is. Used for full apps that own their
    /// view.
    RawScene,
    /// Small status-bar-style indicator. OS clusters these.
    StatusBadge,
    /// Persistent screen-relative overlay — status, indicators
    /// associated with an aipe but not spatial.
    Hud,
}

// ── Content ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Content {
    /// Aipe rendered into a memfd-backed pixel ring. Producer is the
    /// aipe; the OS reads at its presentation rate and drops on slow
    /// consumer.
    Pixels {
        ring: ConduitHandle,
        width: u32,
        height: u32,
        format: PixelFormat,
    },
    /// Tiny built-in: avatar / status dot / named icon. The OS
    /// renders this from its own asset library; aipes only name what
    /// they want.
    Procedural(ProceduralKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub enum PixelFormat {
    Rgba8,
    Bgra8,
}

impl PixelFormat {
    /// Bytes per pixel — needed to compute the ring's `frame_size`
    /// when wrapping a received ring fd as a [`conduits::stream::ring::RingConsumer`].
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            PixelFormat::Rgba8 => 4,
            PixelFormat::Bgra8 => 4,
        }
    }
}

/// Convention: pixel rings hosting interactive UI surfaces are
/// double-buffered. Producer writes the back buffer, consumer reads
/// the front. The atomic `sequence` in the ring header signals
/// completion. Higher capacities (3+) are reserved for future
/// video-rate producers; today every UI surface uses 2.
pub const PIXEL_RING_CAPACITY: usize = 2;

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum ProceduralKind {
    AipeAvatar,
    StatusDot { tone: Tone },
    /// Named icon, looked up in the OS asset library at render time.
    Icon(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub enum Tone {
    Info,
    Warn,
    Error,
    Success,
}

// ── Placement hints ──────────────────────────────────────────────────────

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub struct Hints {
    pub anchor: Anchor,
    pub depth: Depth,
    pub size: Size,
    /// 0 = lowest. OS uses this only as a tie-breaker within a role.
    pub priority: u32,
    /// Whether OS should route input back to the aipe via the
    /// channel returned in `Response::Declared`.
    pub interactive: bool,
}

impl Hints {
    /// Sensible defaults for each role. Aipes that don't care about
    /// placement can use `Hints::default_for(role)` and let the OS
    /// decide.
    pub fn default_for(role: Role) -> Self {
        match role {
            Role::SpatialCard => Hints {
                anchor: Anchor::SelfAipe,
                depth: Depth::AtAnchor(0.0),
                size: Size::ContentDriven,
                priority: 0,
                interactive: true,
            },
            Role::RawScene => Hints {
                anchor: Anchor::SelfAipe,
                depth: Depth::AtAnchor(0.0),
                size: Size::ContentDriven,
                priority: 0,
                interactive: true,
            },
            Role::StatusBadge => Hints {
                anchor: Anchor::CameraRelative,
                depth: Depth::Foreground,
                size: Size::ContentDriven,
                priority: 0,
                interactive: false,
            },
            Role::Hud => Hints {
                anchor: Anchor::CameraRelative,
                depth: Depth::Foreground,
                size: Size::ContentDriven,
                priority: 0,
                interactive: false,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Archive, Serialize, Deserialize)]
pub enum Anchor {
    /// Anchored to the declaring aipe's spatial position.
    SelfAipe,
    /// Anchored to a specific spatial cell.
    Cell(H3Cell),
    /// Free-floating in world space.
    World { x: f32, y: f32, z: f32 },
    /// Stuck to the camera (HUD).
    CameraRelative,
}

#[derive(Clone, Copy, Debug, PartialEq, Archive, Serialize, Deserialize)]
pub enum Depth {
    /// Always rendered above everything else.
    Foreground,
    /// At the anchor's depth, plus a small offset (world units).
    AtAnchor(f32),
    /// Behind the anchor — atmospheric/context layer.
    Behind,
}

#[derive(Clone, Copy, Debug, PartialEq, Archive, Serialize, Deserialize)]
pub enum Size {
    /// Content decides (image dims, mesh AABB).
    ContentDriven,
    /// Fixed in OS units (logical px for HUD, world units for
    /// spatial).
    Fixed { w: f32, h: f32 },
    /// Fraction of the parent viewport / anchor box.
    Relative(f32),
}

// ── Events (broadcast on the broker) ─────────────────────────────────────

#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum Event {
    Declared { id: SurfaceId, info: SurfaceInfo },
    Updated { id: SurfaceId, hints: Hints },
    Withdrawn(SurfaceId),
}

// ── Input (out-of-band, per-surface conduit channel) ─────────────────────

/// Frame format for the per-surface input channel returned in
/// `Response::Declared::input_channel`. The channel uses conduits'
/// rkyv framing; aipes call `Channel::recv` to get one event at a
/// time.
#[derive(Clone, Debug, Archive, Serialize, Deserialize)]
pub enum InputEvent {
    Click { x: f32, y: f32 },
    Key { code: u16, pressed: bool },
    Hover { x: f32, y: f32 },
    Scroll { dx: f32, dy: f32 },
}
