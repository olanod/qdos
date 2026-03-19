//! Suggestion generation for the command bar.
//!
//! Suggestions are context-aware: they depend on the current [`NavLevel`]
//! and the focused space/cell.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::navigation::{NavLevel, NavState};
use crate::world::space::{AipeCell, InSpace, Space, SpaceIndex};

use super::{CommandAction, CommandBarState, MAX_SUGGESTIONS, Suggestion};

// ── Phosphor icon codepoints (PUA) ──────────────────────────────────────

/// Phosphor: plus-circle
const ICO_PLUS: &str = "\u{E3D6}";
/// Phosphor: trash-simple
const ICO_TRASH: &str = "\u{E4A8}";
/// Phosphor: terminal
const ICO_TERMINAL: &str = "\u{E47E}";
/// Phosphor: gear
const ICO_GEAR: &str = "\u{E270}";
/// Phosphor: lightning
const ICO_LIGHTNING: &str = "\u{E2DE}";
/// Phosphor: brain
#[allow(dead_code)]
const ICO_BRAIN: &str = "\u{E74E}";
/// Phosphor: cube
const ICO_CUBE: &str = "\u{E1DA}";
/// Phosphor: folder-simple
const ICO_FOLDER: &str = "\u{E25A}";
/// Phosphor: house
#[allow(dead_code)]
const ICO_HOUSE: &str = "\u{E2C2}";

// ── Context ────────────────────────────────────────────────────────────────

/// Provides entity references for the currently focused space/cell so
/// actions can target them.
#[derive(SystemParam)]
pub(super) struct SuggestionContext<'w, 's> {
    nav: Res<'w, NavState>,
    spaces: Query<'w, 's, (Entity, &'static Space, &'static SpaceIndex)>,
    cells: Query<'w, 's, (Entity, &'static AipeCell, &'static InSpace)>,
}

// ── Top-level system ───────────────────────────────────────────────────────

pub(super) fn generate_suggestions(state: ResMut<CommandBarState>, ctx: SuggestionContext) {
    if !state.is_changed() {
        return;
    }

    let state = state.into_inner();
    if !state.input_active {
        return;
    }

    state.suggestions.clear();
    let input = state.input.trim().to_lowercase();
    let level = ctx.nav.level;
    let inside_space = matches!(level, NavLevel::Space | NavLevel::Cell | NavLevel::Panel);

    // ── Primary actions (context-ordered) ───────────────────────────────

    // Inside a space: aipe operations come first.
    if inside_space {
        suggest_create_aipe(state, &input);
    }

    // Cell/Panel-level: aipe-specific operations.
    if matches!(level, NavLevel::Cell | NavLevel::Panel)
        && let Some(cell_e) = ctx.nav.focused_cell
    {
        suggest_aipe_operations(state, &input, cell_e, &ctx);
    }

    // Space creation only at Home/Planet level, or when explicitly typed.
    if !inside_space || matches_prefix(&input, "new space") {
        suggest_create_space(state, &input);
    }

    // Delete space (only when explicitly typed).
    if inside_space && let Some(space_e) = ctx.nav.focused_space {
        suggest_delete_space(state, &input, space_e, &ctx);
    }

    // Navigation: fuzzy search for spaces and aipes.
    suggest_navigation(state, &input, &ctx);

    // ── Fallback ────────────────────────────────────────────────────────
    if state.suggestions.is_empty() && !input.is_empty() {
        let raw = state.input.trim().to_string();
        if matches!(level, NavLevel::Cell | NavLevel::Panel) {
            state.suggestions.push(
                Suggestion::new(
                    ICO_TERMINAL,
                    format!("Aipe  ›  Run \"{raw}\""),
                    CommandAction::Exec { script: raw },
                )
                .with_completion("exec "),
            );
        } else if inside_space {
            state.suggestions.push(
                Suggestion::new(
                    ICO_PLUS,
                    format!("Aipe  ›  Create \"{raw}\""),
                    CommandAction::CreateAipe { name: raw },
                )
                .with_completion("new aipe "),
            );
        } else {
            state.suggestions.push(
                Suggestion::new(
                    ICO_PLUS,
                    format!("Space  ›  Create \"{raw}\""),
                    CommandAction::CreateSpace { name: raw },
                )
                .with_completion("new space "),
            );
        }
    }

    state.suggestions.truncate(MAX_SUGGESTIONS);
    if state.selected >= state.suggestions.len() {
        state.selected = 0;
    }
}

// ── Helpers ────────────────────────────────────────────────────────────────

fn matches_prefix(input: &str, command: &str) -> bool {
    input.starts_with(command) || command.starts_with(input)
}

/// Case-insensitive prefix strip: tries the raw input trimmed against
/// common casings.
fn strip_command_prefix<'a>(input: &'a str, command: &str) -> Option<&'a str> {
    let trimmed = input.trim();
    let mut capitalized = command.to_string();
    if let Some(first) = capitalized.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    trimmed
        .strip_prefix(command)
        .or_else(|| trimmed.strip_prefix(capitalized.as_str()))
        .map(|s| s.trim())
}

// ── Individual suggestion generators ───────────────────────────────────────

fn suggest_create_space(state: &mut CommandBarState, input: &str) {
    if !input.is_empty() && !matches_prefix(input, "new space") {
        return;
    }
    let name = if input.is_empty() {
        let count = state.suggestions.len();
        format!("Space {}", count + 1)
    } else {
        strip_command_prefix(&state.input, "new space")
            .filter(|s| !s.is_empty())
            .unwrap_or("New Space")
            .to_string()
    };
    state.suggestions.push(
        Suggestion::new(
            ICO_PLUS,
            format!("Space  ›  Create \"{name}\""),
            CommandAction::CreateSpace { name },
        )
        .with_completion("new space "),
    );
}

fn suggest_create_aipe(state: &mut CommandBarState, input: &str) {
    if !input.is_empty()
        && !matches_prefix(input, "new aipe")
        && !matches_prefix(input, "create aipe")
    {
        return;
    }
    let name = strip_command_prefix(&state.input, "new aipe")
        .or_else(|| strip_command_prefix(&state.input, "create aipe"))
        .filter(|s| !s.is_empty())
        .unwrap_or("new-aipe")
        .to_string();
    state.suggestions.push(
        Suggestion::new(
            ICO_PLUS,
            format!("Aipe  ›  Create \"{name}\""),
            CommandAction::CreateAipe { name },
        )
        .with_completion("new aipe "),
    );
}

/// Describes a single command that can be suggested for the focused aipe.
struct AipeCommand {
    /// Prefixes that trigger this command (e.g. `&["exec", "run"]`).
    prefixes: &'static [&'static str],
    icon: &'static str,
    /// Placeholder shown when the argument is empty.
    verb: &'static str,
    param: &'static str,
    /// Label shown when the argument is filled.
    filled_verb: &'static str,
    /// Builds the action from the parsed argument string.
    action: fn(String) -> CommandAction,
}

const AIPE_COMMANDS: &[AipeCommand] = &[
    AipeCommand {
        prefixes: &["exec", "run"],
        icon: ICO_TERMINAL,
        verb: "exec",
        param: "script",
        filled_verb: "Run",
        action: |s| CommandAction::Exec { script: s },
    },
    AipeCommand {
        prefixes: &["install"],
        icon: ICO_GEAR,
        verb: "install",
        param: "skill",
        filled_verb: "Install",
        action: |s| CommandAction::InstallSkill { skill: s },
    },
    AipeCommand {
        prefixes: &["uninstall"],
        icon: ICO_GEAR,
        verb: "uninstall",
        param: "skill",
        filled_verb: "Uninstall",
        action: |s| CommandAction::UninstallSkill { skill: s },
    },
    AipeCommand {
        prefixes: &["assign", "task"],
        icon: ICO_LIGHTNING,
        verb: "assign",
        param: "goal",
        filled_verb: "Assign",
        action: |s| CommandAction::AssignTask { goal: s },
    },
];

fn suggest_aipe_operations(
    state: &mut CommandBarState,
    input: &str,
    cell_e: Entity,
    ctx: &SuggestionContext,
) {
    let cell_name = ctx
        .cells
        .get(cell_e)
        .map(|(_, c, _)| c.name.as_str())
        .unwrap_or("aipe");

    for cmd in AIPE_COMMANDS {
        if !cmd.prefixes.iter().any(|p| matches_prefix(input, p)) {
            continue;
        }
        let arg = cmd
            .prefixes
            .iter()
            .find_map(|p| strip_command_prefix(&state.input, p))
            .filter(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();

        let completion = format!("{} ", cmd.prefixes[0]);
        if arg.is_empty() {
            state.suggestions.push(
                Suggestion::new(
                    cmd.icon,
                    format!("Aipe  ›  {cell_name}  ›  {} <{}>", cmd.verb, cmd.param),
                    (cmd.action)(String::new()),
                )
                .with_completion(completion),
            );
        } else {
            state.suggestions.push(
                Suggestion::new(
                    cmd.icon,
                    format!("Aipe  ›  {cell_name}  ›  {} \"{arg}\"", cmd.filled_verb),
                    (cmd.action)(arg),
                )
                .with_completion(completion),
            );
        }
    }

    // Delete aipe.
    if matches_prefix(input, "delete aipe") || matches_prefix(input, "remove aipe") {
        state.suggestions.push(
            Suggestion::new(
                ICO_TRASH,
                format!("Aipe  ›  Delete \"{cell_name}\""),
                CommandAction::DeleteAipe { entity: cell_e },
            )
            .with_completion("delete aipe"),
        );
    }
}

fn suggest_delete_space(
    state: &mut CommandBarState,
    input: &str,
    space_e: Entity,
    ctx: &SuggestionContext,
) {
    if !matches_prefix(input, "delete space") && !matches_prefix(input, "remove space") {
        return;
    }
    let name = ctx
        .spaces
        .get(space_e)
        .map(|(_, s, _)| s.name.as_str())
        .unwrap_or("space");
    state.suggestions.push(
        Suggestion::new(
            ICO_TRASH,
            format!("Space  ›  Delete \"{name}\""),
            CommandAction::DeleteSpace { entity: space_e },
        )
        .with_completion("delete space"),
    );
}

fn suggest_navigation(state: &mut CommandBarState, input: &str, ctx: &SuggestionContext) {
    if input.is_empty() {
        return;
    }
    for (entity, space, idx) in ctx.spaces.iter() {
        if space.name.to_lowercase().contains(input) {
            state.suggestions.push(Suggestion::new(
                ICO_FOLDER,
                format!("Navigate  ›  Space \"{}\"  ({})", space.name, idx.0 + 1),
                CommandAction::FocusSpace { entity },
            ));
        }
    }
    for (entity, cell, in_space) in ctx.cells.iter() {
        if cell.name.to_lowercase().contains(input) {
            let space_name = ctx
                .spaces
                .get(in_space.0)
                .map(|(_, s, _)| s.name.as_str())
                .unwrap_or("?");
            state.suggestions.push(Suggestion::new(
                ICO_CUBE,
                format!("Navigate  ›  {space_name}  ›  {}", cell.name),
                CommandAction::FocusAipe { entity },
            ));
        }
    }
}
