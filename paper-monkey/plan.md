# AipeOS — Desktop UI Implementation Plan
### Version 1.0 · Desktop First · Keyboard Native

---

## 1. Vision & Design Philosophy

AipeOS is an agent-native operating system where "aipes" — specialized, task-focused agents — live inside spatial zones and are orchestrated by the user or by other aipes. The UI is the primary environment through which a human supervises, directs, and organizes potentially hundreds of running agents.

**Core design principles:**

- **Keyboard-native first.** Every action reachable without a mouse. The keyboard is not an alternative input — it is the primary input.
- **Voice as a parallel channel.** Voice does not replace keyboard; it runs alongside it. Both can be used simultaneously.
- **No hover-dependent UI.** Because there is no mouse, no information or affordance may be gated behind hover states. All state is communicated through the element itself.
- **Spatial and tactile.** The metaphor is papercraft — zones and aipes feel like physical objects on a desk: layered, weighted, foldable. Depth is suggested through shadow and slight perspective, not heavy 3D geometry.
- **Focus is the cursor.** A clearly highlighted focus state replaces the mouse cursor throughout. The user always knows exactly what is selected.
- **Speed over animation.** Transitions exist to communicate spatial relationships, not to delight through duration. All transitions complete in under 150ms unless they are structural (zone expand/collapse: ≤250ms).

---

## 2. Visual Language

### 2.1 The Papercraft Metaphor

Every surface in AipeOS should feel like it is made of card stock or thick paper. This is achieved through:

- **Layered depth**: Elements cast soft, warm-gray shadows on surfaces behind them. Shadow offset and blur radius increase with logical elevation (canvas < zone < cell < panel < command bar).
- **Paper texture**: A subtle noise grain overlay on zone backgrounds and panel surfaces. Low opacity (4–8%), visible but not distracting.
- **Fold lines**: Zone borders, section dividers, and connection lines between aipes are styled as crease or perforation marks — thin, slightly irregular, not perfectly geometric.
- **Slight tilt**: Zones are rendered with a 1.5–2.5° clockwise or counterclockwise rotation, varied per zone. This makes the canvas feel like items placed on a desk rather than items in a database. Rotation is persistent per zone and user-adjustable.
- **Color as card stock**: Each zone has a user-assigned tint, applied as if the zone panel were printed on that color of card. Tints are muted and desaturated (cream, warm gray, dusty blue, sage, etc.).

### 2.2 Geometry

The hexagon is the fundamental unit of the entire visual system.

- The OS logo is a hexagon.
- Zones are hexagonal clusters of variable size.
- Individual aipe cells are hexagons.
- Menus, when radial, are arranged on hexagonal petal geometry.
- The canvas grid is a hexagonal tiling (offset rows).

Hexagons are **flat-top orientation** (point left and right, flat edge top and bottom). This makes them feel more stable and desk-like than pointy-top hexagons.

### 2.3 Color System

| Token | Purpose | Example value |
|---|---|---|
| `canvas-bg` | Main workspace background | Warm off-white `#F5F1EC` |
| `canvas-grain` | Noise texture overlay | Black at 5% opacity |
| `zone-tint-[n]` | Per-zone background color | 8 preset muted tints, user-selectable |
| `focus-ring` | Active focus indicator | Deep amber `#C87C2A` |
| `shadow-warm` | All box shadows | `rgba(60, 40, 20, 0.15)` |
| `text-primary` | Default text | Near-black `#1A1714` |
| `text-secondary` | Labels, metadata | Warm gray `#6B6560` |
| `aipe-idle` | Idle status ring | Muted sage `#8A9E8B` |
| `aipe-active` | Working status ring | Amber `#C87C2A` |
| `aipe-waiting` | Blocked/waiting ring | Dusty blue `#7A9BB5` |
| `aipe-error` | Error status ring | Muted red `#B55A4A` |
| `wire-color` | Aipe connection lines | Mid-gray `#9B948E` |

### 2.4 Typography

- **Zone names / UI headings**: A geometric slab or slightly condensed display typeface. Something with weight and character — not a system font. Examples: Zilla Slab, Bitter, or a custom geometric slab. Used at 13–16px, bold.
- **Aipe names / labels**: Same family, regular weight, 11–13px.
- **Command bar input**: Monospace, warm and legible. JetBrains Mono or Berkeley Mono. 14px.
- **Aipe output / chat**: A humanist sans with good screen rendering. Atkinson Hyperlegible or similar. 13px, generous line-height (1.6).
- **Status metadata**: Small caps or reduced size of the label font, `text-secondary`.

---

## 3. Layout: The Canvas

### 3.1 Canvas Structure

The canvas is the primary workspace. It fills the entire window. There are no persistent sidebars, toolbars, or docks in the default state — these appear only when invoked.

```
┌─────────────────────────────────────────────────────────────┐
│                                                             │
│   [Zone A]      [Zone B]           [Zone C]                 │
│                                                             │
│         [Zone D]       [Zone E]                             │
│                                                             │
│                    [Zone F]                                 │
│                                                             │
│                                                  [mic]  [?] │
└─────────────────────────────────────────────────────────────┘
```

- Zones float freely on the canvas, snapping to a hex grid when placed or moved.
- The canvas is infinite and pannable (arrow keys or `WASD` when not in a zone).
- Two persistent ambient elements exist in fixed corners: the **voice indicator** (bottom right) and the **help hint** (`?`, bottom right beside voice). Both are small, unobtrusive glyphs.

### 3.2 Zone Anatomy

A zone is a hex-shaped cluster panel. Its visual structure:

```
         ╱‾‾‾‾‾‾‾‾‾‾‾‾‾‾╲
        ╱  [Zone Name]   ╲
       │  ┌────┐  ┌────┐  │
       │  │ 🦍 │  │ 🦍 │  │
       │  └────┘  └────┘  │
       │     ┌────┐        │
       │     │ 🦍 │        │
       │     └────┘        │
        ╲                 ╱
         ╲_______________╱
```

- Zone name appears at the top interior, in the zone's tint color (slightly darker than background).
- Aipe cells are arranged in a nested hex grid inside the zone.
- The zone border is a slightly thick fold-line stroke in the zone's tint color, darkened.
- A small **zone badge** in the top-right corner of the zone hex shows aggregate status (count of active, count of errors).
- Zones with a single aipe collapse to a size barely larger than the aipe cell itself.

### 3.3 Zone States

| State | Visual |
|---|---|
| **Default** | Normal render, slight shadow |
| **Focused** | Amber focus ring around zone border, shadow slightly lifted |
| **Expanded** | Zone fills most of the canvas; other zones shrink to tab thumbnails at canvas edges |
| **Minimized** | Zone collapses to a single flat hex tab with name and badge |
| **Busy** | Subtle animated texture inside zone (slow-moving dot pattern, like ants) |
| **Error** | One corner of the zone hex is visually dog-eared (folded corner) in error red |

### 3.4 The Minimap

Invoked with `M` or always-visible as a small thumbnail (user preference). Located bottom-left. Shows all zones as simplified hex outlines on the canvas at reduced scale. Clicking (or focusing + Enter) any zone in the minimap jumps focus there. The visible viewport is shown as a rectangle overlay on the minimap.

---

## 4. Aipe Cells

Each individual aipe occupies a hex cell inside its zone.

### 4.1 Cell Anatomy

```
      ╱‾‾‾‾‾‾‾‾╲
     ╱  [glyph]  ╲
    │             │   ← status ring (border color)
    │   [name]    │
     ╲           ╱
      ╲__________╱
         [badge]       ← queue depth indicator below cell
```

- **Status ring**: The cell border color reflects the aipe's current state (idle / active / waiting / error).
- **Role glyph**: A single icon or 2-letter code representing the aipe's specialty (e.g., `SR` for Search/Retrieval, `WR` for Writer, `OR` for Orchestrator). Displayed large in the cell center.
- **Name**: Short aipe name below the glyph, inside the cell.
- **Activity pulse**: When active, the status ring pulses with a slow breathe animation (opacity oscillates, not scale — to avoid layout shift).
- **Queue badge**: A small number badge below the cell showing how many tasks are queued. Absent when queue is empty.
- **Orchestrator indicator**: Orchestrator aipes have a subtle crown or layered-hex mark in the top corner of their cell.

### 4.2 Cell States

| State | Visual expression |
|---|---|
| **Idle** | Sage green ring, static |
| **Active** | Amber ring, slow pulse |
| **Waiting** | Dusty blue ring, static |
| **Error** | Red ring, dog-eared top corner of cell |
| **Focused** | Amber outer ring added (the focus ring) + cell appears slightly lifted (larger shadow) |
| **Selected for wiring** | Dashed amber border + small wire-end dot at hex corner |

---

## 5. Keyboard Navigation System

### 5.1 Navigation Hierarchy

The keyboard navigation model has four distinct levels. The user moves between levels with intuitive drill-in / drill-out keys.

```
Level 0: Canvas
   └── Level 1: Zone (focus on a zone)
         └── Level 2: Cell (focus on an aipe cell within a zone)
               └── Level 3: Panel (aipe detail panel is open and active)
```

- **Drill in**: `Enter` at any level moves one level deeper.
- **Drill out / back**: `Escape` at any level moves one level up.
- **Jump to canvas**: `Escape Escape` (double tap) from any depth returns to Level 0.

### 5.2 Level 0 — Canvas Navigation

| Key | Action |
|---|---|
| `Arrow keys` / `WASD` | Pan the canvas |
| `Tab` | Cycle focus to next zone (nearest right / below) |
| `Shift+Tab` | Cycle focus to previous zone |
| `1` – `9` | Jump focus to zones 1–9 (zones numbered by creation order, shown in zone badge when at Level 0) |
| `Space` or `/` | Open command bar |
| `M` | Toggle minimap |
| `?` | Toggle shortcut overlay |
| `Enter` | Enter focused zone (go to Level 1) |
| `N` | Create new zone (opens name prompt in command bar) |

### 5.3 Level 1 — Zone Navigation

| Key | Action |
|---|---|
| `Arrow keys` / `HJKL` | Move focus between aipe cells within the zone |
| `Enter` | Open focused aipe (go to Level 2 / 3) |
| `Space` or `/` | Open command bar (zone context pre-filled) |
| `A` | Add aipe to this zone (opens aipe picker in command bar) |
| `R` | Rename zone |
| `C` | Change zone color (cycles through palette) |
| `Z` | Expand zone to full canvas |
| `X` | Delete zone (requires confirmation via command bar) |
| `Escape` | Return to Level 0 |

### 5.4 Level 2 — Cell Navigation (Aipe Focused)

| Key | Action |
|---|---|
| `Enter` | Open aipe panel (go to Level 3) |
| `Arrow keys` | Move focus to adjacent aipe cell |
| `Space` or `/` | Open command bar (aipe context pre-filled) |
| `O` | Start wire mode (connect this aipe to another) |
| `E` | Edit aipe configuration |
| `P` | Pause / resume aipe |
| `K` | Kill aipe (with confirmation) |
| `M` | Move aipe to different zone (opens zone picker in command bar) |
| `Escape` | Return to Level 1 |

### 5.5 Level 3 — Panel Navigation (Aipe Panel Open)

| Key | Action |
|---|---|
| `Tab` | Move focus between panel sections (chat input / output / config) |
| `Enter` | Submit message (when chat input is focused) |
| `Shift+Enter` | New line in chat input |
| `Up arrow` | Scroll output upward |
| `Down arrow` | Scroll output downward |
| `Ctrl+L` | Clear chat input |
| `Escape` | Close panel, return to Level 2 |

### 5.6 Wire Mode

Wire mode is a distinct modal interaction state, entered with `O` from Level 2.

1. Press `O` on source aipe — cell gets dashed border, system enters wire mode.
2. Canvas shows a dim overlay; only aipe cells remain fully opaque.
3. Arrow keys move focus to any aipe cell across any zone.
4. A live wire line draws from the source aipe to the currently focused target.
5. `Enter` — confirm the connection.
6. `Escape` — cancel wire mode.
7. If a wire already exists between source and target, `Enter` instead offers to remove it.

---

## 6. The Command Bar

The command bar is the most important UI element. It is the universal entry point for all actions and communication.

### 6.1 Invocation

- `Space` or `/` from any navigation level.
- Instantly appears as an overlay panel.
- Previous navigation context is preserved (closing the bar returns exactly where the user was).

### 6.2 Visual Design

The command bar appears centered horizontally, positioned in the upper third of the canvas (not at the very top, to feel less like a browser bar). It is:

- A wide, rounded-corner panel (papercraft elevation — the highest shadow level in the system).
- A monospace input field at the top.
- A results/suggestions list below, showing 5–8 items.
- A contextual hint line at the bottom of the panel showing the current navigation context: `> Zone: Research > Aipe: Scraper`.

```
┌───────────────────────────────────────────────────────┐
│  /  ░ connect scraper to summarizer_________________  │  ← input
├───────────────────────────────────────────────────────┤
│  ⬡  Connect "Scraper" → "Summarizer"          ↵      │  ← top suggestion
│  ⬡  Connect "Scraper" → "Publisher"                  │
│  ⬡  Show all connections from "Scraper"               │
│  +  New aipe named "Scraper"                          │
├───────────────────────────────────────────────────────┤
│  Context: Zone: Research › Aipe: Scraper              │  ← context hint
└───────────────────────────────────────────────────────┘
```

### 6.3 Command Bar Modes

The bar is context-sensitive. The prefix character signals intent but the bar also infers from natural language.

| Prefix / pattern | Mode | Example |
|---|---|---|
| `@name` | Address a specific aipe | `@scraper pause` |
| `@zone` | Address an entire zone | `@research summarize findings` |
| `new zone [name]` | Create zone | `new zone marketing` |
| `add [type] to [zone]` | Add aipe | `add writer to marketing` |
| `connect [a] to [b]` | Wire aipes | `connect scraper to summarizer` |
| `move [aipe] to [zone]` | Relocate aipe | `move writer to output` |
| `show errors` | Filter view | `show errors` |
| `show active` | Filter view | `show active` |
| Free text (no prefix) | OS-level command or message to focused context | `summarize everything that happened today` |

### 6.4 Command Bar Navigation

| Key | Action |
|---|---|
| `Arrow down` / `Tab` | Move to next suggestion |
| `Arrow up` / `Shift+Tab` | Move to previous suggestion |
| `Enter` | Execute selected suggestion |
| `Escape` | Close command bar, return to previous context |
| `Ctrl+K` | Clear input |

### 6.5 Suggestions

Suggestions are generated from three sources, blended in priority order:

1. **Structural commands**: Matches against known OS-level commands (create, connect, move, delete, show).
2. **Contextual suggestions**: Based on current focus (if a zone is focused, suggest actions for that zone; if an aipe is focused, surface its recent tasks, last output snippet, and quick commands).
3. **Aipe addressing**: Fuzzy matches aipe names and zone names for `@` addressing.

Suggestions show a small hex icon on the left (colored by type: orange for commands, zone-tint for contextual, gray for aipe addressing) and a keyboard hint on the right where applicable.

---

## 7. The Aipe Detail Panel

When the user opens an aipe (Enter at Level 2), the **detail panel** slides in from the right, occupying roughly 35–40% of the canvas width. The canvas and zone remain visible and navigable on the left.

### 7.1 Panel Structure

```
┌──────────────────────────────────┐
│  [glyph] Scraper          [×]   │  ← header: name, close
│  Zone: Research  ● Active        │  ← meta: zone, status
├──────────────────────────────────┤
│  Current task:                   │  ← task block
│  "Find papers on embodied AI"    │
│  Started 2m ago · Queue: 3       │
├──────────────────────────────────┤
│  ┌──────────────────────────┐   │
│  │ [output / chat history]  │   │  ← scrollable output
│  │                          │   │
│  │ > Found 14 results...    │   │
│  │ > Filtered to 6...       │   │
│  └──────────────────────────┘   │
│                                  │
│  ┌──────────────────────────┐   │
│  │ ░ type a message...      │   │  ← chat input
│  └──────────────────────────┘   │
├──────────────────────────────────┤
│  [Config]  [Connections]  [Log]  │  ← tabs
└──────────────────────────────────┘
```

### 7.2 Panel Tabs

- **Chat** (default): Live conversation with the aipe. Shows task history and output. Input at bottom.
- **Config**: Aipe parameters, system prompt, model assignment, trigger conditions.
- **Connections**: Visual list of incoming and outgoing wire connections. Each connection shown as a small hex pair with direction arrow. Can delete connections here.
- **Log**: Raw event log with timestamps. Filterable by level (info / warning / error).

### 7.3 Panel Animation

The panel slides in from the right with a paper-slide motion — as if a card is being pulled out from behind the canvas. Duration 180ms, ease-out. On close, it slides back. The canvas content to the left gently compresses (not reflows) to accommodate the panel width.

---

## 8. Activity Feed

The activity feed is an **ambient, optional overlay** — not a persistent sidebar. It shows real-time events across all aipes.

- Invoked with `F` from any navigation level.
- Appears as a narrow transparent-background strip along the right edge of the canvas.
- Events scroll upward (newest at top) like a ticker.
- Each event shows: zone tint color dot · aipe name · event summary · time elapsed.
- Clicking an event (or navigating to it with arrow keys and pressing Enter) jumps focus to that aipe.
- `F` again or `Escape` dismisses it.

---

## 9. Shortcut Overlay

Invoked with `?` from any navigation level. Shows a contextual sheet of all available keyboard shortcuts for the current navigation level. The sheet appears as a large papercraft panel layered over the canvas.

The overlay is context-sensitive: it shows Level 0 shortcuts when at the canvas, Level 1 shortcuts when inside a zone, and so on. A small section at the bottom always shows the global shortcuts (command bar, help, voice).

The overlay is read-only. `Escape` or `?` again dismisses it.

---

## 10. Voice Input

### 10.1 Indicator

A small microphone glyph lives permanently in the bottom-right corner of the canvas. It has three states:

| State | Visual |
|---|---|
| Standby | Dim gray glyph, static |
| Listening | Amber glyph, very slow pulse |
| Processing | Amber glyph, rotating arc |

### 10.2 Activation

- Hold `V` to talk (push-to-talk). Release to submit.
- Or toggle always-on listening with `Shift+V` (indicator switches to persistent amber).
- Voice input is transcribed and injected into the command bar as text, then executed. The user sees what was heard before it runs — there is a 600ms grace period showing the transcription before execution, cancelable with `Escape`.

### 10.3 Voice + Keyboard Together

Voice and keyboard are not mutually exclusive. A user can:
- Hold `V`, speak a zone name to navigate there, release, then use arrow keys to navigate cells inside.
- Speak an aipe's name to address it, then type the follow-up message in the panel.

The system does not treat these as separate modes.

---

## 11. Aipe Orchestration Visualization

When aipes are wired together (output of A feeds input of B), the connections must be clearly visible without cluttering the canvas.

### 11.1 Wire Rendering

- Wires are drawn as soft curved lines between aipe cells — styled as perforated fold lines (dashed, slightly irregular dash pattern).
- Wire color defaults to `wire-color` (mid-gray), but can be tinted by the user.
- Wire direction is shown with a small arrowhead at the target end, styled as a paper fold arrow.
- Wires that cross zone boundaries curve around zone edges rather than cutting through them.

### 11.2 Wire Visibility Modes

- **Default**: Wires are visible but low-contrast — they don't compete with the aipes themselves.
- **On focus**: When an aipe cell is focused, its connected wires highlight in amber, and all unrelated wires dim further.
- **Wire view mode** (`W` key): All wires become full opacity and color-coded by data type (if known). Zones dim. Used for reviewing the orchestration graph.

### 11.3 Orchestrator Aipes

Orchestrator aipes (those that direct other aipes) are visually distinguished:

- Slightly larger hex cell (115% scale).
- Layered hex shadow behind the cell (like a stack of papers) — 2–3 offset copies.
- Crown or stacked-hex mark in the upper corner.
- Their wires to subordinates are slightly thicker and rendered above non-orchestrator wires.

---

## 12. Notifications & Status

Since there are potentially hundreds of aipes, direct notification per event would create noise. The system uses **aggregated ambient status** instead.

### 12.1 Zone-Level Status

Zone borders carry aggregate health information:

- **All idle**: Border at normal opacity.
- **Any active**: Small animated texture inside zone (slow dot movement).
- **Any errors**: Dog-eared corner on the zone hex in error red, with error count in the fold.
- **All complete / done**: Brief paper-fold animation on the zone border (ripple along the edge), then returns to idle.

### 12.2 Canvas-Level Status

At Level 0 (canvas view), a very subtle status ribbon can be shown along the very top edge of the canvas (1px height, changes color based on aggregate system state). Not labeled — pure ambient signal.

### 12.3 Notification Queue

For events that require attention (errors, blocked aipes, completed tasks that need review), a notification queue is accessible with `N` from canvas level. This opens a temporary panel listing pending items, navigable with arrow keys. `Enter` on an item jumps to the relevant aipe.

---

## 13. Zone Management

### 13.1 Creating a Zone

1. Press `Space`/`/` to open command bar from canvas.
2. Type `new zone [name]` or just `new zone` and name it when prompted.
3. A new hex zone appears on the canvas, snapped to the nearest empty grid slot.
4. Focus jumps into the new zone (Level 1).
5. User can immediately press `A` to add aipes.

### 13.2 Moving Zones

- At Level 1 (inside a zone): Press `G` (grab) to enter zone-move mode.
- Arrow keys move the zone across the hex grid, snapping to valid positions.
- `Enter` to place. `Escape` to cancel.

### 13.3 Connecting Zones

Zones themselves can be wired at a higher level (inter-zone pipelines). This works identically to aipe wiring but initiated at Level 1 with `O`, then navigating to the target zone with Tab before confirming.

### 13.4 Collapsing / Expanding Zones

- `Z` at Level 1: Expands zone to fill the canvas. Other zones shrink to flat hex thumbnails along the canvas edges.
- `Z` again or `Escape`: Collapses back to normal canvas view.
- `Ctrl+Z` at Level 0: Minimizes the focused zone to a tab.

---

## 14. Aipe Picker

When adding an aipe to a zone (`A` at Level 1), the command bar switches to aipe picker mode.

The picker shows:

- A categorized list of available aipe types (Research, Writing, Data, Orchestration, Communication, Utility, Custom).
- Fuzzy search within the input field.
- Each result shows: role glyph · name · one-line description · estimated resource cost (low/med/high as dots).
- Arrow keys navigate, `Enter` selects, `Escape` cancels.

After selection, the new aipe cell appears in the zone with a brief paper-drop animation (falls into position from slightly above).

---

## 15. First-Run Experience

On first launch, the canvas is empty except for:

1. A single centered hex zone labeled "Start here" in a warm cream tint.
2. Inside it, one aipe cell: the **Guide aipe** — a built-in helper that explains the interface through conversation.
3. A gentle pulsing focus ring already on the Guide aipe cell — no action needed, focus is set.
4. A small bottom-center hint: `Press Enter to talk to your guide · Space for commands · ? for shortcuts`.

The Guide aipe walks the user through creating their first zone, adding an aipe, and sending their first command — all using the actual interface, not a separate tutorial modal.

---

## 16. Interaction Summary Table

| Intent | Primary method | Alternate |
|---|---|---|
| Navigate canvas | `Tab` / arrow keys | `1–9` zone jump |
| Enter a zone | `Enter` | command bar |
| Open an aipe | `Enter` | command bar |
| Talk to aipe | Type in panel input | `@name message` in command bar |
| Talk to zone | command bar `@zone` | Focus zone + `Enter` + type |
| Create zone | command bar `new zone` | — |
| Add aipe | `A` in zone | command bar `add [type] to [zone]` |
| Connect aipes | `O` in wire mode | command bar `connect a to b` |
| Move aipe | `M` in cell | command bar `move [aipe] to [zone]` |
| Pause aipe | `P` in cell | command bar `@aipe pause` |
| See all errors | `N` (notification queue) | command bar `show errors` |
| Expand zone | `Z` in zone | — |
| Pan canvas | arrow keys at Level 0 | — |
| Open shortcuts | `?` | — |
| Voice input | hold `V` | `Shift+V` always-on |
| View wires | `W` | — |
| Activity feed | `F` | — |

---

## 17. Accessibility & Legibility

- **Focus ring**: Always amber, always 2px minimum, never hidden. Never rely on color alone for state.
- **Status indicators**: Status ring color is always accompanied by a shape or animation difference (idle = static, active = pulse, error = dog-ear). Color-blind safe.
- **Text size**: Minimum 11px for any rendered label, 13px for body content. User-adjustable via OS-level scale setting.
- **Reduced motion**: When OS reduced-motion preference is set, all animations are replaced with instant cuts. The papercraft depth (shadows, layering) remains — only time-based motion is removed.
- **Contrast**: All text meets WCAG AA contrast against its background. Zone tints are constrained to a palette that maintains legibility of the overlaid text.

---

## 18. What to Build First (Priority Order)

1. **Canvas with hex grid and zone rendering** — static zones with correct hex geometry, papercraft shadows, tilt.
2. **Focus system** — keyboard navigation between zones and cells, visible focus ring, level transitions.
3. **Command bar** — invocation, text input, basic structural commands (new zone, add aipe, connect).
4. **Aipe cell rendering** — status rings, role glyph, name, queue badge, states.
5. **Aipe detail panel** — slide-in panel with chat input/output and tab structure.
6. **Wire rendering** — connections between aipes, wire mode, direction indicators.
7. **Shortcut overlay** — contextual shortcut sheet.
8. **Activity feed** — real-time event strip.
9. **Voice input integration** — push-to-talk, transcription injection into command bar.
10. **Minimap** — canvas overview, click-to-jump.

---

*End of AipeOS UI Implementation Plan v1.0*
