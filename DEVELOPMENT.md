# qdos Journal - Entry 2: First Signs of Life

## Progress So Far

It's been about two months since Entry 1 and qdos is starting to take shape. The system boots, detects hardware, and loads kernel modules. There's real code running as PID1. Here's what happened.

## Research: Rust-Only Userspace Realities

I've spent a good amount of time researching how different Linux subsystems work and what it would actually take to have a Rust-only userspace. The good news is it's very doable for most things. The one area where I might need to compromise is accelerated graphics—if I want GPU drivers, Mesa is the practical path forward, and Mesa is a massive C/C++ codebase. It's a pragmatic trade-off I'm willing to make rather than pretending I can rewrite GPU drivers from scratch.

## qdboot: The Installer TUI

I built `qdboot`, a TUI installer using **ratatui**. It handles downloading and caching Alpine APK packages, building CPIO archives for the initrd, and configuring the boot setup. It was a surprisingly refreshing experience to write "normal Rust"—simple blocking code using std APIs, straightforward widgets with `tui-widget-list` and `strum` for typed options. I'm usually deep in async, no_std, or blockchain code, so writing a regular TUI app felt like a mini vacation.

## The Actor System: kameo

For the main system process I knew I wanted an actor model. After looking around I picked **kameo**—it seemed mature and maintained enough with a nice design that plays well with tokio. The system is structured as actors communicating through messages, with a `MessageBus` for event broadcasting between them. So far it has a `System` actor orchestrating a lifecycle (`Init → Ui → Stop`) and a `Devices` actor managing hardware.

## PID1 and Process Architecture

The system now boots as PID1 for real. On start it forks: the parent stays as PID1 handling signals (`SIGCHLD`, `SIGINT`, `SIGTERM`) and reaping child processes, while the child becomes the main system process running the tokio runtime and the actor system. If the system process dies, PID1 catches it and powers off cleanly. Using **eyra** as a Rust-native libc replacement and **rustix** for direct syscalls keeps the C dependency count at zero (for now).

## Hardware Detection at Boot

At boot there's now a hardware detection phase. The `Devices` actor mounts `/dev`, `/proc`, `/sys`, scans `/sys/bus/*/devices` for device entries, reads their `modalias` strings, and cross-references them against a `ModulesDb` that parses the kernel's `modules.alias` file. It resolves transitive dependencies and loads modules in the correct order. There's also a uevent socket listener for hot-plug events after the initial scan.

## Next Steps

1. **Simple TUI on terminal connect**: When detecting a connection via SSH or another terminal, present a basic TUI for system interaction.
2. **Wayland hello world**: Get a first compositor surface on screen—baby steps toward the 3D workspace from Entry 1.
3. **Aipes and the aiper-space crate**: qdos has been an OS built for agents from the start, so naturally the groups of useful and rather dumb agents in containerized spaces needed a name—**"aipes"** (virtual apes). And like any good Planet of the Apes plot, the key is keeping them in their cages. Each aipe group will run in an isolated VM with a tightly limited environment, because the moment these virtual apes get smarter than us *and* have too much freedom... well, we've all seen how that movie ends. The next concrete milestone is prototyping an `aiper-space` crate and integrating it as a service/actor in the system process—cage bars included.

The system is still tiny and minimal but it's *real*—it boots on (virtual) hardware, detects devices, and manages its own lifecycle. The foundation is solid enough to start building upward.

---

# qdos Journal - Entry 1: Building Computing for Myself

## The Core Vision

qdos (pronounced "kudos") is my personal experiment in rethinking computing from first principles. It's a Linux-kernel-based system that questions nearly everything else we've inherited about how computers work. This isn't a distro for distribution—it's a focused playground for my specific likes and use cases(reading, coding, chatting, media), but more importantly to dream about what could computer-human interaction look like in the future.

## Technical Architecture

**Rust-Only Userspace**: Everything above the kernel is Rust. No legacy C dependencies, clean slate(unless totally impractical).

**Initrd as Root**: The entire root filesystem lives in the initrd. Boot is the system—no mounting, no traditional filesystem hierarchy. This enables the speed and simplicity I'm after.

**Monolithic PID1**: A single system process manages everything—init, hardware setup, IPC, early boot system compositor, storage(SQL database), etc. It's a deliberate monolith forgetting Unix philosophy is a thing.

**Database, Not Filesystem**: Applications and I don't interact with a traditional filesystem. All user data lives in an encrypted embedded SQL database managed by the system process. You query data, not open files.

**P2P Networking**: Built right into the system process there is a P2P networking stack, applications(agents) use the IPC system to talk with each other locally but use the P2P network to reach external peers. Even containerized "legacy apps"(regular desktop applications) would have their traffic routed over the p2p network using virtual network interfaces.

## The Agent Model

Instead of logging in traditionally, I interact through **agents** (still workshopping names—buddies? pals? companions?). These aren't applications in the conventional sense; they're autonomous, capability-based entities.

**MicroVM Architecture**: Each agent runs isolated in its own Hyperlight microVM. Hundreds can coexist, organized into "spaces" by domain or purpose—writing, coding, research, etc.

**VOS - Lightweight Async OS**: Inside each microVM runs VOS, built with Embassy. It hosts WASM+WASI applications (called "tasks") following a cooperative multitasking model enabled by the async runtime.

**Sense-Plan-Act Loop**: Agents run continuously: sensing context, planning actions, executing. They're stateful, each task gets its own database instance, and they expose a commands/queries/events API for inter-agent communication.

**Capability-Based Permissions**: Agents must explicitly request permission for anything they do. No ambient authority, no implicit access. If an agent needs to read data, access network, or interact with another space, it asks first.

## The 3D Interface

**Custom Wayland Compositor**: A 3D workspace where I interact with the currently selected agent and space. Queries and commands manifest as specialized widgets and visualizations floating in three-dimensional space.

**Keyboard and Voice First**: Minimal mouse usage. Navigation via keyboard shortcuts or voice commands. This pairs perfectly with my travel setup—a mini PC and AR glasses instead of a traditional monitor.

**Mobile Future**: The ultimate goal is making it light and fast enough to run from a phone. Phone + glasses + agents = complete portable workspace. Everything I need to work in my pocket.

## Privacy & Security First

**Data Stays Local**: User data never leaves the device. Period. This is non-negotiable.

**Zero-Knowledge**: When I need to prove facts to others it should be without revealing data if possible(with ZK technology). Share the minimum necessary, prove what's needed, reveal nothing more.

**Encrypted P2P**: When information does need to leave the machine it would be encrypted on transport(traveling over the p2p network stack) and at rest to communicate with trusted parties only. I like the idea of embedding a matrix-like protocol into spaces so information can be shared privately in a group thanks to Megolm group ratchet's forward secrecy.

**Agent ≠ AI**: These are agents in the software sense, not necessarily AI. They don't require LLMs. They might use simple, fast models for basic NLP tasks where needed, but the focus is on capability-based automation, not artificial intelligence hype.

## Rethinking the Internet

**No World Wide Web and Browsers**: I'm intentionally excluding traditional web browsers. The modern web has become bloated, centarlized and surveillance-heavy. I'm opting out, maybe the agents can use a headless browser to surf on my behalf and help with the transition?

**S6: Space Spanning Super Synced Sharing Spaces**: Let's imagine new ways to leverage the internet, imagine specialized, sovereign communities where agents join to exchange information and collaborate. Spaces span across machines, forming truly decentralized, peer-to-peer networks. The internet as interconnected soverign communities rather than centralized services.

## Closing thought and next Steps

This is computing designed for 2025, not 1975. It's about speed, privacy, thoughtful interaction, and breaking free from inherited assumptions that no longer serve us.

Not your average Linux distro. The system will be fast because it's minimal(and it's built with Rust ;P). Security and privacy won't be an afterthought but baked into its core. Using it should be a UX delight. Although it will be just me plus some agents for a while, I want it to be an engine for modern real-time collaboration that will attract curious enthusiasts to form their own communities/spaces.

Up next:

1. Build an initial basic version of the monolithic system process that starts an early wayland system compositor.
2. Figure out basic hardware and core services setup up to the "login"(e.g. unlocking encrypted user database).
3. Get Hyperlight microVMs running with VOS
4. Design the 3D Wayland compositor
5. Create the first agent prototype
6. IPC and P2P networking

qdos will be my space to experiment freely with ideas, hopefully it becomes something, like many project ideas it might get abandoned, but I've got a better feeling about this one... Let's see where thoughtful constraints and unconventional choices lead.
