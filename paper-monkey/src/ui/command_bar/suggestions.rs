//! Suggestion generation for the command bar.
//!
//! Suggestions are context-aware: they depend on the current [`NavLevel`]
//! and the focused space/cell.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::navigation::{NavLevel, NavState};
use crate::world::space::{AipeCell, InSpace, Space, SpaceIndex};

use super::{CommandAction, CommandBarState, Suggestion, MAX_SUGGESTIONS};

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

pub(super) fn generate_suggestions(
    state: ResMut<CommandBarState>,
    ctx: SuggestionContext,
) {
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

    // Always-available commands.
    suggest_create_space(state, &input);

    // Space-level: create aipe.
    if matches!(level, NavLevel::Space | NavLevel::Cell | NavLevel::Panel) {
        suggest_create_aipe(state, &input);
    }

    // Cell/Panel-level: aipe-specific operations.
    if matches!(level, NavLevel::Cell | NavLevel::Panel) {
        if let Some(cell_e) = ctx.nav.focused_cell {
            suggest_aipe_operations(state, &input, cell_e, &ctx);
        }
    }

    // Space-level: delete space.
    if matches!(level, NavLevel::Space | NavLevel::Cell | NavLevel::Panel) {
        if let Some(space_e) = ctx.nav.focused_space {
            suggest_delete_space(state, &input, space_e, &ctx);
        }
    }

    // Wire operations (connect/disconnect).
    suggest_connect(state, &input, &ctx.cells);
    suggest_disconnect(state, &input);

    // Navigation: fuzzy search for spaces and aipes.
    suggest_navigation(state, &input, &ctx);

    // Fallback: offer to create a space with the typed name.
    if state.suggestions.is_empty() && !input.is_empty() {
        let raw = state.input.trim().to_string();
        state.suggestions.push(Suggestion {
            icon: "+",
            label: format!("Create space \"{raw}\""),
            action: CommandAction::CreateSpace { name: raw },
        });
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
    state.suggestions.push(Suggestion {
        icon: "+",
        label: format!("Create space \"{name}\""),
        action: CommandAction::CreateSpace { name },
    });
}

fn suggest_create_aipe(state: &mut CommandBarState, input: &str) {
    if !input.is_empty() && !matches_prefix(input, "new aipe") {
        return;
    }
    let name = strip_command_prefix(&state.input, "new aipe")
        .filter(|s| !s.is_empty())
        .unwrap_or("new-aipe")
        .to_string();
    state.suggestions.push(Suggestion {
        icon: "+",
        label: format!("Create aipe \"{name}\""),
        action: CommandAction::CreateAipe { name },
    });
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
            state.suggestions.push(Suggestion {
                icon: ">",
                label: format!("exec <script>  — run on {cell_name}"),
                action: CommandAction::Exec {
                    script: String::new(),
                },
            });
        } else {
            state.suggestions.push(Suggestion {
                icon: ">",
                label: format!("Run \"{script}\" on {cell_name}"),
                action: CommandAction::Exec { script },
            });
        }
    }

    // Install skill.
    if matches_prefix(input, "install") {
        let skill = strip_command_prefix(&state.input, "install")
            .filter(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        if skill.is_empty() {
            state.suggestions.push(Suggestion {
                icon: "v",
                label: format!("install <skill>  — add to {cell_name}"),
                action: CommandAction::InstallSkill {
                    skill: String::new(),
                },
            });
        } else {
            state.suggestions.push(Suggestion {
                icon: "v",
                label: format!("Install \"{skill}\" on {cell_name}"),
                action: CommandAction::InstallSkill { skill },
            });
        }
    }

    // Uninstall skill.
    if matches_prefix(input, "uninstall") {
        let skill = strip_command_prefix(&state.input, "uninstall")
            .filter(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        if skill.is_empty() {
            state.suggestions.push(Suggestion {
                icon: "x",
                label: format!("uninstall <skill>  — remove from {cell_name}"),
                action: CommandAction::UninstallSkill {
                    skill: String::new(),
                },
            });
        } else {
            state.suggestions.push(Suggestion {
                icon: "x",
                label: format!("Uninstall \"{skill}\" from {cell_name}"),
                action: CommandAction::UninstallSkill { skill },
            });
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
            state.suggestions.push(Suggestion {
                icon: "!",
                label: format!("assign <goal>  — task for {cell_name}"),
                action: CommandAction::AssignTask {
                    goal: String::new(),
                },
            });
        } else {
            state.suggestions.push(Suggestion {
                icon: "!",
                label: format!("Assign \"{goal}\" to {cell_name}"),
                action: CommandAction::AssignTask { goal },
            });
        }
    }

    // Delete aipe.
    if matches_prefix(input, "delete aipe") || matches_prefix(input, "remove aipe") {
        state.suggestions.push(Suggestion {
            icon: "x",
            label: format!("Delete aipe \"{cell_name}\""),
            action: CommandAction::DeleteAipe { entity: cell_e },
        });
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
    state.suggestions.push(Suggestion {
        icon: "x",
        label: format!("Delete space \"{name}\""),
        action: CommandAction::DeleteSpace { entity: space_e },
    });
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
                    state.suggestions.push(Suggestion {
                        icon: "~",
                        label: format!("connect {} to ...", cell.name),
                        action: CommandAction::ConnectAipes {
                            source: cell.name.clone(),
                            target: String::new(),
                        },
                    });
                }
            }
        }
    } else if let Some((src_name, tgt_name)) = after.split_once(" to ") {
        let src = src_name.trim();
        let tgt = tgt_name.trim();
        if !src.is_empty() && !tgt.is_empty() {
            state.suggestions.push(Suggestion {
                icon: "~",
                label: format!("Connect \"{src}\" → \"{tgt}\""),
                action: CommandAction::ConnectAipes {
                    source: src.to_string(),
                    target: tgt.to_string(),
                },
            });
        }
        if !src.is_empty() {
            let tgt_lower = tgt.to_lowercase();
            for (_, cell, _) in cells.iter() {
                let cell_lower = cell.name.to_lowercase();
                if !tgt_lower.is_empty()
                    && cell_lower.contains(&tgt_lower)
                    && cell_lower != tgt_lower
                {
                    state.suggestions.push(Suggestion {
                        icon: "~",
                        label: format!("Connect \"{src}\" → \"{}\"", cell.name),
                        action: CommandAction::ConnectAipes {
                            source: src.to_string(),
                            target: cell.name.clone(),
                        },
                    });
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
            state.suggestions.push(Suggestion {
                icon: "x",
                label: format!("Disconnect \"{src}\" ✕ \"{tgt}\""),
                action: CommandAction::DisconnectAipes {
                    source: src.to_string(),
                    target: tgt.to_string(),
                },
            });
        }
    }
}

fn suggest_navigation(
    state: &mut CommandBarState,
    input: &str,
    ctx: &SuggestionContext,
) {
    if input.is_empty() {
        return;
    }
    for (entity, space, idx) in ctx.spaces.iter() {
        if space.name.to_lowercase().contains(input) {
            state.suggestions.push(Suggestion {
                icon: ">",
                label: format!("Go to space \"{}\"  ({})", space.name, idx.0 + 1),
                action: CommandAction::FocusSpace { entity },
            });
        }
    }
    for (entity, cell, _) in ctx.cells.iter() {
        if cell.name.to_lowercase().contains(input) {
            state.suggestions.push(Suggestion {
                icon: ">",
                label: format!("Focus aipe \"{}\"", cell.name),
                action: CommandAction::FocusAipe { entity },
            });
        }
    }
}
