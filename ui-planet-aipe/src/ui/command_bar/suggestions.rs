//! Suggestion generation for the command bar.
//!
//! Suggestions are context-aware: they depend on the current [`NavLevel`]
//! and the focused space/cell.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::navigation::{NavLevel, NavState};
use crate::world::space::{AipeCell, InSpace, Space, SpaceIndex};

use super::{CommandAction, CommandBarState, MAX_SUGGESTIONS, Suggestion};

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
            // At cell/panel level: treat unknown input as a script to exec.
            state.suggestions.push(
                Suggestion::new(
                    ">",
                    format!("Run \"{raw}\""),
                    CommandAction::Exec { script: raw },
                )
                .with_completion("exec "),
            );
        } else if inside_space {
            // Inside a space: treat unknown input as an aipe name.
            state.suggestions.push(
                Suggestion::new(
                    "+",
                    format!("Create aipe \"{raw}\""),
                    CommandAction::CreateAipe { name: raw },
                )
                .with_completion("new aipe "),
            );
        } else {
            state.suggestions.push(
                Suggestion::new(
                    "+",
                    format!("Create space \"{raw}\""),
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
            "+",
            format!("Create space \"{name}\""),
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
            "+",
            format!("Create aipe \"{name}\""),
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
    /// Placeholder shown when the argument is empty: `"{verb} <{param}>  — {relation} {cell_name}"`.
    verb: &'static str,
    param: &'static str,
    relation: &'static str,
    /// Label shown when the argument is filled: `"{Verb} \"{arg}\" {filled_relation} {cell_name}"`.
    filled_verb: &'static str,
    filled_relation: &'static str,
    /// Builds the action from the parsed argument string.
    action: fn(String) -> CommandAction,
}

const AIPE_COMMANDS: &[AipeCommand] = &[
    AipeCommand {
        prefixes: &["exec", "run"],
        icon: ">",
        verb: "exec",
        param: "script",
        relation: "run on",
        filled_verb: "Run",
        filled_relation: "on",
        action: |s| CommandAction::Exec { script: s },
    },
    AipeCommand {
        prefixes: &["install"],
        icon: "v",
        verb: "install",
        param: "skill",
        relation: "add to",
        filled_verb: "Install",
        filled_relation: "on",
        action: |s| CommandAction::InstallSkill { skill: s },
    },
    AipeCommand {
        prefixes: &["uninstall"],
        icon: "x",
        verb: "uninstall",
        param: "skill",
        relation: "remove from",
        filled_verb: "Uninstall",
        filled_relation: "from",
        action: |s| CommandAction::UninstallSkill { skill: s },
    },
    AipeCommand {
        prefixes: &["assign", "task"],
        icon: "!",
        verb: "assign",
        param: "goal",
        relation: "task for",
        filled_verb: "Assign",
        filled_relation: "to",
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
                    format!(
                        "{} <{}>  — {} {cell_name}",
                        cmd.verb, cmd.param, cmd.relation
                    ),
                    (cmd.action)(String::new()),
                )
                .with_completion(completion),
            );
        } else {
            state.suggestions.push(
                Suggestion::new(
                    cmd.icon,
                    format!(
                        "{} \"{arg}\" {} {cell_name}",
                        cmd.filled_verb, cmd.filled_relation
                    ),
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
                "x",
                format!("Delete aipe \"{cell_name}\""),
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
            "x",
            format!("Delete space \"{name}\""),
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
                ">",
                format!("Go to space \"{}\"  ({})", space.name, idx.0 + 1),
                CommandAction::FocusSpace { entity },
            ));
        }
    }
    for (entity, cell, _) in ctx.cells.iter() {
        if cell.name.to_lowercase().contains(input) {
            state.suggestions.push(Suggestion::new(
                ">",
                format!("Focus aipe \"{}\"", cell.name),
                CommandAction::FocusAipe { entity },
            ));
        }
    }
}
