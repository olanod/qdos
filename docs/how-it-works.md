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
| `power` | to shut down, restart and sleep, and to know how the battery is |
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
where that makes room, and the shades, only then the sharpness of pictures and views in it, as the
user may be reading there, and then thing by thing what is seen least, but not the lightest. It
gets all back once there is room, and what went while a panel was open as soon as that closes. While
a field is open to type in, pictures and views in it are not sharp. What the user looks at stays, and so do the
floor and the sky ([watch.rs](../shell/src/watch.rs)). A world has limits too, but the most that they
let through is more than the A7Z's GPU can draw smoothly.

On the glasses there is a world only if their display can lay the panels over it by itself, as on
the A7Z with the driver that we build. Else the log says why there is none.

### Looking and pressing

The user looks at something by turning the head, and presses with the button of the glasses. A
keyboard works as well: its keys go to the panel ahead, Tab and the arrows move the focus, and Enter
presses.

- **Looking never presses.** It moves the focus to what the small ring rests on. Under an open dialog
  nothing can be pressed, and beside an open menu a press only closes it.
- **In a window and on a phone** a mouse or a finger moves the focus too. What has it is framed only
  once a key moves it on from there, or while the user types in it.
- **While the user types,** the keys stay with that field, wherever the head turns. If a key is
  lost, as when the field or the picture goes away meanwhile, the next ones go to no view until the user presses
  something or Escape. So the rest of a password can't end up in another app's field.
- **Without a keyboard** the shell shows keys of its own by the field, with words that complete the
  one typed. A password, and the system's menu, have digits there instead. It learns nothing from what is typed, and
  never logs it.
- **The caret** goes to where the user presses in the field that they are typing in, between two dots of a
  password too, and a character on by the arrows. The press that opens a field puts it at the end. A text longer
  than its field stays where it is meanwhile. A tab on the field's border shows where it goes on, and a press anywhere
  along that edge has it glide on to there. A search's × and a number's − and + are there at its end. Undo brings back
  what the × cleared.
- **A word** is marked by two quick presses on it, or by a finger held on it, and so is all of a password. What is
  typed or said next takes its place, and Delete takes it out. A press elsewhere only puts the caret there. What is
  said for it is written with a capital or a full stop only if it had one, but a name that the shell knows keeps its
  own. Undo brings the word back.
- **On a phone** the app's bar gives way to Cut, Copy, Paste and Select all while a word is marked, and where a finger
  was held beside a text until the next press. A search that was cleared has Undo there. An app with no bar has them
  at its panel's edge. A password only takes what is pasted. What was copied is read only once the user presses Paste.
- **Shift** is for the next character. Pressed twice, it is for all letters until it is pressed again.
- **A long page** has a pill to press at the edge that has more. It glides on, and so does a list that the arrows
  take further.

The rules are in [views.rs](../shell/src/views.rs) and [keys.rs](../support/panels/src/keys.rs).

### The menu

What is the system's is in a menu of the shell's own, whatever app is open or fails. Its sign is up
left, beside the panel ahead, and Meta+S opens it too. There the user joins a Wi-Fi network, sets
how loud it is, mutes the microphone, sees how the battery is, puts the device to sleep, and restarts
it or switches it off, which take a second press.

An app that may have a world can give the menu a place inside its own main menu. Then the sign isn't
at its usual place, but it is back if the app ends, doesn't answer for 2 s, or doesn't show the
menu's place.

An app can draw a page that looks the same. So while a password is typed in the menu nothing else
shows, and Meta+S tells: it closes the real menu, and opens the real one over a false one. With the
glasses' button alone there is no such test yet ([#374](https://github.com/olanod/qdos/issues/374)).

### Dictation

A text field that the user picks listens until they leave it or mute it. The words show as they are
spoken, and the app gets each sentence at a pause. Ctrl+Z takes the last one back. A field that the
app picks doesn't listen, nor does one for a password or a number.

Ctrl+Space listens in English and Ctrl+Shift+Space in Spanish. While a field listens, or is about to,
Ctrl+Space mutes it in any language; Ctrl+Shift+Space mutes Spanish, and turns English into Spanish.
Muting holds for all fields, until the user has one listen again or the shell starts anew. The keys on
the screen can mute, change the language and take a sentence back too.

- **All is done on the device,** by the app `voice`, which alone has the microphone. Nothing that is
  said is logged, and no app is told that the user speaks: it gets only the text of its own field.
- **A marker shows over all else** for as long as the microphone may be open, until `voice` says
  that it is closed. Where the marker can't be seen, nothing listens. It is by the shell's own keys, and moves
  with them, while it is in sight there, or else above or below where the user looks.
- **If `voice` hangs,** the shell lets go of it, and the system kills it. It does so too if the
  shell ends.
- **The log** has a line each time the microphone opens and one each time it closes, with why and for how long it
  was open, but nothing of what was heard. If the shell ends, the system's line for that may stand for the last one.
- **Two cases can't be caught:** a `voice` that says that it closed the microphone but keeps it
  open, and one that is stuck in the kernel, which nothing can end.

### Speech

An app with the grant `say` can have a text said, in one of five voices, by the app `speaker`
([say.rs](../support/s4-conduit/src/say.rs)). It needs no press of the user's for that. A text is
said only while the app's panel is ahead and a picture shows, and is refused if it isn't within 10 s,
which the app is told. A press, a newer text, or a turn to another panel cuts it short. The microphone goes first:
while it is open every text is refused, and it opens only once all is silent.

The A7Z makes speech three times slower than it is heard. So on a device a text is said only if the
app has had its sound made ahead, by the device itself or by `just renders` for the image to bring. An app's
`sounds = "<folder>"` in the distro names the folder of those. They lie in the initrd, and so in memory for as
long as the device runs: 48 kB for each second.

The log says as a text begins, or why it isn't said or kept, for each app the newest of these at most every 5 s;
and how long each sound took to make, with what speaks loaded for it if it wasn't in memory. Never the text.

### The sounds for on and off

Two notes say that the device begins or ends, made by `speaker` ([signs.rs](../speaker/src/signs.rs)). They rise as
the first glasses come after a start or a sleep, and fall before a sleep, and before a restart or a switch-off
that the menu asks for, which wait for it 1.3 s at most. Nothing sounds as the battery is empty or something fails.

- The rising one waits up to 3 s for the glasses' speakers. Later it is left out, so as not to meet a greeting.
- What plays on glasses in the first 1.5 s after their speakers came isn't heard, so whatever comes first there,
  this sound or a text, begins with silence for the rest of that time.
- One cuts what is said, and no text begins until it is over. The microphone goes first: while it is open none of
  the two plays, but for the falling one it closes.
- They are as loud as the user set the sound, and silent if it is muted.

### The glasses

The shell knows the XREAL Air 2 Pro. On any other display it shows a picture that doesn't turn with
the head.

- **Turning** the head is followed, moving it isn't. What is ahead drifts slowly to a side, as the
  sensor can't tell where north is.
- **The button** is the brightness rocker, once a long press on its lower side has switched it to
  volume. Down presses what the small ring is on, and up makes ahead where the head faces now. The
  long press that leaves volume may press something first.
- **In stereo** each eye has a picture of its own, 1920x1080 at 60 Hz. The A7Z needs our build of
  the display's driver for that, which its board profile names. If the glasses change to another
  mode, the shell sets theirs back, three times at most, and sets the display up afresh, so the picture is
  gone for some seconds. All else goes on meanwhile. Each time stereo begins it stays dark for 1.5 s more: every other time these
  glasses show it broken at first, until our driver has seen that and started its stream again.
- **Taken off,** the glasses turn their picture off. Then the shell rests: only the background stays, with nothing
  drawn anew, the microphone closes, and the field and the menu that were open are left.
  Once the picture is on again all is where it was, but a field listens only once it is picked anew. If only the
  background shows, take the glasses off and put them on again. Apps go on meanwhile, but none can have anything said.
  A monitor that shows in place of the glasses is drawn on. If the shell starts anew while the glasses are off, it
  doesn't know that: it draws and listens until they say so the next time.
- **After a deep sleep** the kernel resets the glasses' USB device, as it may when their port fails too. The
  system then hands them to the shell anew. The view goes on from where the head was, or, if that was more than 3 s
  ago, ahead is where the head faces then. The shell draws at once, even if the glasses were off before.

How the glasses are read is in [support/glasses](../support/glasses/src/lib.rs), and how a display is
found and set up in [shell/src/main.rs](../shell/src/main.rs).

### In a window

`just window` shows an app's view in a window of a desktop, drawn as in the glasses. Apps can use
the library behind it ([window](../window/src/lib.rs)) on a desktop or an Android phone. It differs
in this:

- **The pointer stands for the look,** its button for the press, and the wheel scrolls. A drag
  beside the panels turns them. On a phone a finger does all that, and a field brings the phone's
  own keyboard.
- **The apps aren't confined:** they run as the user, and may do what the user may. So one can also
  open the microphone by itself, and no marker shows. On a phone an app is a part of the program,
  and nothing keeps it from the others.
- **What is typed on a phone** goes through its keyboard, which is another program. It is asked to
  learn nothing from it, and is told which field is for a password.
- **Files:** the user chooses one that an app asks for in the desktop's own dialog. An app can ask
  only while its view is ahead, in a window in front.
- **Closing** the window asks an app first if that has something unsaved.
- **The shell's own menu is missing,** as the desktop has all that. Dictation and speech work by the
  desktop's microphone and speakers, once `just hears` and `just says` have fetched the models.
- **On a phone** there is no dictation, no speech and no choosing of a file yet.
- **Not there yet:** text that is composed, as for Chinese; selecting text or moving a slider by a
  drag; and a title bar on a desktop that leaves it to the window, as GNOME.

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
if that begins where the image has it and all else is as in the image; any other card loses all it
holds. A write that is cut short leaves a card that doesn't start, but that the next try mends.

The image is 1 GiB, or 1.5 GiB with models, and `data` has some 430 MiB of it. On a larger card
`qdboot write` gives `data` all but the end, which is for `models`: 2 GiB, or 512 MiB on a card of less
than 8 GB. So they can grow later. An image that another tool copies to a card stays small. If the
partition of `data` is larger than its filesystem, that takes all of it at the next start.

A build takes exactly the packages and files that the profile and its lock file pin by size and
SHA-256. Only `qdboot lock` looks for newer ones, in a list whose signature it checks. The A7Z runs
DockSeed's build of the mainline kernel, Radxa's U-Boot, and some modules and a GPU driver that we
build ourselves. The firmware of its Wi-Fi chip comes without terms from its maker, which is to be
settled before an image goes public (#236). [qdboot/README.md](../qdboot/README.md) says how to
write a profile.

## Boot

From power to the picture there are four steps, here on the A7Z:

1. **Radxa's boot chain:** Allwinner's first stage, which trains DRAM, then U-Boot's
   SPL, TF-A and U-Boot. U-Boot loads `uboot.env`, which is its built-in environment
   with `bootdelay=0` and no `preboot` (so no countdown and no USB scan), and with the
   initrd's address above a word that TF-A changes later, and runs `boot.scr` from
   partition 1.
2. **`boot.scr`** (`qdboot/src/image/boot.cmd`) reads both state copies and picks a
   slot (next section). It loads the slot's `cmdline`, `dtb`, `Image` and `initrd`. On the A7Z it
   first sets the card's clock to what U-Boot means it to have: 50 MHz if the card has high speed, else 25.
   Not every card can be read like that, so if the slot fails, it is tried once more at U-Boot's own clock.
   To have less to read from the card, which is slow, the initrd is compressed, its kernel modules
   come without debug information, and on the A7Z the kernel is compressed too. If a slot doesn't
   load, the script tries the other, and if neither does, it resets.
3. **The kernel** unpacks the initrd into memory and starts `/init` from it.
4. **The system process** loads the drivers that the image names and then turns module loading off. It
   opens the watchdog, starts its services and the apps, and mounts the `data` partition of the disk it
   started from at `/qdos`, and `models` at `/models`. The shell shows the image's logo first, if its
   distro names one. Once the glasses have changed to their stereo mode it sets the display up afresh for
   that and shows the rest. On another display the rest comes after 3 s, as glasses would be known by then.

**Where the time goes:** about 31.9 s from the start of the first stage to the stereo picture, on an A7Z
with a newly written card: two restarts in December 2026, and since then the 1.5 s that the
picture stays dark. The parts are rounded.

| Until | Takes |
|---|---|
| the first stage, most of it to find and train the memory, hands over to U-Boot | 16.8 s, or 3.8 s with `memory_gib` ([a7z.toml](../boards/a7z.toml)) |
| U-Boot has read the slot from the card and starts the kernel | 6.6 s |
| the system has its drivers and starts the apps | 1.0 s |
| the shell shows its first picture | 1.6 s |
| the picture is in stereo | 5.9 s |

- **The kernel's command line** is the slot's text, then what the script adds, among others which slot it
  is, whether it is a trial, and which disk to mount. Where both name something the script's counts. That
  guards against a slot's mistake only, as its text can still hide what follows, with an open quote say.
- **If `data` doesn't mount,** as on a disk that fails, the system tries four times, 2, 4 and 6 s
  apart, and then goes on without `/qdos`, with a warning in its log. Without `models` it goes on too, and
  dictation says that it isn't set up.
- **In development,** `just run` and `just smoke` start the kernel directly, without U-Boot and a slot, so
  there is nothing to commit.

The rules are in [boot.cmd](../qdboot/src/image/boot.cmd) and [hw.rs](../system/src/hw.rs), and what the
A7Z needs, with the reasons, in [a7z.toml](../boards/a7z.toml).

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
- **The fan** of Radxa's heatsink 6530B, on J6, starts at half speed as the CPU reaches 65 °C, and
  runs until that is some 60 °C again. From 75 °C it runs at full speed, until some 65 °C. The
  magnets of a PiSugar right below it stop it: it isn't broken then, but nothing cools.

## The battery

A board can run on a PiSugar 3; its device tree says where that is (`pisugar,pisugar3`). On the A7Z
it is the header's I2C bus. The system only reads it, and writes no setting to it.

- **The apps with the grant `power` are told** that it is on the charger, or about how much of its time is
  left, in steps of ten percent, and whether that is low. The first word comes after a minute, as single
  readings can't be relied on, and that it is low or on the charger within one.
- **What is left is an estimate** by the voltage of up to the last 4 minutes, and goes by one run of one
  battery. The PiSugar's own percentage is of no use, as it falls much faster at the end.
- **When it is low** the menu's sign has a small battery.
- **When it is nearly empty,** at 3450 mV, a warning stands beside that, and the sign shows over any app;
  in words only the open menu says so. Half a minute later the system stops as for a shutdown, unless a
  charger came or the voltage is above 3500 mV again. So nothing should be cut off as it is written, but
  how long the battery lasts from there under load wasn't tried.
- **To start the device again** the user switches the PiSugar off and on, as its output stays on.

If it doesn't answer four times in a row, the system takes it that there is no battery, and asks again
once a minute. One whose output is off doesn't feed the board, and counts as none too. The kernel writes
each error of the bus to the console.

The rules are in [pisugar](../support/pisugar/src/lib.rs) and
[battery.rs](../system/src/hw/battery.rs).

## Sleep

An app with the grant `power` can put the board to sleep; plugging the glasses in wakes it. The board
needs a kernel with a deep sleep, and a USB-C port that can stop feeding the glasses and still notice
their plug, such as the A7Z's J4.

- **On the way down** the apps are told, and let go of the display. After 1.5 s, in which the glasses can
  still play a sound, their 5 V are cut, which takes them from the apps as if unplugged, and then the
  apps stand still. If one keeps the display, or the GPU isn't off within a second, or any other step
  fails, all is undone and the board stays awake; the log says why.
- **It is refused** while an update is written or the companion's firmware flashed, before a trial has
  committed, and on a board that can't sleep. No app starts in a sleep: one that ended does after it.
- **It wakes as the plug is pulled,** and as it is put in. The glasses have power again then. If no plug
  comes within 10 s, the board goes back to sleep. Glasses that stay plugged in have no power, so
  putting them on does nothing.
- **A loose plug** looks like one that was pulled and put back, and wakes the board for good.
- **Every 15 minutes** it wakes for some 5 s to look at the battery, with the glasses and the apps left
  as they are. If the battery is nearly empty, the board stays awake and stops as it does otherwise. A
  plug that came just as it fell asleep, which can be missed, is found then at the latest. One that
  was pulled and put back in that moment isn't: the glasses stay dark until it is pulled once more.
- **Once it slept, it goes on trying** every 5 s if anything fails, as it may lie in a pocket.
- **After a sleep** Wi-Fi joins its network anew, but not while the board only waits for the plug or looks
  at the battery.

The rules are in [sleep.rs](../system/src/hw/sleep.rs), and the port's in
[port.rs](../system/src/hw/port.rs).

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
whenever a network is joined, as after a sleep, and every day. The apps are told the first time, for what
needs the right time, such as a certificate's check. That may never come, so no app should wait for it
for ever. An answer from before the image's date is refused, but any later one is believed: who controls
the network can set the clock ahead, and it stays so, also through a restart, until an honest answer. The
apps aren't told of later corrections, which can go backwards.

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
access point was changed. That WPA3 let us in is written down before the system says that it has joined.
If it can't be written down, the log tells, and the network isn't protected until the next time.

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
  SysRq and user namespaces are off; the A7Z's development profile turns SysRq back on for `just sysrq`.
