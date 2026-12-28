# How qdos works

qdos as built now: on a Radxa Cubie A7Z (Allwinner A733) with a LilyGO T4-S3
(ESP32-S3) as its companion MCU, and in QEMU for development. Open work is in issues.

## The pieces

- **PID 1** is the `system` binary at `/init`. It forks at once. The parent stays as
  the **supervisor**: it reaps, relays signals and ends the machine. The child is the
  **system process**: devices, the root, network, updates and the processes below.
- **The companion process** (`/companion`, uid 999) holds the MCU's serial device,
  speaks the link and flashes the MCU when asked to.
- **The Wi-Fi process** (`/wifi`, uid 997, or 996 for the handshake) reads what access
  points send. It is there only while there is something to read ("The network").
- **The apps** (`/apps/<name>`), where the UI and the VOS node will run, are those the
  distro declares. Each gets one end of a conduit to the system process (`conduits`):
  a socket at fd 3 that carries `qdos`'s messages, one per datagram, with their
  descriptors, and over it what its grants allow (next section). An app links the
  `qdos` crate and takes it with `qdos::System::connect`. For now a stand-in,
  `user-test`, reports what it was given, and on the A7Z the shell draws ("The
  shell").

## Apps

A distro declares its apps, each with a cargo package or a program built elsewhere, its
grants, whether it is optional and its conduits (`distros/<name>.toml`, [qdboot/README.md](../qdboot/README.md)). The image
carries each program at `/apps/<name>` and a manifest of the apps at
`/etc/qdos/apps` (`postcard`, `qdos::apps`). The system process starts every app
of the manifest, unless the manifest cannot be read or decoded, or fails the check
qdboot makes too, `apps::check`: then it starts none, logs why, and a consumed trial
ends ("Health and the watchdog").

- **As its own user:** a uid and gid from 10000 to 59999 that follows from its name alone
  (`Name::id`), so what it keeps stays its own whatever apps come and go. Two apps with one
  number fail `apps::check`. No capabilities, `no_new_privs`, its stderr logged as `app: <name>: …` at an
  equal share of the apps' log rate and burst, so that together their lines cannot
  hold up a stop, and one app's flood holds back no other.
- **In its own cgroup,** `apps/<name>`, which every kill and an OOM kill take whole,
  with limits of its own: at most 1024 processes, and an equal share of the apps'
  memory, which is all memory but 256 MiB, the limit of `apps`. A distro is to size
  them later.
- **In a network namespace of its own,** unless it has the grant `network`, which leaves it
  in the system's, and in group 998, which may read the name servers. Nothing is in its
  own but a loopback interface that is down, so it has no address, and reaches neither
  another's abstract sockets nor, by netlink, the system's network. `/sys/class/net`
  still shows it the names, MAC addresses and traffic counters of the system's
  interfaces. Without `CONFIG_NET_NS`, or in a container without `CAP_SYS_ADMIN`, such an
  app does not start. A socket belongs to the network it was made in: conduits cross, and
  an app that has the network and hands on a socket of it shares it.
- **With what its grants allow,** and nothing else: `display`, the display events and
  a lease of each card that sets modes (not a GPU that only renders), which holds
  every CRTC, connector and plane; `input`, the input
  events and a descriptor of each device, read-only; `power`, Shutdown and Reboot,
  which are `Refused` without it, and how the battery is ("The battery"); `network`, described
  above, with which an app can also ask the kernel which Wi-Fi networks were heard, and so learn where the device is;
  `gpu`, the GPUs' render nodes, `/dev/dri/renderD*`,
  which a driver opens by path: at each start of the app the system makes them its
  user's, mode 0600 as the kernel makes them, and a node that appears later is given
  at its next start; `glasses`, the glasses' events and, for each, a usbfs file of
  their USB device that holds their model's interfaces, claimed from their drivers
  (what else the file may do: `system/src/app/glasses.rs`); `microphone` and
  `speaker`, the sound streams, described below; `world`, to fill all that the user sees
  around the panels: the system tells each app that has a conduit to its holder, so that
  the shell knows whose world to draw ("The shell"); `say`, to have the shell say texts aloud, which it is
  told of in the same way. That opens no sound stream, and the shell says nothing while a microphone is open:
  an app with `speaker` can play past that, so one that is only to speak gets `say` alone; `keep`,
  a folder of its own, described below; `wifi`, to list the Wi-Fi networks, join one and forget it, and to be
  told which we are in ("Wi-Fi"); `loudness`, to set how loud each sound card is and to mute them all, described below.
  The events of the system, storage, the network and the apps reach every app. Each grant but `power`,
  `network`, `say` and `keep` has one holder at most:
  qdboot refuses a distro that gives one to two apps (#13). An app can
  pass what it holds to another over a conduit, and a device taken back is taken
  from the copies passed on too: a revoke acts on the open file, a lease ends with
  its master, and the glasses' file loses their interfaces and the right to claim
  one.
- `microphone` gives an app the streams of every sound card that record, and `speaker`
  those that play. Each comes as its ALSA PCM file, which the app sets up, and its event
  names the glasses it is part of: an app that wants one stream takes theirs first. A
  stream that another process has open as it comes is not announced, and the log says
  so. No app gets a card's controls, which reach all its streams ("Loudness"). A sound stream is
  not taken back: the kernel ends its copies only with the card, and opens most, USB's
  among them, only once at a time. So the system keeps the one open file as long as the
  stream is there, and a holder that passes a copy on trusts the other app with it for
  good: if the holder then starts again, the stream is busy, and comes to it only once
  its card comes anew.
- **Loudness:** the system sets the volume of each card that plays, so it holds for whatever app plays
  there. The app granted `loudness`, the shell, says how loud, from 0 to 100, or mutes all, and is told of
  each card and each change, also one made at the device itself. The volume goes there in small steps, and
  by the scale that the device tells. What the user set is kept in `/qdos/sound`, by the card's model, and
  whether all is muted; if that is damaged, all is. A card's streams that play are announced only once it
  was muted and what was kept is known; then it gets as loud as it was last, or 30 if it was never set. A
  card that has no switch may still be heard, very quietly, while it is muted: the shell is told so. One
  without a volume that is known to be of what plays, such as most HDMI ones, can't be made quieter, so no
  app gets its sound (#316). One that fails later is muted again and again until it is unplugged, as an
  app that plays there goes on.
- `keep` gives an app the folder `/qdos/kept/<app>`, made when it first gets it, as an open
  directory that comes with the event of the root: before that the app cannot know what it
  kept. Its files are its user's, and the system never looks at them. `/qdos/kept` is root's
  alone, so no app gets into another's by path or symlink, and the directory is the top of a
  mount of its own (`open_tree`), nosuid, nodev and noexec as `/qdos` is, so `..` leads nowhere.
  Nothing bounds what an app keeps: one can fill the root for all, the system's logs and updates
  included. An update from a drive is recorded there first, so none can be installed then, not even
  one that would mend the app. And the folder of an app that is renamed or removed stays for good.

Two apps the distro joins get a conduit between them: a `SOCK_SEQPACKET` socket pair
the system makes once both have said their Hello, and never reads. Each app gets
one socket over its connection and speaks `conduits::Conduit` over it; a new run
of either gets a new conduit. The rules are in `qdos::apps`, "Conduits"
([qdos/src/apps.rs](../qdos/src/apps.rs)).

An app shows its view through the shell in [S4](https://codeberg.org/Virto/s4), a
semantic UI protocol: a document of widgets from the app, and the user's events
back. `support/s4-conduit` binds it to a conduit between the two: one S4 message a
datagram, under the shell's limits (`LIMITS`), and the whole document must fit one
message. Its rules are in [support/s4-conduit/src/lib.rs](../support/s4-conduit/src/lib.rs).

- **The sides:** the shell is S4's client, with a `Client` for each conduit; the app
  is its server, and `serve` runs an `s4_rui::App` as the view of each conduit the
  shell gives it. By a `Waker` of its `Host` any thread of the app wakes it to look at what
  came from elsewhere, as from a program of its own. An app with something unsaved declares
  `CLOSE`, to be asked before the user closes its window.
- **3D:** both sides speak S4's spatial extension, taken whole or not at all: a
  volume, a rect of the view with boxes in it, shows its fallback where it is not.
  The app's pose flows move the boxes, one for each volume, on the conduit beside
  the documents. A chunk the conduit has no room for is dropped. A pose changes no
  document, so `Client::try_recv` says `Poses`, apart from `Document`.
- **Links:** the app's side acknowledges a link that is pressed, and does no more yet:
  only S4's SSH server has routes, where an address such as `s4:/notes` leads, and
  nothing here opens an address of the web.
- **Licence:** S4 is AGPL-3.0-or-later. GPLv3 §13 lets qdos combine with it, and a
  program that links it is under the AGPL's §13 as a whole and must ship its text,
  `support/s4-conduit/AGPL-3.0.txt`: the demo app (`demo/`: a count, buttons, a
  list and a turning box), the stress app (`stress/`) and the shell. The system
  daemon links none of it, which `just test` checks.

An app may ask for a file of the user's to read, by the endings of the names it knows
(`Request::File`, or in an S4 app the `Files` of its `Host`). It needs no grant, as the
user is to choose the file. It gets a read-only descriptor and the file's name, but never
where the file is; or else the reason why there is none. The system has nothing yet to let
the user choose with, and answers `NoPicker`.

An app says it is ready with `Ready`, which is not answered; a second changes
nothing. Every app is essential unless the distro marks it optional: a consumed trial
commits only once every essential app has said it ("Health and the watchdog").

The system process is the apps' supervisor. An app that ends, breaks the protocol
and is killed, or does not start is started again as the companion is: after 1 s,
doubled after each run shorter than 60 s, up to 32 s. An app that exits with
`qdos::RESTART` asks to be started afresh: its end is no failure, and it is started
again after 1 s, however often it asks. So is one that has the microphone and is
killed as a conduit of its own ended. Each start is afresh: a new process in a
new cgroup, with a new connection, over which it gets the state again after its
Hello, and its devices; the last run's cgroup was killed whole and is removed
first, or the start fails, and its devices were revoked. All its runs write
to one pipe, read at its share of the log. Every app is told whether each app runs
or ended (`apps::Event`), so that a UI can show one that keeps failing. An app's
end never restarts or powers off the machine: the fix for an app that fails is the
next update, and a distro that wants a harder policy, such as a reboot, gives an
app `power`, which can watch these events and ask for it. In a consumed trial that
has not committed, an essential app's failure is final: the trial ends ("Health and
the watchdog"), and starting it again meanwhile changes nothing. At a stop all apps
get the stop at once, and none is started again.

## The shell

The shell (`shell/`, #41) is the app that draws with the GPU: a ring of panels
around the viewer, in the world, each showing an app's view and the lit boxes of its
volumes, with nothing where there is no view; and a small reticle ahead of the eyes,
on the head. It draws on the first display with a connected
connector, seen as the head turns, tracked by the glasses' motion sensor. The `shell`
distro runs it with `display`, `gpu`, `glasses`, `input` and `power`, as an optional app,
beside the demo app, optional too, whose view it shows, `voice` with `microphone`, which
hears for it ("Dictation"), `speaker` with the grant of that name, which speaks for it ("Speech"),
and the stand-in with `power`; `stress` runs it with eight
stress apps in place of the demo; `dev` leaves it out, as the VMs have no GPU it draws with.

- **The driver:** Mesa's Vulkan driver for the A733's GPU, from the board's
  `libraries` (`musl = true` in its distro), loaded with no Vulkan loader: the shell
  calls its `vk_icdGetInstanceProcAddr`. The shell sets the driver's one variable,
  `PVR_I_WANT_A_BROKEN_VULKAN_DRIVER=1`, in its own environment, which the system
  cleared, before it starts a thread.
- **Drawing:** the display allocates two dumb buffers of the mode, linear XRGB8888,
  the only layout its planes read, in memory it can scan out. The GPU imports each
  as a dma-buf, draws into it, and hands it back with a sync file, which an atomic
  commit on the lease waits for (`IN_FENCE_FD`): at most one commit a vblank, the
  next frame drawn once the last is shown. The first sets the mode, after one that
  turns the display off, so that its link is started even if the display was left on
  in that mode. Each display buffer has a vertex buffer of its own, of about 6 MB,
  which its frame's boxes and then its quads' vertices are copied into, once its last
  frame is drawn: every box and every panel at its most.
- **A world** is behind the panels while the view of the app that holds the grant `world`
  says so, by a node of a kind of ours in its root
  ([world.rs](../support/s4-conduit/src/world.rs)); a view of any other app is as if it had
  not said it. The world is the shell's own, a floor and a sky
  ([world.rs](../shell/src/gpu/world.rs)), and on it the things that the app names there:
  each a model, whose files S4 sends as it sends pictures, and where it stands. An app may
  leave out the floor, and with it the hills and the shades, and bring its own ground as a
  thing, from under the feet to its horizon and beyond. A thing shows
  once all its files are there ([things.rs](../shell/src/things.rs)). In our
  distro `shell` the demo has the grant, a switch for the world, and a globe in it. A frame
  then has two images, drawn in one go: the world at half the width and height, a quarter of the work, which the display
  scales up on its primary plane; and the panels over nothing, with their alpha, which an
  overlay plane lays over it (`Apart` in [display.rs](../shell/src/display.rs)). Without
  a world all is nearly black, which glasses show as clear. Once an app
  asks for a world the planes are parted, and they stay so. A display shows no world, and
  the log says why, if it has no second plane or refuses the two, by a test commit or as
  the world comes, as a world drawn at the frame's full size is too much for the A733's
  GPU; or if its primary plane has no property `SCALING_FILTER`: the A733's scales only
  with our module, and without it shows black where a test commit says that all is well.
  A thread makes the world, beside the frames, and these copy its pictures, 31 MB, to the GPU
  1 MB each, before those of apps: it shows some half a second after it is made. It and the
  display's two buffers for it then stay until the shell ends. As its things change a thread
  makes these alone, and the last ones show until then.
- **The things** in a world are models in the format of
  [`models`](../support/models/src/lib.rs), each with a place, a turn and a size. They are
  lit by a small picture of the light, looked up by which way a corner faces the eye, and
  the floor has a soft shade under each. One that looks small is drawn in low detail, and
  the nearest first have high detail as far as there is room; one that is wholly out of an eye's view
  is not drawn. All of them together have so many corners, triangles and parts at the most, and one past
  that is not drawn, and the log says so. That is an outer limit and no promise of 60 frames a second:
  the worst that it lets through takes the A733's GPU more than a frame has.
- **A thing moves** by the clips of its model ([moves.rs](../shell/src/gpu/moves.rs)). The app names one, the
  one that is to follow it once it ends, and a number that it changes for the clip to play again; the shell keeps
  the time. Or it names a place in the clip, in place of playing that, and how long the thing takes to come there: so
  a clip is a way along which a user pushes something. One clip goes over into the next in 0.3 s, and one named
  meanwhile waits for that. What repeats begins at another moment for each thing. No world is made for it: the GPU
  has the corners of each part in the part's own frame, and each frame's buffer has where the parts are, an instance
  for each. As its place or its body changes, and with that the world, a thing goes on from where it is, by its node.
  What it is to play in another body begins as that is whole: until then the last one goes on in what it played. What
  is reckoned of a thing, its detail and its shade, is as it rests, but how far it reaches is by all its clips.
- **A thing's screen shows a small view** if its app names one with the thing, in the same document
  ([on_screen.rs](../shell/src/on_screen.rs)). The view's thread lays it out by itself, for the screen of that name in
  the thing's model, and the panel leaves it out. The GPU draws it with the panels' quads, as sharp as those, under them
  and over the whole world ([screen.rs](../shell/src/gpu/screen.rs)): some way behind an opening as round as the
  screen, so that each eye sees another part of it past the edge. Its text is as large as 18 characters across make
  it, or smaller if the app says so. Its ground is drawn with the world, over the model's own screen, but nothing in
  the world is before its text: so it shows only from near by, and goes while the world does, to come back as that
  rests, which the app may be told too. The look and a press come to its buttons where they are on no panel, as the
  last frame had it; the press is dropped if that showed other buttons than there are now. One screen in a world shows
  such a view.
  Where the world is on a plane of its own, at half the size, the things with pictures are as sharp as the panels
  ([sharp.rs](../shell/src/gpu/sharp.rs)): they are left out there and drawn on their plane, and what is before them is
  cut out of them. For that only those triangles of the others are drawn once more that may be before them. First come
  those that are so already, then from the largest on, as long as they take up no more than a third of an eye's view
  together: more would take the GPU too long. Where none is, the thing with the view is, unless it fills more than a
  quarter: then it is as coarse as the others, but for the view on it.
- **A picture alone fills a thing's screen**, on any number of things. It is drawn with the world, over the triangles of
  the model's own screen, opaque and with a depth: so the model's outline cuts it, and what stands before it hides it.
  It is the same texture as on a panel, and comes the same way, as below; until then the model's own screen shows. Its
  smaller levels keep thin lines calm, also as they are seen aslant.
- **In a window a world sways** a little, 2.7° at the most, about the middle of a screen that shows a view
  ([sway.rs](../shell/src/gpu/sway.rs)): on one picture for both eyes only what goes past the screen's edge says how deep
  it is behind that. It swings once as the view comes, slowly, and then leans with the mouse, or as a phone is tilted
  from how it is held, all the way at some 11° of that; near the middle a hand that trembles is still. The gyroscope
  is at work only while the world sways. Where no view can be read, it does so about a picture on a screen: the one in
  view that looks largest as the world comes to rest, and that one until it is gone or looks small, also as the app gives
  it another picture. What is in the sky stays. All rests under a finger, while the world goes elsewhere, and with the
  shell's floor in the world; and if the user wants no motion, as the system says, or `Settings::sways`. In glasses the
  eyes see it, and nothing sways.
- **A world is seen from elsewhere** if its app, which then brings its own ground, says where the world's
  origin is from the eye, turned and scaled as a whole ([sight.rs](../shell/src/gpu/sight.rs)). It goes there
  by a way of up to eight places, each with its time, or in a haze. It passes the places without a stop, about its
  origin, so that who is over a round ground stays over it. A place without a time it only follows: it is there in a
  few frames, and what a screen in it shows stays. Only as an app first says so is a world made for it,
  which keeps the high detail of all things: from then on each frame reckons the places of the parts, and which
  things are near enough for that. If things are named with it, it goes once the world with these shows. So that this
  is soon, an app names ahead what it may need next: the files of that come after all others, and nothing else does.
  An app that asks for it is told once the world is there. A thing that the app says is in the sky goes nowhere with
  the world: its place and its size are from the eye.
- **The world gives way to the panels** ([watch.rs](../shell/src/watch.rs)). The shell measures how long
  the GPU takes for each of its frames. Once half of the last eight took over 13.5 ms, or three within a
  second came late for which it took over 10, the next leaves out a step more of the world, by what is
  seen least: the high detail of all but the nearest thing and what shows a view or a picture, the shades, that what
  shows one is as sharp as the panels, as one may be reading there, then thing by thing, what is in the sky first and
  then what looks smallest.
  What one looks at is never left out: the last two things with a view, those with pictures, the nearest, what is as
  near as it is large, and what is under the viewer's feet. Nor are floor and sky. If the rest isn't enough, frames
  come late. What is left out stays so in the app's next world if it is in that too, and what is new there is drawn.
  While the world goes somewhere by itself no step is taken, but in a flight of over 5 s.
  With room again for 5 s, all things are back that there is room for, by what the GPU saved as they went;
  and what there seems to be none for is tried, each once a minute and all together twice at the most. After that
  comes sharpness, and then the shades and detail in the same way as the things. It waits longer each time that this
  was too soon: up to 5 minutes for sharpness, and half a minute for all else.
  The log says how far it gives way, which thing is gone, and why.
- **What an app can have the log say** as often as it likes is a line every 5 s at most, the newest
  ([rare.rs](../shell/src/rare.rs)), and not from the thread of the frames: the system reads the
  shell's log slowly, and a full pipe would hold the panels up.
- **Quads:** the panels, their text and the reticle are quads the CPU builds
  (`scene.rs`). Ink, such as text, is in the shape of a signed distance field, one R8
  texture uploaded as the GPU opens: the atlas of `panels`, whose disc is every
  round corner's. Its edge fades over about a pixel, so that a stem of text two pixels
  wide is solid, and it blends by straight alpha. Solid quads are drawn by a pipeline
  that neither samples nor blends, over ten times as cheap by area. A panel's quads
  are in levels, each on a plane of its own, in front of the panel,
  its solid quads under its ink: one, and one more for each thing open over the rest,
  eight at most. A frame draws a level of every panel at once, solid then ink, and the
  reticle last: three draws an eye with nothing open. The reticle is a brass ring from
  the atlas, 0.4° across, for a small letter to show in it, over a dark rim, to be seen
  on what is bright.
- **Boxes and depth:** boxes are drawn first, in one draw: the unit cube, uploaded
  once, an instance for each box, which reads its model matrix and its colour from
  the display buffer's vertex buffer. They are opaque, lit by one light in the
  world and an ambient light, by a wrapped Lambert: a face turned from the light
  is still shaded by how far. Each display buffer has a depth buffer of
  floats, or of 24 bits where the GPU can't draw with those, cleared to 0 and tested
  with greater, as the depth is 0.1 m over the distance.
  The boxes write it; the quads are tested against it but do not write it, so a
  box hides a panel behind it while text still blends over its panel in order.
  The reticle is drawn after them, at the nearest depth, and last, over everything, the
  markers that the battery is nearly empty and that the microphone is open, if they show. A frame draws
  at most 2048 boxes (`MAX_BOXES`): the 256 of each view. The `stress` distro
  shows that many, to measure the budget: eight stress apps (`stress/`), a view on
  each panel, each a volume of 256 boxes that its pose flow turns every 34 ms, as
  often as S4's pacing lets 256 poses go. That is the most the GPU draws, not the
  most a view's thread does. Every build logs the frames' pace every 30 s: how far
  apart they were, and for each, the whole CPU time of the frame thread and of
  each view's thread.
- **Text:** the crate `panels`, pure and held to the rules for untrusted input,
  sets text in Atkinson Hyperlegible Regular, under the SIL OFL, which the image
  carries at `/usr/share/licenses/shell/OFL.txt`. Its build script checks the
  font's SHA-256 and bakes it into the atlas: 48 texels to an em, the field
  reaching 6 texels either side of an edge, for Latin-1, the font's General
  Punctuation, every space, a few symbols such as −, ≤ and €, and U+FFFD, the
  font's box, which any other character shows (it has no arrows and no check
  mark); and with them the icons, from strokes written there. A character is a
  glyph, with no kerning or shaping. Text is measured and
  wrapped at spaces in ems, and a line set as quads in a panel's pixels, each
  about one of the glasses' at 2.5 m: body text, 24 pixels to an em, is about 23
  on the glasses. A strong text is of the same glyphs, their edge a texel further out, and
  a bit further apart. An app names an icon by S4's name for it, to be before a text or a label
  ([icons.rs](../support/panels/src/kinds/icons.rs)). A button that shows its icon alone
  still gets its label from the app: that is its name, and it shows if the icon is not known.
- **Views:** each app with a conduit to the shell (`conduits = ["shell"]`), but for
  `voice` and `speaker`, gets a panel, the first ahead, and a new conduit replaces its view there; with no panel
  free, it takes one whose view ended, or else its conduit is closed
  ([views.rs](../shell/src/views.rs)). The panel, 1292 by 861 pixels, is the
  view's S4 viewport, 83 `ch` by 28 lines, on a background that goes 24 pixels
  beyond it. `panels::Layout` lays the app's document out once a revision, by taffy's
  flexbox in S4's units, with bounded work ([layout.rs](../support/panels/src/layout.rs)):
  each kind of widget as surfaces, texts and icons ([kinds.rs](../support/panels/src/kinds.rs)),
  a chart's values as lines or bars ([plot.rs](../support/panels/src/view/plot.rs)),
  and one not drawn as itself yet as its kind's name and its text, but one of a kind that
  is not S4's not at all. It draws them as
  quads clipped to the panel, what is blended at most twice its area and the solid
  quads six times, and says where its targets are
  ([view.rs](../support/panels/src/view.rs)). A node that names a command, as a card
  may, is one target around those in it
  ([commands.rs](../support/panels/src/commands.rs)). Colours are by role, dark, as the
  glasses add light to the room ([role.rs](../support/panels/src/role.rs)); the target
  with the focus has a brass ring within its box, and the chosen one of several cards or rows
  a thick green frame. What is a thing of its own, as a card or
  what is to press on its own surface, stands out of the panel towards the viewer, with a
  weak shade around it and an edge that catches the light, and with the focus it comes
  nearer; pressed it is below its base, and lighter, for a moment, and springs up, and the page
  the press brings comes once it has been down ([raised.rs](../support/panels/src/view/raised.rs)).
  What opens over the rest, as a menu or a dialog, stands further in front. How far each is, is in
  [height.rs](../support/panels/src/height.rs): a card is some 6 cm in front of its panel, a
  dialog some 18; each is drawn as much smaller as it is nearer, so it covers what it is laid
  out over. What is under a dialog is dimmed, and can't be looked at or pressed: the
  dialog's × stands for S4's backdrop, as a slip of the head beside it is no answer
  ([over.rs](../support/panels/src/over.rs)).
  A view says which of its quads move, and how, and is neither laid out nor drawn again
  for it: each frame copies those where they are by then, a spinner turned or a switch's
  knob on its way, and the rest as they are ([scene.rs](../shell/src/scene.rs)). What goes
  over to a place, as a knob, the pill of the tab chosen or what comes nearer, is there in
  130 ms. At most 64 things of a view move, and none once its app has stopped.
  `just pictures` draws views as PNGs, to look at.
  Each view has a thread of its own, apart from the frames: it takes in what the
  app sends, lays the document out at most once in 33 ms, always of the latest
  document (one took up to about 65 ms on the A733 when last measured, before
  widgets had surfaces, which are more to lay out), and hands the frames
  the view placed in the world. Chrome above each panel has the app's name as the
  distro has it, muted, and after it, bright, "content left out", or "stopped" once its
  view ended; why is in the log. Until its view's first layout a panel has one quiet
  line, that the app is starting, or that it stopped before it showed anything. Both are
  on plates of the panels' colour, to be read whatever is behind them. A panel
  with no view is empty; with no view at all, the first says "Nothing is open yet", as
  the shell is not told which apps will have one, and cannot tell a late one from none.
- **Pictures:** an app's image, or an avatar's photo, which fills its disc from the middle, names a PNG
  by its hash and its size, and the file comes after the page, at most 1 MiB. A view has at most 64 of
  them, of 4 million pixels in all ([s4-conduit](../support/s4-conduit/src/lib.rs)); the log says if a
  page names more. Until one is there an image's alt shows in its place, or an avatar's initials.
  The first frame that is to draw it has a thread read it, which takes the panels in turn
  ([pictures](../support/pictures/src/lib.rs), held to the rules for untrusted input), and the frames
  after that copy it to the GPU, 1 MiB each ([picture.rs](../shell/src/gpu/picture.rs)). With its smaller
  levels it takes up to 21 MiB there, for as long as the page names it: also while its panel is behind
  the viewer, and as a view that stopped goes on showing it, until another takes the panel. So all 8
  panels have 171 MiB at the most, and as much again until it is copied; what a page names no more is
  freed before the next is read. One that no frame had to draw is only its file: one scrolled out of its
  panel, or in a window one on a panel that does not show. Of such files a view keeps 16 MiB.
  A frame draws a level's text and shapes first, of all panels, then each picture once, for all places
  of one size together; only something that goes over a picture, or a page with very many places to
  compare, begins this anew ([rounds.rs](../support/panels/src/view/rounds.rs)). By a run on the A7Z each such step costs its GPU
  some 15 µs, and nothing bounds them yet: one picture in 400 sizes may take 6 ms of each frame.
- **Volumes:** a view's `spatial.volume` is a rect of its panel, which `panels`
  lays out, draws nothing on, and reports while all of it shows. The crate
  `spatial`, pure and held to the rules for untrusted input, keeps on the view's
  thread each volume's boxes, taken at each change of the document, and their
  latest poses from the app's pose flows. It fits each volume, unturned and in its
  shape, into the pyramids through its rect from anywhere a turning head can put
  either eye, its back 5 mm in front of the panel, and gives each box as the model
  matrix of a unit cube and a colour: at most 256 placed a view, covering at most
  6 rects. A box whose bounds leave its volume is left out, so none is seen over
  what is around the rect, by either eye, however the head turns
  ([lib.rs](../support/spatial/src/lib.rs)), and the chrome says content was
  left out. The view's thread draws the boxes whenever it draws the view, and
  again when poses arrive, at most once in 17 ms; a pose replaces only the boxes,
  and the view is not laid out again ([views.rs](../shell/src/views.rs)). The
  demo's box turns by its pose flow, at an angle from the time elapsed, and its ‹
  and › move it.
- **Keys and gaze:** the shell reads the keyboards it is given (`rusty-input`),
  and each key goes to the view's thread on the panel the head faces, which moves
  the focus or presses what it is on. The key model, simpler than that of S4's own
  client, is in [keys.rs](../support/panels/src/keys.rs), and what
  pressing a part of a widget does is in the widget's own file
  ([press.rs](../support/panels/src/press.rs)). When the app switches off or takes away what has
  the focus, nothing has it, and Tab and the arrows go on from that place. A dialog that
  closes gives the focus back, but not if what is under it says anything else by then. A value the user
  gives, as by turning a switch, shows at once, until the app answers with its own, and so does
  what is typed in a field, which is never logged. The line of a splitter has a grip: a
  press there takes the line, which alone goes with the look, by twentieths of the room,
  over a page that stays as it is, and the next press sets it, wherever it is. Then the app
  is told, once, and the page laid out again. With the keys, Enter takes and sets it, and the
  arrows move it. It goes back by a press beside the panel, Escape, Tab, a dialog that comes,
  or once its view, its app or the glasses go ([hand.rs](../support/panels/src/hand.rs)).
  While the user types, the keys stay with that view, wherever the head turns, until
  Escape, a select elsewhere, or Enter, which in a field of several lines begins one
  instead, or until Tab goes on from a field to what is none; then they are for the panel
  the head faces again
  ([typing.rs](../support/panels/src/typing.rs)). But once a press of a key is lost, or
  Enter or Tab ends typing with the head turned elsewhere, they are for no view, until a
  select, or an Escape, which does nothing else then; and the line above the view ahead
  says so. Lost is one that comes with no view there or before its first layout, once the
  field typed in has gone, with no room for it, or with the head turned from the last
  view before that took all it was given, unless the user types there
  ([views.rs](../shell/src/views.rs)). A dialog that comes as the user types has the
  focus only once the gaze or Tab puts it there. If the glasses' button began the typing
  and there is no keyboard, the shell shows keys of its own by the field, in front of the
  view ([pad.rs](../shell/src/pad.rs)). As the head turns they come to meet the look, moved
  by each frame, and what is pressed is the key nearest to it. Over them are common words
  that complete the one typed, but never in a password
  ([words.rs](../shell/src/words.rs)). The list is Android's, under Apache 2.0: the image
  carries its notice at `/usr/share/licenses/shell/NOTICE.txt`, and whoever ships the
  window ships it too ([NOTICE.txt](../shell/words/NOTICE.txt)). A scroll with
  more to show has a pill to press at that edge, a page at a time, as PageUp and
  PageDown do, each to a whole row where it can. It is on a strip of two lines, all of
  which takes the press, and what is in the scroll fades out before that. A scroll across
  has them at its sides, ← and → go along it, and it glides. Cards
  side by side in one, each a little narrower than it, are its pages: the next peeks from its side,
  dimmed, and all of that is one target which brings it whole. Of a long
  collection the app sends the part it is told shows, with some around it, and bars show where
  the rest will be. An app may have a scroll follow its
  end, or its start: it stays there as more comes, until the user scrolls away, and again
  once it is back ([scroll.rs](../support/panels/src/view/scroll.rs)). A pill at a side is
  over what shows there, and fades away 0.7 s after the user last looked at its scroll or
  near it, unless they go by the keys there, and starts to come back as soon as they look
  there again; it shows for 0.7 s too as a key scrolls from elsewhere. The select at one
  that is not there yet presses nothing, nor does one more at the place of a pill that
  brought its scroll to the end, unless the user looked elsewhere on that panel since
  ([pills.rs](../shell/src/pills.rs)). The gaze, the point of that panel under the
  reticle while glasses track the head, goes to the view too: once it comes on a target anew and
  rests there 150 ms, it moves the focus there. It presses only by the glasses' select, and
  only a target it is on; while a menu is open, a press out of it only closes it. Held still, it never
  takes the focus, so whichever moved the focus last wins ([views.rs](../shell/src/views.rs)).
- **Menu:** the shell has a menu of its own for what is the system's ([menu.rs](../shell/src/menu.rs)), whatever app
  is open or fails. Its sign is up left, beside the panel ahead, over all that apps show. The glasses' select on it
  opens the menu, as does Meta+S; either closes it again, as do Escape and a press beside it, and until then every
  key and select is for the menu. There the user joins a Wi-Fi network, sets how loud each sound card is or mutes
  them all, mutes the microphone, sees how the battery is ("The battery"), if there is one, and restarts the device or
  switches it off, which take a second press. A keyboard's
  or a headset's keys for the sound set the glasses' card, or else the first, also while the menu is closed. An app
  can draw a page that looks the same. So while a password is typed in the menu nothing else shows, and Meta+S tells:
  it closes the real one, and opens it over a false one. A window has no such menu, as its desktop has all that.
  An app that may have a world can give the menu a place in its own main menu
  ([panel.rs](../support/s4-conduit/src/panel.rs)): a tile with the sign and a word, or a tab
  at the edge of that menu with the sign alone, which the shell draws. A press on the tile opens the shell's menu before
  the app's; one on the tab opens it inside of that, in the place of the app's page, beside the tabs: another tab closes
  it, an Escape goes back to the page, and a press beside closes both. If the app takes that away, moves it or
  has too little room there, the menu has its usual place again. While a password is typed it shows there alone, with
  an edge of its own, and Meta+S always opens the real one. The app is told of neither. While the panel ahead shows the
  button that its app says opens its main menu, the shell's own sign is not there, unless the battery is nearly
  empty. It is back once the app ends or hasn't answered the user for 2 s, or if the button was pressed and no such
  place shows 2 s later, until one does; the first press after a place showed doesn't count, as it may close the app's menu. The button gets a
  dot once there was no Wi-Fi for 15 s, the sound is muted or the battery low, until the user opens the shell's menu.
- **Dictation:** a text field that the user picks, by a press, a click or a key, listens
  until they leave it or mute it, over any pauses; a field that the app puts them in doesn't,
  nor one for a password or a number. Ctrl+Space mutes it, for all fields until the shell starts again, and
  has it listen again; Ctrl+Shift+Space does so in Spanish instead of English. The words
  so far show in the field, and at a pause the app is told of the whole sentence at once
  ([typing.rs](../support/panels/src/typing.rs)); Ctrl+Z takes the last one back. What the user
  types meanwhile goes in after what they said by then. A press that sends the text or leaves
  the field, as Enter, Tab or a button, closes the microphone and waits until their last words
  are in, but 3 s at most; Escape drops those ([views.rs](../shell/src/views.rs)). With the
  glasses alone, the keys on the panel have one to speak, where the system can hear and not
  in such a field. It shows how loud the user is, and mutes. One beside it changes the language,
  which stays so for all fields. While they can't speak, as nothing hears any more, these keys
  keep their place, and mute it, as Ctrl+Space does then: the marker says so. Another takes the text back while there
  is any ([pad.rs](../shell/src/pad.rs)). A process of its own hears, and only that has the
  microphone. From the ask on, until that process says it is closed, the shell shows a marker
  over all else, which also says so for some seconds if the listening ends by anything but the
  user. If the process doesn't say so within 2 s of being asked to close it, it hangs: the shell lets go of
  it, and the marker says that it is being stopped. The system does that, or in a window the window: an app
  that has the microphone is killed as soon as a conduit of its own ends, so also if the shell crashes
  ([connection.rs](../system/src/app/connection.rs)). Two can't be caught: one that says it closed the
  microphone, keeps it open and tells no more how loud it is, and one that is stuck in the kernel, which no
  signal ends. Where the marker can't be seen, with the display gone,
  or the window hidden or not in front, nothing listens; the field does again once it can
  ([voice.rs](../shell/src/voice.rs)). If the process that hears ends, no field listens
  to the next one until the user picks it anew, and a mute holds. No app is told that the user speaks, and
  nothing said is logged. In a window the same process hears, if the window's `Settings` name it. It is
  started with `desktop` then, and takes the microphone that the user chose for their desktop from its
  sound server, PulseAudio or PipeWire
  ([pulse](../support/pulse/src/lib.rs)). It is not one of the window's apps: the window neither
  waits for it nor fails with it.
- **Speech:** an app that may speak has a text said by `s4_conduit::say`, in one of five voices, and hears
  as its sound begins, and then whether it was spoken, cut or refused
  ([say.rs](../support/s4-conduit/src/say.rs)). These are calls of S4's to the shell, which has a process of
  its own say it, [`speaker`](../speaker/src/process.rs), one text at a time. It needs no press: an app may greet
  the user as it starts. A text is said only while the app's panel is the one before them; until it is, and
  something is there to speak, it waits up to 10 seconds, and is then refused. Any press cuts what is said, but
  for one in the shell's menu, as does a newer text, and the user's turn to another panel or window; but none cuts
  a text that still waits.
  Speech and the microphone take turns, which [voice.rs](../shell/src/voice.rs) sees to: from the ask for
  the microphone until that is closed, or the process that hears let go of, every text is refused; and a
  field that is to listen cuts what is said, waits until the process says that it is over, and 400 ms more
  for what the speakers still hold, and only then has the microphone opened. No app gets a word in meanwhile, and the marker says to wait. If
  the process ends or hangs, dictation goes on without it, and the shell lets go of one that hangs. It ends once it sees
  that, and the system starts it afresh, with another conduit; in a window nothing speaks then until it is
  opened anew. In a window the `Settings` name the process, and the app that may speak. On
  the glasses that is an app with the grant `say`, and the process has the speakers' streams of the system,
  the glasses' first. Once they go the text is cut, and each is refused until there are others.
  An app can have the sound of a short text made ahead by `s4_conduit::keep_sound`:
  the process has it in memory, on a device also in its folder (the grant `keep`), found by a hash of app, text,
  voice and model ([kept.rs](../speaker/src/kept.rs)).
  On a device it says only what is kept, as it makes a sound three times slower than it is heard.
- **Cores:** where some are faster than others, the shell's frames keep to a fast one, what hears the
  user to another, and the sound of a text is made on a slow one: at full speed it makes frames late from
  any other. Other apps, the system and the drivers may still run on each ([cores](../support/cores/src/lib.rs)).
- **Head tracking (3DoF):** the crate `glasses` knows each model of glasses by its
  USB ids: its optics, its motion sensor's and its controller's interfaces, how to
  start the sensor, how to set its display to one picture, its stereo mode if it
  has one (the report that sets it and its size), and how their reports read (for
  now the XREAL Air 2 Pro, from the community's reverse engineering); the system
  announces only the glasses it knows. The kernel has no `hidraw`, so the
  shell reads them through usbfs: transfers kept queued on each interface's
  interrupt endpoint, the reports read as they come, gyroscope and accelerometer
  fused (Mahony's filter, with the gyroscope's bias learnt all along, as it shifts
  with the sensor's warmth, from moments the head is nearly still). Each frame is
  drawn with the orientation read last, through a perspective of the model's field
  of view, from the eye. The head turns about its neck (`glasses::NECK`): the eye
  is 8.05 cm ahead of the pivot and 7.5 cm above it, an average adult's, so
  turning the head moves it a few centimetres and near things shift against far
  ones. The ring is centred on the pivot's upright axis, at the height of the
  eye of a head held level, so the eye of a head turned to face a panel is on
  the panel's centre line. Gravity keeps pitch and roll; yaw is ahead where the
  head faced as the sensor started, and drifts slowly. Without glasses, or once
  they are unplugged, the view faces ahead; a sensor that fails ends the shell,
  as a GPU does.
- **The glasses' controller:** the model reads its messages as what the wearer
  asks, not in its own numbers, and answers those it should. On the Air 2 Pro the
  brightness rocker asks something only in volume mode, which a long press of its
  down toggles: its up recenters (ahead becomes where the head faces, and the
  shell logs how far it faced from it, the yaw drifted), and its down selects,
  pressing what the gaze is on, or else what is focused, while a picture shows. The
  glasses report no release, so a press comes up by itself, and leaving volume mode by that
  long press may select once first. In that mode they also send a volume key with each press, as an
  input device of their own: the system says which devices are the glasses', and the shell takes no keys
  of those, so the rocker sets no loudness.
- **The mode kept:** the glasses' display is kept in their model's stereo mode, if
  it has one, or else in one picture to both eyes. On the Air 2 Pro that is mode 3,
  side by side at 3840x1080. Any other mode, the one they start in or one they
  switch to themselves, as at a long press of the rocker's up, is set back, at most
  3 times a run. It is first asked 2 s after they are given: set earlier, they may
  ignore it. Their DisplayPort sink shows a picture again only after a fresh
  lease and mode set, so the shell exits with `qdos::RESTART` when the connector
  shown changes, and 3 s after their display came back to the mode kept if it did
  not change before. Word that the connector is connected and prefers a mode of the
  size shown is no change: the shell often finds the display before the system
  tells of it. While they change mode their connector is disconnected: the
  shell keeps the lease, draws nothing, and exits once a connector is connected, or
  after 15 s, as when they are unplugged. With the lease closed the kernel probes
  the glasses, and may light them, as they change: on the A7Z they then came back
  late or without stereo.
  The shell takes the display's mode of the stereo mode's size over the one it
  prefers, and that one if no CRTC shows the other; glasses given after the
  display was found start it afresh, to take it. On the A7Z, 3840x1080 at 60 Hz
  (297 MHz) needs the DisplayPort module that `boards/a7z.toml` packs, its pixel
  clock raised to 300 MHz from the 154 MHz of DockSeed's release.
- **Stereo:** on a display of the stereo mode's size, each frame is drawn for
  each eye on its half, the left eye's on the left, through the model's field of
  view, from where `NECK.eyes` puts that eye: how far apart the eyes are is the
  wearer's, not the glasses'. The boxes and the quads' vertices are copied once a
  frame and drawn for each eye through its own clip. The reticle
  moves over what the look is on, a hair in front of it, so the eyes meet on both at once
  (`Reticle` in [scene.rs](../shell/src/scene.rs)), and still shows over all but the markers. The gaze
  and the panel faced are the head's eye's, between the two; the volumes are
  fitted for wherever either eye may be (`NECK.reach`). A picture of any other
  size is drawn once, for the head's eye.
  A panel is drawn over the whole world, so while something of that straight ahead is nearer
  than the panels, wherever the head looks, all of these come to 1.35 m from the eye: the eyes are
  further apart for them, which leaves each as large as it is, and the gaze on it where it is
  (`Nearer` in scene.rs, [near.rs](../shell/src/gpu/near.rs)).
- **Failures:** each wait for the GPU has a timeout of 2 s, and a frame not shown 5 s
  after its commit counts as a hang. A timeout, a failed call, the display's loss
  or new lease, or no GPU at all ends it with a line that says why, and the system
  starts it again, as any app. A display given with no connector connected is looked
  at again every second; a mode it cannot show waits for a connector to change.
- **In a window:** `just window` shows the demo's view in a window of a desktop
  (`window/`). The views, the panels and the drawing are the shell's, as a library. On an
  Android phone, where an app starts no programs, the library shows views from threads instead
  (`App::Thread`), which nothing keeps from each other; and the phone says why, if they can't show.
  There the panels keep clear of the phone's own bars, and Back leaves
  the app, once there is nothing to go back from in it: an app says which of its buttons goes back
  (`panel::goes_back`), and an Escape presses that too. The
  pointer stands for the gaze, its button for the select, and the wheel scrolls what is
  under it; a drag beside the panels, or a swipe sideways, turns them, and they come to rest with
  one ahead, but over a scroll across either has that go on by a page
  ([front.rs](../window/src/front.rs)). A finger presses as it is lifted, unless it moved: then
  what is under it goes along, or its app is told of the swipe, if it asks for that there
  (`panel::swiped`); and a field that it presses has keys on the screen. While it stays another
  may press too, as two thumbs type. A phone has the finger feel what goes down under it, if its
  user wants that; and its own keyboard comes there in place of the keys, and the view keeps clear of it
  ([phone/keyboard.rs](../window/src/phone/keyboard.rs)). It is another program, which so has what is typed
  there: it is asked to learn nothing of that, and told which field is for a password. If its app asks to be told of that
  (`world::pulled`), a drag beside the panels pulls the world instead of turning them, and two fingers,
  or the wheel there, pull it nearer or farther off: then the app says where the world goes, and that
  follows. It hears of a finger there as that is put down, to hold the world still under it. With the
  glasses it hears of a press on no panel and on no screen in the world, as of a pull with no way. Where the
  pointer rests, the focus goes neither into a field nor out of one: that takes a click or a key. An app
  whose view says so (`panel::stands`) has its panel at the side: at the right of the window, or below once that
  is higher than wide, and what is free is the world's ([look.rs](../window/src/look.rs)). In a high window a panel at the
  top or the bottom reaches to the other edge, as far as it may have text. The
  app is told that panel's size as it changes. The other panels show only as the ring is turned,
  and the app's name only while there is another, or once it stopped. On the glasses
  such a panel is at the right of what is straight ahead, turned to the wearer, and both are
  in sight ([scene.rs](../shell/src/scene.rs)). A panel at the top is higher
  up, and one at the bottom further down, on the glasses and in a window. They have no surface: only what
  stands on them shows, and the look goes past them between that. The marker of the microphone is below while
  one is at the top. Behind the panels
  is a world of a floor and a sky
  ([world.rs](../shell/src/gpu/world.rs)), always or only while an app has one, as the
  window's `Settings` say, which also name the app that may; `qdos-window` always has one. If
  the desktop has no GPU and draws with the processor there is none, but a plain colour.
  The world is drawn first, and the depth of its things cleared after it, so that it hides
  nothing. Its five pictures, 31 MB with their smaller levels, are computed as it first
  shows, on threads of their own ([scenery](../support/scenery/src/lib.rs)), and copied as on
  the glasses, with a frame for each part; the plain colour shows until then. Its clouds and
  the shade on its floor move, slowly: at rest the window draws ten
  pictures a second for them. While the world or a thing in it moves it draws as many as the display
  shows. It draws none while it is minimised, nor on Wayland while it is out
  of sight in any way; X11 mostly doesn't say that others cover it. Each app is a process,
  started with its connection as the system does. A conduit to the shell and the files it asks
  for are all it gets on that ([apps.rs](../window/src/apps.rs)), but it is not confined, as it
  runs as the user. The user chooses such a file in the desktop's own dialog, which names the
  app: the desktop's portal opens it over the session's bus
  ([portal](../support/portal/src/lib.rs)). An app gets none (`Elsewhere`) unless its view is
  ahead, in a window in front, and not only passed by as the ring is pulled; it has one dialog
  at a time, and no next one for a while after one that closed without a file. The window opens
  the file itself. Without a portal the answer is `NoPicker`. Once the last app ended, the
  window closes, unless one crashed: then it says which, and stays. As the user closes it, an
  app that says it has something unsaved ([`CLOSE`](../support/s4-conduit/src/lib.rs)) is asked
  to settle that and end itself, and the line above its view says how to end it all the same
  ([views.rs](../shell/src/views.rs)). The
  GPU is reached through the desktop's Vulkan loader, and draws into a swapchain
  ([window.rs](../shell/src/gpu/window.rs)). The window's size is kept for the next time
  ([size.rs](../window/src/size.rs)). In a field Ctrl+A selects all of the
  text, until a click, Escape, or a key that types or moves the caret. Ctrl+C copies what
  is selected to the desktop's clipboard, and Ctrl+X takes it out of the field too, but
  neither does so with a password; Ctrl+V pastes, and Ctrl+Z takes back what was pasted or said last
  ([clipboard.rs](../window/src/clipboard.rs)). It composes no text, and a
  drag selects or slides nothing; and it has no title bar on a desktop that leaves that to
  the window, as GNOME.

## The image

`qdboot` builds a GPT disk image from a board profile (`boards/<name>.toml`), what
the hardware needs, and a distro profile (`distros/<name>.toml`), which apps run.
Everything the system runs is in one initrd: no package manager, no shell, no
external binary.

| # | Name | Content |
|---|---|---|
| | (gap) | the board's bootloader blob; on the A7Z Radxa's, raw at 128 KiB |
| 1 | `boot` | FAT32: `boot.scr`, and on the A7Z `uboot.env` |
| 2, 3 | `state1`, `state2` | raw: one 4 KiB copy of the boot state each |
| 4, 5 | `slot-a`, `slot-b` | FAT32: `Image`, `initrd`, `dtb`, `cmdline` |
| 6 | `data` | btrfs labelled `qdos`, mounted at `/qdos` |
| 7 | `models` | FAT32, mounted read-only at `/models`: the models of a distro that names some, such as those that hear, and their licences |

`boot` is 64 MiB, the slots 256 MiB each, and `data` the rest of a 1 GiB image; on the
A7Z the partitions start at 16 MiB. `models` is there only if the distro names models:
it follows `data`, which has the same place without it, and the image is 1.5 GiB. An update
leaves it as it is, and each model lies in a folder named after it and its revision. Both
slots get the same bytes. No partition is an EFI System Partition, and the state copies
have a type GUID of their own, so U-Boot writes to neither of its own accord. Nothing on the
device rewrites the partition table.

`qdboot write` writes an image to a card ([card.rs](../qdboot/src/card.rs)). If the card has
the image's `data`, of its type, place and size, and no partition the image doesn't have
(`models` aside), `data` is left alone and all else is made the image's, table and state
included. The order makes any break one that the next run mends: the first block of `boot`
wiped, without which U-Boot finds nothing to start; the table's copy, then the table, so one
of the two is always whole; the rest, which is read back; that block. Any other card, or one
to be emptied, loses its table first and gets the image's last. The table's copy is at the end of the
image, not of the card, and counts only behind a first sector that is still a GPT's: a card
that a camera partitioned since is not taken for ours. After the answer the size, the table and
the number that Linux gives each medium (`diskseq`) are read once more, so that no other card put
into the reader meanwhile is written.

A build takes exactly the packages the board's lock file pins by size and SHA-256.
Only `qdboot lock` reads a repository's index, after checking its signature against
pinned keys: Alpine's in the source, a Debian repository's (Radxa's, for the A7Z's
U-Boot) in the profile. What a profile fetches by URL, such as the A7Z's kernel
(DockSeed's mainline release) and firmware, it pins by size and SHA-256 too. The Wi-Fi
chip's firmware comes without terms from its maker; Radxa's package lists it under GPL-2,
without a source. That is to be settled before an image goes public (#236). A module the
profile has a file for, built by a `just` recipe and pinned by SHA-256, is packed in
place of the package's. The initrd holds the profile's modules alone, and the files
it names, such as firmware: the kernel's loader finds it in `/lib/firmware`, and the A7Z's
Wi-Fi driver opens its own there. For a distro
with an app linked against Alpine's musl, it holds the `lib/` and `usr/lib/` of the
profile's `libraries`: on the A7Z Mesa's Vulkan driver and what it links ("The
shell"). A profile can replace a file of these libraries as it does a module: the
A7Z packs its own build of the driver, Mesa's with `boards/a7z-mesa.patch`, which draws
faster.

## Boot

1. **Radxa's boot chain:** Allwinner's first stage, which trains DRAM, then U-Boot's
   SPL, TF-A and U-Boot. U-Boot loads `uboot.env`, which is its built-in environment
   with `bootdelay=0` and no `preboot` (so no countdown and no USB scan), and with the
   initrd's address above a word that TF-A changes later, and runs `boot.scr` from
   partition 1.
2. **`boot.scr`** (`qdboot/src/image/boot.cmd`) reads both state copies and picks a
   slot (next section). It loads the slot's `cmdline`, `dtb`, `Image` and `initrd`.
   Then it appends what rollback and the daemon need, after the slot's text, so that
   where both give a parameter the script's wins: `panic=5 watchdog.open_timeout=60
   gpt qd.slot=A|B qd.root=<the data partition's UUID>`, plus `qd.trial` or
   `qd.state=lost` when they apply. It removes a `--` that stands as a word, between
   spaces, in the slot's text, which would hand those parameters to `/init`. That
   guards against a slot's mistake only: a slot can still hide them, with an open
   quote say; its text comes from a signed bundle, or from whoever holds the card
   ("Trust"). Before `booti` it runs the board's `before_booti`
   command: on the A7Z `sunxi_boot_arisc`, which starts the ARISC, the
   power-management core, without which power-off and restart hang. If a slot does
   not load, the script tries the other; if neither loads, it resets.
3. **The kernel** starts `/init` from the initrd.
4. **The system process** mounts `/dev`, `/proc`, `/sys` and `/run`, loads the
   board's modules in order and then turns module loading off. It turns SysRq off,
   disables user namespaces and opens the watchdog. It starts its services and logs
   "System ready". The root is mounted at `/qdos` (`nosuid,nodev,noexec`) when it
   appears: the partition named `data` whose GUID, read from its disk's GPT within
   5 s, is the last `qd.root`. A candidate that fails gets four tries, 2, 4 and 6 s
   apart. Once a root is mounted, no disk's GPT is read for one. The partition `models` of
   the root's disk goes to `/models`, for every app to read; without it the system goes on,
   and dictation says that it isn't set up.

The development loop (`just run`, `just smoke`) boots the kernel directly with only
`qd.root` (`out/direct.cmdline`), so there is no slot to commit.

## The boot state

The state is three variables: `slot` (the committed slot), `next` (the slot to boot
next; it differs from `slot` only while a trial is pending) and `seq`, a hex counter.
Each copy is a U-Boot environment blob: a CRC-32, then `key=value` entries, padded to
4 KiB, which the script reads with one `env import -c`. Readers take the valid copy
with the higher `seq`; writers overwrite the other copy with `seq + 1`, so a torn
write loses that one change. `support/bootstate` owns the format.

An update makes three writes:

| Step | Who | Write |
|---|---|---|
| arm | the updater, once the inactive slot is written and checked | `next` = the other slot |
| consume | `boot.scr`, when `next` ≠ `slot` | `next` = `slot`, then it boots the trial slot with `qd.trial` |
| commit | the system process, in the trial slot, once healthy and its essential apps ready | `slot` = `next` = the running slot |

A normal boot finds `next` = `slot`, boots it and writes nothing. A boot is a trial
whenever the running slot is not the committed one: a consumed trial, a fallback
because the committed slot did not load, or lost state (no valid copy: the script
tries A, then B, with `qd.state=lost`, and the commit writes a fresh state).

## Updates

An update bundle is one file, read from the start of a disk:

| Bytes | Content |
|---|---|
| 8 | the tag `QDSLOT02` |
| 2 | the manifest's length, at most 1024 |
| n | the manifest in `postcard`: board, version, the image's length and SHA-256 |
| 29792 | an SLH-DSA-SHA2-256s (FIPS 205) signature over the tag and the manifest |
| the rest | the slot image: the slot partition up to its last used block |

- Before the signature holds, the reader (`support/bundle`) looks at nothing but the
  10-byte header. Then the manifest must decode with no byte left over, name the
  image's board, and give a length of whole blocks that fits the slot. The key and
  the board are `/etc/qdos/bundle.pub` and `/etc/qdos/board` in the initrd; an image
  built without a key takes no updates. Any validly signed version is taken.
- **Where bundles come from:** any whole disk other than the root's that starts with
  the tag, such as a USB stick or an SD card in a reader. Disks are looked at when
  they appear and once the root is mounted. The kernel is asked to check removable
  disks for media every 2 s, so a card put into an attached reader is seen too.
- **Writing a slot:** only the slot that is not running, and only while the running
  slot is the committed one; during a trial bundles are ignored. The updater first
  reads the image on the drive and compares its hash, writing nothing, so a bad copy,
  such as a stick pulled out in the middle of its write, is skipped. Then it wipes
  the slot's first block and syncs, writes the rest while hashing it, compares the
  hash, reads the slot back and compares again, and writes the first block last. The
  read-back goes through the page cache, which still holds what was written, so it
  catches little more than a write that went elsewhere, not a bad medium. With its
  first block last, a slot cut short has no filesystem and U-Boot does not load it.
  Then it arms the slot, and the next boot, whenever it comes, tries it.
- **The record**, `/qdos/update/record`, is replaced whole on every change: what each
  slot holds, the pending install with the `seq` of its arm, and the last 8 failed
  bundles: those whose image does not fit the slot, and those whose trials gave up.
  Every copy of a bundle has its id, so a bad copy or a write that went wrong does
  not mark it failed. At each boot it is compared with the state. A lost arm is armed again. A
  trial that ran and did not commit (switched off, a panic, a failure, an essential
  app that failed or was not ready) has its slot's
  hash checked and is armed again, up to 3 trials; then the bundle is marked failed.
  A failed bundle, or one in a slot already, is skipped: a stick left in installs once.
  The slot's hash is checked for that, as a card written anew keeps the record but not the
  slots.
  A boot that fell back from the other slot forgets what that slot held, so the
  bundle on a stick left in is offered again.
- **Keys:** `qdboot keygen` writes a pair; the development one is `keys/dev.pub`
  (committed) and `keys/dev.key` (kept out of git).

## Health and the watchdog

- **Healthy** means: 30 s after the root was mounted, the system is still ready and
  the root still writable. A consumed trial (`qd.trial`) commits once it is healthy
  and every essential app is ready, whichever comes last. Nothing else counts: not
  the network, the MCU or the optional apps. A boot with lost state commits once
  healthy and waits for no app: the next update is how a broken app is mended.
- **A trial that does not commit** within 2 minutes of the system process's start
  (its root never mounted, the commit failed, it was not ready, or an essential app
  was not) ends the system process with a failure, so the committed slot boots
  next. A boot with lost state has no such limit: it has no committed slot to go
  back to.
- **An essential app that fails in a consumed trial,** that does not start, or ends
  or breaks the protocol before the commit, ends the trial in the same way, at once
  or, so that the failure log is kept, once the root is mounted; so does a manifest
  of apps that cannot be read, decoded or checked (an image without one has no
  apps). The warning of a trial that ran out of time names the essential apps it
  still waited for. In any other boot, and after the commit, an app's failure only
  has it started again ("Apps").
- **The supervisor's policy:** when the system process exits with 0 the machine
  powers off, and with 42 it restarts. Anything else is a failure: the supervisor
  keeps the last 256 KiB of its log in `/qdos/log/failure`, then restarts if the
  system ran for 30 s or more, or at once in a trial (`qd.trial`), whose next boot is
  the committed slot. An earlier failure powers off, so a system that cannot run does
  not loop. Before either it kills what is left, syncs and unmounts the root.
- **The watchdog** belongs to the system process: it asks for 10 s, and only its main
  loop feeds it, every third of that and as a stop begins. An orderly end stops the timer with
  the magic character. A crashed system process leaves it running, which gives the supervisor one
  timeout to end the machine. A kernel panic reboots after 5 s (`panic=5`).
- **A restart** is the kernel's emergency restart, with the watchdog armed again at
  1 s, because `reboot(2)` stops the timer first. On the A7Z the restart resets the
  board through the ARISC; if one hangs anyway, the timer resets it a second later.
- **Not covered:** Radxa's U-Boot does not start the watchdog, so nothing guards a
  hang before the system process opens it. A committed slot that hangs early
  is reset again and again. The A7Z does not tell the next boot of a watchdog reset.
  With a display powered from its USB-C port J4, both CPU clusters at their top
  speed reset the A7Z on a weak supply (seen on a PC's port; 5 V / 3 A on J16 is the
  untested remedy), so a trial under load can be lost.

## The battery

A board can be on a PiSugar 3, whose place its device tree names (`pisugar,pisugar3`), on the A7Z the header's I2C
bus. The system only reads it, every 15 s, and tells the apps granted `power` that it is on the charger, or about how
many percent of the time that a full one lasts are left, in tens, and whether that is low. That goes by the voltage, by
a table from one run of one battery, as the PiSugar's own percentage falls much faster at the end
([pisugar](../support/pisugar/src/lib.rs)). Its answers fail or jump under load, so the first word comes after a minute,
and that it is low or on the charger within one; how much is left goes by 4 minutes. Once it is low it is read every
5 s, as the voltage falls ever faster then. If four looks in a row fail there is no battery, and it is asked once a
minute from then on. The kernel writes each error of the bus to the console.

At 3450 mV the battery is nearly empty. The system tells so, the shell says it over any app, by the sign of its menu and
in the lower third of the picture, wherever the head turns, and half a minute later the system stops as for a Shutdown,
unless a charger came or the voltage is above 3500 mV again. So nothing should be cut off as it is written; how long the
battery lasts from there under load wasn't tried. The PiSugar's output stays on, as nothing is written to it: to start
the device again the user switches the PiSugar off and on. One whose output is off doesn't feed the board, and counts as
none.

## The network

Each Ethernet interface is configured by DHCP for as long as it is there. After a failure
the system tries again, after 1 s and up to 32 s, so a slow switch needs no restart. From
half the lease on it asks for the lease again. If none is given by its end, or its server
refuses, the addresses go, IPv6's too, and with them the routes, and it starts over. An
interface that has an address already, as in a container, is left as it is.

Without a cable the system waits for one. If it is pulled, the addresses go at once. When
one is plugged in, the system asks for a new lease, as it may lead to another network.

With a cable and Wi-Fi both connected, the cable goes first, for its name servers too. When it
is pulled, Wi-Fi is there already.

The apps get `Connected` and `Disconnected`, and are told on connecting which interfaces
there are. `LinkChanged` tells of a cable pulled or plugged in. The name servers are in
`/etc/resolv.conf`, for apps with the grant `network` only. Our own programs cannot look
names up through the standard library: eyra's `getaddrinfo` runs `getent`, which no image
has.

**The clock** starts at the date of the commit the image was built from, unless the board's
own clock says a later one. Once an interface is connected the system asks
`time.cloudflare.com` for the time (SNTP), sets both clocks, and asks again every day. The
apps get `ClockSet` the first time, for what needs the right time, such as a certificate's
check. They aren't told of later corrections, which can go backwards. It may never come, as
without a network, even if the clock is right, so no app should wait for it for ever.

An answer from before the image's date is refused. Any later one is believed, so who
controls the network can still set the clock ahead. The board's own clock then keeps that
time through a restart, until an honest answer.

### Wi-Fi

The system joins the networks whose password it has (`/qdos/secrets`, under "Trust"). While
there are none, no radio listens unless an app asks for a list. Then each wireless interface
listens on every channel that the rules for the radio leave open, until a known network is
heard, with a wait between two looks of 1 s and up to 32 s. It tries three access points of each known
network: the strongest, then the strongest of each other band that has it, and then the next. After another
look, or when an app asks again, those that have just failed let the others go first, all but the strongest. It is
configured as an Ethernet interface is once one let it in.
When a connection ends, it joins the same access point again at once, and keeps its addresses
if that takes no more than 3 s. The apps see the link go and come, but stay connected. As there
may be another network behind the access point by now, a server is asked whether the lease
still counts. If joining fails, the interface is taken down, so that no address of the network
is left, and the next access point is tried; after the last one it listens again. A connection after
such a quick return that lasts less than a minute is given up in the same way, as an access point may
keep sending us away. But if we were in the network for 10 s or more, it listens first, and the waits
start over. While the user waits to get into the network that they chose, the access points that don't
answer are tried once more, after another look: they may only have been slow, and the choice is not tried
again by itself, as the password is kept only once one has let us in.
Only networks with a password count, by WPA2 or WPA3, as nothing would prove that an open one
is ours. A radio that listens sends nothing, so nobody learns that we are there; whether the
A7Z's chip keeps to that is not shown yet, as its firmware can't be read. The log never names a
network, as that would tell where the device is.

**A hidden network** leaves its name out of what it sends, or sends zeros, so listening doesn't
find it. The user has to type its name, and say that it is hidden, which is kept with the password.
If a look hears an access point that hides its name and has a password, the radio asks for the network
by its name on that channel, if the rules let it send there; and again after each look, unless that
access point has told its name. Without a known country the kernel opens the channels 12 and 13 and those of
5 GHz only once an access point is heard there, and those shared with radar never: a hidden network that is
only there isn't found. Where no access point hides its name nothing is asked, nor while we
are in a network, nor for a list.

This gives away more than an open name does. Whoever puts up an access point without a name, or is near
one, reads the names of all the hidden networks that we know, after each look: about every half minute
once the waits have grown. The radio's address in it is always the same, so the device can be followed.
And who has a name can pretend to be that network. We don't get in there, but our try by WPA2 gives them
something to test passwords on, for as long as they like, unless we joined the real network by WPA3
before. So a hidden network needs a long password. Hiding protects nothing: whoever joins a network
sends its name for all to read.

**Choosing a network:** the app with the grant `wifi`, which is the shell's, has requests for
it ([qdos/src/wifi.rs](../qdos/src/wifi.rs)), so no other app sees a password. The list has
what one look hears, and the known networks; only the app that asks gets it, as it tells where
the device is. That app is also told the name of the network that a radio is in, from when that let us
in, also if the system joined it by itself, until we are out of it. To join a network ends the
connection before it. The password goes to the store
once it has let us in: a wrong one is never kept. A request that fails says why: that the password is wrong
only if the strongest of the access points that were tried shows it, or at least half do. If the store is damaged that
is told too, and the app can ask to begin anew: the damaged file is put aside
(`wifi.damaged`), and deleted when a network is forgotten or the app begins anew once more.

**WPA3's exchange** (`support/sae`) goes before the handshake if a network has WPA3; but if it has
WPA2 too and the radio can't do WPA3, it is joined with that. If the exchange fails, WPA2 isn't tried
at that access point, and the log says so: whoever records a handshake of WPA2 can try passwords on it
for as long as they like. With the exchange each try takes one with us or the access point. It makes
the handshake's key, new each time. The access point's orders, such as to leave, are proven with a key
of their own then. All this needs a driver that leaves the exchange to us and takes that key, and an
access point with the newer way to use the password (hash to element): how long the older one takes
tells of the password.

**Once joined by WPA3, a network isn't joined by WPA2 any more,** as anyone could pretend to be it with
only WPA2. That is kept with its password, and holds for every access point of that name and every radio
of ours, also one that can't do WPA3. If the network is heard with only WPA2, its access point may have
been changed, so an app that asks to join it is told, also one that gives the password anew: somebody
who pretends to be the network can have the user asked for it. Only to forget the network lifts this. If
that WPA3 let us in can't be written down, the network is not protected until it does so again. Of a
name that is heard with both, access points with WPA3 are tried first.

An access point that has forgotten us, after a restart for example, can't prove its goodbye any more,
and anyone can send one like it. So we ask then whether it still knows us, which it can prove (an SA
Query). If five questions in a second get no answer, the connection has ended. If it does know us, such
goodbyes change nothing for 10 s.

**The handshake** (`support/wpa2`) proves to each side that the other knows the password, and
makes the keys. Until it is done the kernel lets nothing else through, and the link counts as
dormant. A key is installed once: an access point that repeats a frame is answered, but the
key that came with it isn't installed again, which would have the radio repeat itself (the
KRACK attack). If a request to install one gets no answer, the connection ends. The handshake's last
answer has to go out before its key is there, as the access point can't read it otherwise. So we wait
until the driver has sent it, or for 200 ms.

Anyone in reach can make up what an access point sends. So the system process doesn't look at
it, but hands it to a process that does (`/wifi`). That has one socket to the system process, no
capabilities, no network, and a cgroup with the companion's limits. If it ends, sends nonsense
or takes over 5 s, the look or the connection has failed. There are two:

- **One reads what a look heard,** the network's name and how it is secured, one access point after
  the other, and is killed then. The strength comes from the kernel. A look reads the 512
  strongest access points, each up to 8 KiB, and logs how many it left out.
- **One does the exchange and the handshake,** and stays as long as the connection, for new keys. It
  knows what is made of the network's password, but not the password, and only of the network that
  is joined. So it has a uid of its own.

## The companion

- **The link** (`support/link`) runs over the MCU's USB serial port (CDC-ACM,
  `303a:1001`). A frame is a zero byte, the COBS encoding of `kind | body | CRC-32`
  (at most 254 bytes) and a zero byte; bad frames, such as the ROM's boot text, are
  skipped. The frozen part is the hello: `QDLK`, the version, the sender's random
  session id, the one it last heard, and a 32-byte identity, for the MCU the SHA-256
  espflash appends to the app image. Each side sends one every second, is up while
  it holds a hello of its version that heard its session, and calls the peer silent
  after 3 s without one.
- **The companion process** starts when the board's tty appears, with the tty (raw)
  and a socket to the system process and nothing else: uid 999, no capabilities,
  `no_new_privs`, no network, a cgroup with `pids.max` 1 and 16 MiB of memory. It
  reports small typed messages (hello, up, down, silent, a flash's progress) and is killed
  for anything else. It is started again after it ends, after 1 s and up to 32 s.
- **Firmware updates:** the image carries the MCU's firmware
  (`/lib/firmware/qdos/companion.bin`). Once the SBC's slot has committed, an MCU
  that says another identity, or nothing for 10 s, is flashed. The system process
  counts the flash on `/qdos/companion/record`, then hands the image over as a
  read-only descriptor, never a path. With `support/esprom` the companion puts the
  chip into the ROM's download mode through the DTR and RTS lines, turns the RTC
  watchdog off, writes, checks the ROM's MD5 and resets the chip into its firmware.
  `esprom` can send eight of the ROM's commands and no other: no eFuse write.
- **Rollback:** each image gets two flashes. The carried image is kept as the last
  good one (`/qdos/companion/good`) once the MCU says its identity. A carried
  firmware that never comes up is followed by the last good one, with two flashes of
  its own; then the MCU is left alone, with a warning. A failed MCU update does not
  roll the SBC back. `/qdos/companion/manual` turns flashing off.
- **The firmware** (`firmware/`, Rust on esp-hal and embassy) holds no update code:
  the ROM, which cannot be erased, is the recovery path. Its RTC watchdog resets the
  chip after 4 s and is fed every second, which leaves the flasher over a second.

## Trust

- **Invariants of the A/B scheme:** writing one slot cannot damage what the other
  slot needs to boot, and the running slot is never written. A new slot gets one
  attempt. Every state change is one small write to one of two copies. A normal boot
  writes nothing. Nothing irreversible happens before the new slot commits: the MCU
  is flashed, and a new version may migrate data on `/qdos`, only after it.
- **Signing protects the channel, not the card.** `boot.scr` and the slots are not
  verified at boot, so whoever holds the card decides what runs. The bootloader and
  `boot.scr` with `uboot.env` are not updated in the field. A validly signed older bundle
  can roll a device back.
- **The A7Z's Wi-Fi driver is the vendor's,** in C and inside the kernel, outside our rules.
  It reads what every access point near it sends, and binds to any USB device that has its
  ids. DockSeed, whose patches bound some of its parsers, has not reviewed all of it.
- **Secrets**, such as the password of a Wi-Fi network, lie in `/qdos/secrets`, a file for each
  owner, which reaches only its own by their names (`hw/secrets.rs`). Only the system
  process can read them, and it shows none in its log. They are not encrypted yet, so
  whoever holds the card can read them.
- **Trust flows from the SBC to the MCU,** which verifies nothing, holds no secret and
  has no eFuse burned. Anyone who can reach its USB port can reflash it.
- **Untrusted input** (the MCU's link and ROM, what access points send, update bundles, disks' GPTs, the boot
  state, what apps send, what glasses send, the S4 messages between an app and the
  shell, the answers of name and time servers) is parsed by crates that forbid `unsafe`
  and deny indexing, `unwrap`, `expect` and `panic`; what input devices send, by
  `rusty-input`, which denies the same and whose ioctls are its only `unsafe`. `just test`
  runs clippy on them, and on S4's `s4-protocol`, whose lints Cargo caps as a git
  dependency.
  Its CBOR decoders, `ciborium` and `half`, are taken as `postcard` is, behind
  S4's check of the bytes' depth and lengths first.
- **Privileges:** each app, the companion and each Wi-Fi process has its own uid, no
  capabilities, no network but by the grant `network`, and its own cgroup with its own
  limits, which every kill takes whole. The apps together may use all memory but 256 MiB. Module loading,
  SysRq and user namespaces are off; the A7Z's development profile turns SysRq back on for the bench.
