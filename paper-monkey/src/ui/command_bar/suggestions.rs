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
    if !state.open {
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

    // Wire operations (connect/disconnect).
    suggest_connect(state, &input, &ctx.cells);
    suggest_disconnect(state, &input);

    // Navigation: fuzzy search for spaces and aipes.
    suggest_navigation(state, &input, &ctx);

    // ── Fallback ────────────────────────────────────────────────────────
    if state.suggestions.is_empty() && !input.is_empty() {
        let raw = state.input.trim().to_string();
        if inside_space {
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

    // Execute script.
    if matches_prefix(input, "exec") || matches_prefix(input, "run") {
        let script = strip_command_prefix(&state.input, "exec")
            .or_else(|| strip_command_prefix(&state.input, "run"))
            .filter(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        if script.is_empty() {
            state.suggestions.push(
                Suggestion::new(
                    ">",
                    format!("exec <script>  — run on {cell_name}"),
                    CommandAction::Exec {
                        script: String::new(),
                    },
                )
                .with_completion("exec "),
            );
        } else {
            state.suggestions.push(
                Suggestion::new(
                    ">",
                    format!("Run \"{script}\" on {cell_name}"),
                    CommandAction::Exec { script },
                )
                .with_completion("exec "),
            );
        }
    }

    // Install skill.
    if matches_prefix(input, "install") {
        let skill = strip_command_prefix(&state.input, "install")
            .filter(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        if skill.is_empty() {
            state.suggestions.push(
                Suggestion::new(
                    "v",
                    format!("install <skill>  — add to {cell_name}"),
                    CommandAction::InstallSkill {
                        skill: String::new(),
                    },
                )
                .with_completion("install "),
            );
        } else {
            state.suggestions.push(
                Suggestion::new(
                    "v",
                    format!("Install \"{skill}\" on {cell_name}"),
                    CommandAction::InstallSkill { skill },
                )
                .with_completion("install "),
            );
        }
    }

    // Uninstall skill.
    if matches_prefix(input, "uninstall") {
        let skill = strip_command_prefix(&state.input, "uninstall")
            .filter(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        if skill.is_empty() {
            state.suggestions.push(
                Suggestion::new(
                    "x",
                    format!("uninstall <skill>  — remove from {cell_name}"),
                    CommandAction::UninstallSkill {
                        skill: String::new(),
                    },
                )
                .with_completion("uninstall "),
            );
        } else {
            state.suggestions.push(
                Suggestion::new(
                    "x",
                    format!("Uninstall \"{skill}\" from {cell_name}"),
                    CommandAction::UninstallSkill { skill },
                )
                .with_completion("uninstall "),
            );
        }
    }

    // Assign task.
    if matches_prefix(input, "assign") || matches_prefix(input, "task") {
        let goal = strip_command_prefix(&state.input, "assign")
            .or_else(|| strip_command_prefix(&state.input, "task"))
            .filter(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        if goal.is_empty() {
            state.suggestions.push(
                Suggestion::new(
                    "!",
                    format!("assign <goal>  — task for {cell_name}"),
                    CommandAction::AssignTask {
                        goal: String::new(),
                    },
                )
                .with_completion("assign "),
            );
        } else {
            state.suggestions.push(
                Suggestion::new(
                    "!",
                    format!("Assign \"{goal}\" to {cell_name}"),
                    CommandAction::AssignTask { goal },
                )
                .with_completion("assign "),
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

fn suggest_connect(
    state: &mut CommandBarState,
    input: &str,
    cells: &Query<(Entity, &AipeCell, &InSpace)>,
) {
    if !matches_prefix(input, "connect") {
        return;
    }
    let after = strip_command_prefix(&state.input, "connect")
        .unwrap_or("")
        .to_string();

    if after.is_empty() || !after.contains(" to ") {
        if !after.is_empty() {
            let partial = after.to_lowercase();
            for (_, cell, _) in cells.iter() {
                if cell.name.to_lowercase().contains(&partial) {
                    state.suggestions.push(
                        Suggestion::new(
                            "~",
                            format!("connect {} to ...", cell.name),
                            CommandAction::ConnectAipes {
                                source: cell.name.clone(),
                                target: String::new(),
                            },
                        )
                        .with_completion(format!("connect {} to ", cell.name)),
                    );
                }
            }
        }
    } else if let Some((src_name, tgt_name)) = after.split_once(" to ") {
        let src = src_name.trim();
        let tgt = tgt_name.trim();
        if !src.is_empty() && !tgt.is_empty() {
            state.suggestions.push(Suggestion::new(
                "~",
                format!("Connect \"{src}\" → \"{tgt}\""),
                CommandAction::ConnectAipes {
                    source: src.to_string(),
                    target: tgt.to_string(),
                },
            ));
        }
        if !src.is_empty() {
            let tgt_lower = tgt.to_lowercase();
            for (_, cell, _) in cells.iter() {
                let cell_lower = cell.name.to_lowercase();
                if !tgt_lower.is_empty()
                    && cell_lower.contains(&tgt_lower)
                    && cell_lower != tgt_lower
                {
                    state.suggestions.push(Suggestion::new(
                        "~",
                        format!("Connect \"{src}\" → \"{}\"", cell.name),
                        CommandAction::ConnectAipes {
                            source: src.to_string(),
                            target: cell.name.clone(),
                        },
                    ));
                }
            }
        }
    }
}

fn suggest_disconnect(state: &mut CommandBarState, input: &str) {
    if !matches_prefix(input, "disconnect") {
        return;
    }
    let after = strip_command_prefix(&state.input, "disconnect")
        .unwrap_or("")
        .to_string();

    if let Some((src_name, tgt_name)) = after.split_once(" from ") {
        let src = src_name.trim();
        let tgt = tgt_name.trim();
        if !src.is_empty() && !tgt.is_empty() {
            state.suggestions.push(Suggestion::new(
                "x",
                format!("Disconnect \"{src}\" ✕ \"{tgt}\""),
                CommandAction::DisconnectAipes {
                    source: src.to_string(),
                    target: tgt.to_string(),
                },
            ));
        }
    }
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
