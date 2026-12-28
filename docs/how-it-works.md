# How qdos works

qdos as built now: on a Radxa Cubie A7Z (Allwinner A733) with a LilyGO T4-S3
(ESP32-S3) as its companion MCU, and in QEMU for development. Open work is in issues.

## The pieces

- **PID 1** is the supervisor. It starts the system process, and restarts or shuts down the machine
  when that ends. Both are one program, [system](../system/src/lib.rs).
- **The system process** has the devices, the disk, the network and the updates, and starts the others.
- **The apps** are those the distro names. Each talks to the system process over a socket, and gets
  through it what it is granted. The shell, where the distro has it, draws all that the user sees.
- **The Wi-Fi process** reads what access points send, and is there only while there is something to read.
- **The companion process** talks to the MCU, a microcontroller beside the board.

## Apps

A distro (`distros/<name>.toml`, [qdboot/README.md](../qdboot/README.md)) names the apps of an image,
and for each its grants, the apps it talks to, and whether it is optional. The system process starts
them all. An app links the crate [qdos](../qdos/src/lib.rs), whose docs have an example.

Each app runs apart from the others:

- **As a user of its own,** with no capabilities. The number follows from the app's name, so what it
  keeps stays its own whatever other apps come and go.
- **In a cgroup of its own:** at most 1024 processes, and an equal share of all memory but 256 MiB. It
  is killed with all that it started.
- **In a network of its own,** which is empty, unless it has the grant `network`. It can still read the
  names, MAC addresses and traffic counters of the system's interfaces in `/sys/class/net`.
- **With an equal share of the log,** so that one app's flood doesn't hold back the others.

### Grants

What an app may use is what its distro grants it. Every app hears of the system's, the disks', the
network's and the apps' events.

| Grant | What it gives |
|---|---|
| `display` | a lease of each display card, to draw on all its screens |
| `input` | each input device, to read |
| `gpu` | the GPUs, to draw with; one that appears later comes at the app's next start |
| `glasses` | each pair of glasses' own USB interfaces |
| `microphone`, `speaker` | the sound streams that record, or those that play |
| `loudness` | to set how loud each sound card is, and to mute them all |
| `wifi` | to list the Wi-Fi networks, join one and forget it, and to be told which one we are in |
| `world` | to fill all that the user sees around the panels ("The shell") |
| `say` | to have the shell say texts aloud; it does so only while no microphone is open |
| `network` | the system's network. The app can also ask the kernel which Wi-Fi networks are near, and so learn where the device is |
| `power` | to shut down and restart, and to know how the battery is |
| `keep` | a folder of its own, for its files |

Each grant has one holder at most, but for `say`, `network`, `power` and `keep` (#13). An app can pass
on what it holds to another. When the system takes back a screen, an input device or glasses, the
copies are taken back too. A sound stream isn't taken back: whoever got a copy has it until the sound
card goes.

- **Sound:** no app gets a card's controls, as they reach all its streams. The system sets the volume,
  for the holder of `loudness`, and keeps it in `/qdos/sound`. A card that was never set starts at 30 of
  100. A card without a switch may still be heard, very quietly, while it is muted. One whose volume
  can't be set, such as most HDMI ones, plays nothing at all (#316).
- **The folder** is `/qdos/kept/<app>`. No other app can reach it, and no program runs from it. Nothing
  bounds what an app keeps: one can fill the disk for all, and then no update can be installed, not
  even one that would mend the app. The folder of an app that is renamed or removed stays.

### Conduits

Two apps that the distro joins get a conduit: a pair of sockets that the system makes and never reads.
The apps send each other messages of their own over it, and files with them. The rules are in
[qdos/src/apps.rs](../qdos/src/apps.rs).

An app shows its view through a conduit to the shell, in [S4](https://codeberg.org/Virto/s4): the app
sends a document of widgets, and the shell sends back what the user does. The view can have 3D boxes
in it, pictures, and a world around it. An app's author uses
[support/s4-conduit](../support/s4-conduit/src/lib.rs), which has the limits, too. A link in a view
leads nowhere yet.

S4 is under the AGPL-3.0-or-later. A program that links it, as the shell and the demo app do, is under
the AGPL's §13 as a whole, as §13 of qdos's own GPL-3.0 allows, and has to ship
[its text](../support/s4-conduit/AGPL-3.0.txt). The system process doesn't link it, and `just test`
checks that.

### An app's life

An app says when it is ready. After an update the system waits for that from every app that isn't
optional, before it keeps the new version ("Health and the watchdog").

An app that ends, or breaks the protocol, is started again after 1 s, and after a longer wait each
time it fails within a minute, up to 32 s, unless it asked to be started again. It starts afresh,
with its devices and the state as it is then. Every app is told which apps run, so the shell can
show one that keeps failing. Only in an update's trial does the machine restart for that, with the
old version, if the app isn't optional. Otherwise the way to mend an app is the next update.

The app with the microphone is also ended, and started again, as soon as one of its conduits ends:
then nobody shows the user any more that the microphone is open.

Any app may ask for a file of the user's, without a grant. It is to get only the one that the user
chooses, to read, and its name, but not where it is. There is nothing yet to choose with, so the
answer is always that there is none.

## The shell

The shell draws what the user sees in the glasses: panels in a ring around them, each with the view
of one app, and a small ring where the head looks. It is an app like the others, with grants of its
own. The distro `shell` runs it on the A7Z, beside the demo app and the two apps that hear and speak
for it. If the GPU, the display or the glasses' sensor fails, the shell ends with a line in the log
that says why, and is started again.

### Panels

- **A view** is a document that an app sends, over the conduit to the shell that its distro gives it
  (`conduits = ["shell"]`). The shell lays it out and draws it, about 83 characters wide and 28
  lines high; what is longer scrolls. A widget that it can't draw yet shows as its kind's name and
  its text. How widgets look and behave is in [support/panels](../support/panels/src/lib.rs).
- **Above each panel** is the app's name as the distro has it, not as the app says. There it says
  too if something was left out, or if the app stopped; the log says why.
- **There are 8 panels.** One more app gets the panel of one that ended, or else none.
- **An app that is slow holds nobody up:** each view is worked on by itself, and the frames go on
  meanwhile. A view has at most 256 boxes in 3D, and 64 pictures of 4 million pixels in all, each a
  PNG of at most 1 MiB ([support/s4-conduit](../support/s4-conduit/src/lib.rs)).
- **Text** has the characters of Latin-1 and a few more signs. Any other shows as an empty box.
- **Black is clear** in the glasses, so the room shows wherever nothing is drawn.

### A world

The app with the grant `world` can have a world behind the panels. The shell makes the floor and the
sky, and the app says which things stand there: models in a format of ours
([support/models](../support/models/src/lib.rs)), which move by the clips in them. The things'
screens can show pictures, and one of them a small view with buttons, which is there only from near
by and while the world rests. The app can also bring its own ground, and take the user elsewhere in
its world ([world.rs](../support/s4-conduit/src/world.rs)).

The panels come first. If frames take the GPU too long, the world gives way: it loses fine detail,
then thing by thing what is seen least, and gets all back once there is room. What the user looks at
stays, and so do the floor and the sky ([watch.rs](../shell/src/watch.rs)). A world has limits too,
but the most that they let through is more than the A7Z's GPU can draw smoothly.

On the glasses there is a world only if their display can lay the panels over it by itself, as on
the A7Z with the driver that we build. Else the log says why there is none.

### Looking and pressing

The user looks at something by turning the head, and presses with the button of the glasses. A
keyboard works as well: its keys go to the panel ahead, Tab and the arrows move the focus, and Enter
presses.

- **Looking never presses.** It moves the focus to what the small ring rests on. Under an open dialog
  nothing can be pressed, and beside an open menu a press only closes it.
- **While the user types,** the keys stay with that field, wherever the head turns. If a key is
  lost, as when the field goes away meanwhile, the next ones go to no view until the user presses
  something or Escape. So the rest of a password can't end up in another app's field.
- **Without a keyboard** the shell shows keys of its own by the field, with words that complete the
  one typed, but not in a password. It learns nothing from what is typed, and never logs it.
- **A long page** has a pill to press at the edge that has more.

The rules are in [views.rs](../shell/src/views.rs) and [keys.rs](../support/panels/src/keys.rs).

### The menu

What is the system's is in a menu of the shell's own, whatever app is open or fails. Its sign is up
left, beside the panel ahead, and Meta+S opens it too. There the user joins a Wi-Fi network, sets
how loud it is, mutes the microphone, sees how the battery is, and restarts the device or switches
it off, which take a second press.

An app that may have a world can give the menu a place inside its own main menu. Then the sign isn't
at its usual place, but it is back if the app ends, doesn't answer for 2 s, or doesn't show the
menu's place.

An app can draw a page that looks the same. So while a password is typed in the menu nothing else
shows, and Meta+S tells: it closes the real menu, and opens the real one over a false one. With the
glasses' button alone there is no such test yet.

### Dictation

A text field that the user picks listens until they leave it or mute it. The words show as they are
spoken, and the app gets each sentence at a pause. Ctrl+Z takes the last one back. A field that the
app picks doesn't listen, nor does one for a password or a number.

Ctrl+Space listens in English and Ctrl+Shift+Space in Spanish. The key of the language that is being
heard mutes; the other one changes the language and goes on listening. Muting holds for all fields,
until the user has one listen again or the shell starts anew. The keys on the screen can mute,
change the language and take a sentence back too.

- **All is done on the device,** by the app `voice`, which alone has the microphone. Nothing that is
  said is logged, and no app is told that the user speaks: it gets only the text of its own field.
- **A marker shows over all else** for as long as the microphone may be open, until `voice` says
  that it is closed. Where the marker can't be seen, nothing listens.
- **If `voice` hangs,** the shell lets go of it, and the system kills it. It does so too if the
  shell ends.
- **Two cases can't be caught:** a `voice` that says that it closed the microphone but keeps it
  open, and one that is stuck in the kernel, which nothing can end.

### Speech

An app with the grant `say` can have a text said, in one of five voices, by the app `speaker`
([say.rs](../support/s4-conduit/src/say.rs)). It needs no press of the user's for that. A text is
said only while the app's panel is ahead, and is refused if it isn't within 10 s, which the app is
told. A press, a newer text, or a turn to another panel cuts it short. The microphone goes first:
while it is open every text is refused, and it opens only once all is silent.

The A7Z makes speech three times slower than it is heard. So on a device a text is said only if the
app has had its sound made ahead.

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

`qdboot` builds the image of a disk from two profiles: a board's (`boards/<name>.toml`), what the
hardware needs, and a distro's (`distros/<name>.toml`), which apps run. All that the system runs is in one
initrd, without a package manager or a command line. For apps that need them it has Alpine's musl and
libraries linked against that, such as Mesa's GPU driver.

| Partition | Holds |
|---|---|
| (before the first) | the board's bootloader |
| `boot` | the script that U-Boot runs, and on the A7Z U-Boot's settings |
| `state1`, `state2` | the two copies of the boot state |
| `slot-a`, `slot-b` | a kernel, its device tree and command line, and the initrd, each |
| `data` | what is kept: `/qdos` in the running system, a btrfs filesystem |
| `models` | the models of a distro that has some, such as those that hear and speak: `/models`, read-only |

The device never changes this table, and an update writes a slot and the boot state, never `boot` or
`models`. Those come new only with `qdboot write`, which writes an image to a card. It keeps `data`
if the card is laid out as the image is; any other card loses all it holds. A write that is cut
short leaves a card that doesn't start, but that the next try mends.

The image is 1 GiB, or 1.5 GiB with models. Of that `data` has some 430 MiB, also on a larger card.

A build takes exactly the packages and files that the profile and its lock file pin by size and
SHA-256. Only `qdboot lock` looks for newer ones, in a list whose signature it checks. The A7Z runs
DockSeed's build of the mainline kernel, Radxa's U-Boot, and some modules and a GPU driver that we
build ourselves. The firmware of its Wi-Fi chip comes without terms from its maker, which is to be
settled before an image goes public (#236). [qdboot/README.md](../qdboot/README.md) says how to
write a profile.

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

An image has two slots, A and B, each with a whole system. Two values say which one starts:
`slot`, the committed one, and `next`, the one to start next. They differ only while an update waits
for its trial: a start of a slot that is not committed yet. An update makes three writes:

| Step | Who | Write |
|---|---|---|
| arm | the system, once the other slot is written and checked | `next` = the other slot |
| consume | `boot.scr`, before it starts that slot | `next` = `slot` |
| commit | the system in the new slot, once healthy and its essential apps ready | `slot` = `next` = the running slot |

Each time it is armed, a slot gets one attempt: if it doesn't commit, the next boot is the old one's.
U-Boot tells the system that it is a trial by `qd.trial` on the kernel's command line. A normal boot
writes nothing.

The state is kept twice, with a counter that tells which copy is newer. Each write goes to the older
copy, so one that is cut short loses that change and no more. If the committed slot doesn't load,
U-Boot starts the other; if both copies are damaged, the state is lost, and it tries A, then B. The
slot that comes up then is committed once it is healthy. The format is in
[support/bootstate](../support/bootstate/src/lib.rs).

## Updates

An update is one file, a bundle: a signed manifest, which names the board and a version, and the
image of a slot ([support/bundle](../support/bundle/src/lib.rs)). `qdboot` makes it
([qdboot/README.md](../qdboot/README.md)), and `just stick` writes it to the start of a USB stick or
a card, over what was there. The system looks there on every disk but its own, as it appears.

- **What it takes:** a bundle for its board, signed with the key whose public half is in the image.
  Until the signature holds, it makes sense of nothing but a header of 10 bytes. Any signed version
  counts, also an older one. An image built without a key takes no updates.
- **How it is installed:** into the slot that isn't running. A bundle that comes during a trial is
  ignored, until its disk is plugged in again or the next boot. The bundle is read through and
  checked before anything is written, so a bad copy does no harm. The slot's first block goes last:
  without it U-Boot finds nothing to start in a slot that was cut short. What was written is read
  back, but from memory, so a bad card isn't noticed. Then the slot is armed, and the next boot
  tries it, whenever that is.
- **If a trial doesn't commit,** the old slot is back at the next boot, and the update is armed
  again, for three trials in all. Then it counts as failed and is skipped. A stick that is left in
  installs its bundle once.
- **What was done** is written down in `/qdos/update/record`: what each slot holds, what is under
  way, and what failed. The rules are in [record.rs](../system/src/hw/update/record.rs).
- **Keys:** `qdboot keygen` makes a pair. The one for development is `keys/dev.pub`, and
  `keys/dev.key`, which is not in git.

## Health and the watchdog

- **Healthy** is a system that is still ready 30 s after the disk was mounted, with the disk still
  writable. A trial commits once it is healthy and every essential app is ready. Nothing else
  counts: not the network, the MCU or an optional app. A boot with lost state waits for no app and
  has no time limit: nothing says any more which slot is good, and the next update mends a broken
  app.
- **A trial fails** if it hasn't committed 2 minutes after its start, or as soon as an essential app
  fails, or the list of apps can't be read. Then the machine restarts, with the old slot. In any
  other boot an app that fails is only started again.
- **When the system process ends,** the supervisor kills what is left, unmounts the disk, and shuts
  down or restarts, as was asked. If it failed, the end of its log is kept in `/qdos/log/failure`.
  The machine restarts then if it had run for 30 s or if it was a trial, and otherwise shuts down,
  so that a system that can't run doesn't start again and again.
- **The watchdog** resets the machine if the system process hangs for 10 s. After a kernel panic it
  restarts after 5 s. The watchdog also resets a machine that hangs as it restarts.
- **Not covered:** nothing guards a hang before the system process opens the watchdog, once the
  drivers are loaded, as the A7Z's U-Boot doesn't start the watchdog. A committed slot that hangs
  early is reset again and again. The A7Z doesn't tell the next boot that the watchdog reset it.
  With a display that it powers from J4 and a weak supply, the A7Z has reset under full load, and a
  trial is lost then. So its fast cores are held at 1404 MHz (#230). A supply of 5 V and 3 A on J16
  should help too, but wasn't tried.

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

Every Ethernet interface gets its address by DHCP, for as long as it is there, unless it has one
already, as in a container. If that fails, the system waits 32 s at most and tries again. When a
cable is pulled, its addresses go. With a cable and Wi-Fi both connected the cable goes first, and
Wi-Fi is there when it is pulled.

Every app is told when the network comes and goes. The name servers are in `/etc/resolv.conf`, for apps
with the grant `network` only. A program built with eyra can't look names up through Rust's standard
library, as that would run `getent`, which no image has.

**The clock** starts at the date of the commit that the image was built from, or at what the board's own
clock says, if that is later. Once there is a network the system asks `time.cloudflare.com`, and again
every day. The apps are told the first time, for what needs the right time, such as a certificate's
check. That may never come, so no app should wait for it for ever. An answer from before the image's
date is refused, but any later one is believed: who controls the network can set the clock ahead, and it
stays so, also through a restart, until an honest answer. The apps aren't told of later corrections,
which can go backwards.

### Wi-Fi

The system joins the networks whose password it has, and tries again whenever it is out of one. Only
networks with a password count, by WPA2 or WPA3: nothing would prove that an open one is ours. While
it knows none, no radio listens unless an app asks for a list.

**Choosing a network** is for the app with the grant `wifi`, the shell, so no other app sees a
password. The names around tell where the device is: only the app that asks gets the list, but an
app with the grant `network` can ask the kernel for them. The log never names a network. A password
is kept only once it has let us in ([qdos/src/wifi.rs](../qdos/src/wifi.rs)).

**Listening sends nothing,** so nobody learns that we are there, unless we know a hidden network (below).
Whether the A7Z's chip keeps to that isn't shown yet: its firmware can't be read.

**A network needs a long password.** Whoever records how we join by WPA2 can test passwords on that for
as long as they like.

**A hidden network** isn't found by listening. The user types its name and says that it is hidden. From
then on, until they forget it, and while we are in no network, the radio asks for it by name after each
look, about every half minute, wherever it hears a network that hides its own. That gives away more
than an open name does:

- Whoever is near such a network, or puts one up, reads the names of all the hidden networks that we know,
  and can follow the device by the radio's address, which is always the same.
- Who has a name can pretend to be that network. We don't join it, but our try by WPA2 gives them
  something to test passwords on, for as long as they like. Only one that we joined by
  WPA3 before is safe from this.
- Hiding protects nothing: whoever joins a network sends its name for all to read.

On the channels shared with radar the radio never asks, so a hidden network that is only there isn't
found. Until the radio's country is known, it asks on 12, 13 and those of 5 GHz only once it has
heard an access point there.

**WPA3** goes before WPA2 where a network has both. It gives nobody anything to test passwords on at
leisure: each try takes one with us or the access point. If it fails, WPA2 isn't tried at that
access point. But WPA2 is used, the first time, if the radio can't do WPA3, or if the access point
lacks what we need for it, such as the newer way to use the password: how long the older one takes
tells of the password. A network that has only WPA3, and lacks that, can't be joined.

**Once joined by WPA3, a network isn't joined by WPA2 any more,** as anyone could pretend to be it with
only WPA2: at no access point of its name, and also not by a radio that can't do WPA3. If it is heard
only so, the app that asks to join it is told. Somebody may be pretending to be it then, to have the
password typed again. Only forgetting the network lifts this, so forget it only if you know that its
access point was changed. If it can't be written down that WPA3 let us in, the network isn't protected
until the next time.

**What access points send** anyone in reach can make up, so the system process doesn't look at it. It
hands it to processes that have a socket to it and nothing else: one reads what was heard, and one stays
with the connection. That one knows the key made from the password of the network that is joined, but no
password ([wifi/src/lib.rs](../wifi/src/lib.rs)). An access point that repeats a frame can't have a key
installed twice (the KRACK attack).

How a network and its access points are chosen is in
[system/src/hw/wifi.rs](../system/src/hw/wifi.rs), how one is joined in
[join.rs](../system/src/hw/wifi/join.rs), and the two exchanges in
[support/sae](../support/sae/src/lib.rs) and [support/wpa2](../support/wpa2/src/lib.rs).

## The companion

A small microcontroller (the MCU) with a screen can stand beside the board: the LilyGO T4-S3, over
USB. So far the two only say hello to each other, and the system keeps the companion's firmware up
to date. The system runs without it, too.

- **The link:** each side says hello every second, and the companion's hello names its firmware. One
  that is silent for 3 s counts as gone. The frames are in
  [support/link](../support/link/src/lib.rs).
- **The companion process** has the serial port and a socket to the system process, and nothing
  else: no capabilities, no network, one process and 16 MiB of memory. If it says anything but its
  few small messages it is killed, and it is started again whenever it ends.
- **The companion's firmware** comes with the image. Once the running slot is committed, a companion
  with another firmware, or one that says nothing for 10 s, is flashed through its chip's ROM. That
  can't be erased, so it is the way back from a bad firmware, as long as that leaves the USB port
  alone. The system counts the tries, and hands the companion process only a file to read. The code
  that speaks to the ROM gives no way to burn one of the chip's fuses
  ([support/esprom](../support/esprom/src/lib.rs)).
- **If a firmware never comes up** in two flashes, the last good one is flashed again, twice at
  the most. Then the companion is left alone, with a warning. The system isn't rolled back for that.
  The file `/qdos/companion/manual` turns flashing off.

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
