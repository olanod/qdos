//! The guided build: pick a board from `boards/`, see what its image carries and
//! whether that is built, say where the image goes and which key it takes updates
//! signed with, and pack it.

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use color_eyre::{Result, eyre::eyre};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Style, Stylize},
    text::{Line, Text},
    widgets::{Block, Clear, List, ListState},
};
use tui_prompts::{Prompt, State, TextPrompt, TextState};

use crate::{
    board::{self, Board},
    installer::{self, Build, Programs, Update},
    lock::Lock,
};

const BANNER: &str = "
  ▄█████▄ ████▄  ▄▄▄▄   ▄▄▄   ▄▄▄ ▄▄▄▄▄▄
  ██ ▄ ██ ██  ██ ██▄██ ██▀██ ██▀██  ██
  ▀█████▀ ████▀  ██▄█▀ ▀███▀ ▀███▀  ██
       ▀▀                               ";
const HELP: &str = "↑↓ move · → pick a board · ↵ pack · Esc quit";
/// Where the profiles are, from the repository's root.
const BOARDS: &str = "boards";
/// The cargo profile of the programs packed: hardware gets `release`.
const PROFILE: &str = "release";
/// The development key pair's public half, which `just install` packs too.
const DEV_KEY: &str = "keys/dev.pub";

/// Runs the guided build; 130 if it was left without packing.
pub fn run() -> Result<ExitCode> {
    let mut form = Form::new(Path::new(BOARDS)).map_err(|e| eyre!("{e}; run qdboot from the repository's root"))?;
    let packed = ratatui::run(|terminal| -> Result<Option<Choice>> {
        let Some(choice) = form.run(terminal)? else {
            return Ok(None);
        };
        let build = Build { cargo_profile: PROFILE.into(), bundle_pub: choice.bundle_pub, signing: None };
        build.install(&choice.profile, &choice.out, &mut |update| terminal.draw(|frame| progress(frame, &update)).map(drop))?;
        Ok(Some(choice))
    })?;
    Ok(match packed {
        Some(choice) => {
            println!("{}: packed into {}", choice.name, choice.out.display());
            ExitCode::SUCCESS
        }
        None => ExitCode::from(130),
    })
}

/// What the form was filled in with, checked.
struct Choice {
    name: String,
    profile: PathBuf,
    out: PathBuf,
    bundle_pub: Option<[u8; bundle::PUBLIC_KEY]>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Row {
    Board,
    Out,
    Key,
}

/// What a key press leads to.
enum Step {
    Stay,
    Quit,
    Pack(Choice),
}

struct Form {
    /// The profiles' directory, and their names.
    dir: PathBuf,
    boards: Vec<String>,
    /// The board picked, by its index in `boards`.
    board: usize,
    /// Its profile and what its image carries, or why they cannot be read.
    loaded: Result<(Board, Programs), String>,
    out: TextState<'static>,
    key: TextState<'static>,
    row: Row,
    /// The list of boards, while one is being picked.
    picking: Option<ListState>,
    /// Why the last try to pack did not start.
    error: Option<String>,
}

impl Form {
    /// A form on the profiles in `dir`, of which there must be one.
    fn new(dir: &Path) -> Result<Form> {
        let boards = board::names(dir)?;
        if boards.is_empty() {
            return Err(eyre!("{}: no board profiles", dir.display()));
        }
        let mut form = Form {
            dir: dir.into(),
            boards,
            board: 0,
            loaded: Err(String::new()),
            out: TextState::new().with_value("out"),
            key: TextState::new().with_value(DEV_KEY),
            row: Row::Board,
            picking: None,
            error: None,
        };
        form.pick(0);
        Ok(form)
    }

    fn pick(&mut self, board: usize) {
        self.board = board;
        let profile = self.profile();
        self.loaded = Board::load(&profile).map_err(|e| e.to_string()).and_then(|board| {
            let programs = Programs::of(&board, PROFILE).map_err(|e| format!("{}: {e}", profile.display()))?;
            Ok((board, programs))
        });
    }

    fn name(&self) -> &str {
        &self.boards[self.board]
    }

    fn profile(&self) -> PathBuf {
        self.dir.join(format!("{}.toml", self.name()))
    }

    /// The rows the board asks for: the update key only for a board that boots an
    /// image, which an update replaces.
    fn rows(&self) -> Vec<Row> {
        let boots = matches!(&self.loaded, Ok((board, _)) if board.boot.is_some());
        [Row::Board, Row::Out].into_iter().chain(boots.then_some(Row::Key)).collect()
    }

    fn run(&mut self, terminal: &mut ratatui::DefaultTerminal) -> Result<Option<Choice>> {
        loop {
            terminal.draw(|frame| self.render(frame))?;
            if let Event::Key(event) = event::read()?
                && event.kind == KeyEventKind::Press
            {
                match self.press(event) {
                    Step::Stay => {}
                    Step::Quit => return Ok(None),
                    Step::Pack(choice) => return Ok(Some(choice)),
                }
            }
        }
    }

    fn press(&mut self, event: KeyEvent) -> Step {
        // The terminal is raw: Ctrl-C is a key, not a signal.
        if event.code == KeyCode::Char('c') && event.modifiers.contains(KeyModifiers::CONTROL) {
            return Step::Quit;
        }
        if let Some(list) = &mut self.picking {
            match event.code {
                KeyCode::Up => list.select_previous(),
                KeyCode::Down => list.select_next(),
                KeyCode::Enter | KeyCode::Right => {
                    let board = list.selected().unwrap_or(self.board).min(self.boards.len() - 1);
                    self.picking = None;
                    self.pick(board);
                }
                KeyCode::Esc | KeyCode::Left => self.picking = None,
                _ => {}
            }
            return Step::Stay;
        }
        let rows = self.rows();
        let at = rows.iter().position(|r| *r == self.row).unwrap_or(0);
        match event.code {
            KeyCode::Esc => return Step::Quit,
            KeyCode::Up | KeyCode::BackTab => self.row = rows[at.saturating_sub(1)],
            KeyCode::Down | KeyCode::Tab => self.row = rows[(at + 1).min(rows.len() - 1)],
            KeyCode::Enter => match self.check() {
                Ok(choice) => return Step::Pack(choice),
                Err(e) => self.error = Some(e),
            },
            KeyCode::Right | KeyCode::Char(' ') if self.row == Row::Board => {
                self.picking = Some(ListState::default().with_selected(Some(self.board)));
            }
            _ => match self.row {
                Row::Board => {}
                Row::Out => self.out.handle_key_event(event),
                Row::Key => self.key.handle_key_event(event),
            },
        }
        Step::Stay
    }

    /// The form's values, if the image can be packed from them.
    fn check(&self) -> Result<Choice, String> {
        let (board, programs) = self.loaded.as_ref().map_err(Clone::clone)?;
        let profile = self.profile();
        programs.check(self.name(), PROFILE).map_err(|e| e.to_string())?;
        Lock::load(&profile, board).map_err(|e| e.to_string())?;
        let out = self.out.value().trim();
        if out.is_empty() {
            return Err("Out dir: where should the image go?".into());
        }
        installer::ours(Path::new(out)).map_err(|e| e.to_string())?;
        let bundle_pub = match board.boot {
            Some(_) => Some(installer::bundle_pub(Path::new(self.key.value().trim())).map_err(|e| e.to_string())?),
            None => None,
        };
        Ok(Choice { name: self.name().into(), profile, out: out.into(), bundle_pub })
    }

    fn render(&mut self, frame: &mut Frame) {
        let area = content(frame, "Pack qdOS for a board");
        let rows = self.rows();
        let mut lines = Vec::new();
        match &self.loaded {
            Ok((_, programs)) => {
                lines.push(Line::from(format!("Packs, as `just binaries {}` builds them:", self.name())));
                for (what, path) in programs.all() {
                    let (mark, note) = match path.is_file() {
                        true => ("✓".green(), "".into()),
                        false => ("✗".red(), " (not built)".red()),
                    };
                    lines.push(Line::from(vec![mark, format!(" {what:<13}{}", path.display()).into(), note]));
                }
            }
            Err(e) => lines.push(Line::from(e.clone().red())),
        }
        lines.push(Line::default());
        lines.extend(self.error.iter().map(|e| Line::from(e.clone().red())));
        lines.push(Line::from(HELP.dark_gray()));
        let [form, rest] = Layout::vertical([Constraint::Length(rows.len() as u16 + 1), Constraint::Fill(1)]).areas(area);
        let form_rows = Layout::vertical(vec![Constraint::Length(1); rows.len()]).split(form);
        // A prompt cannot be drawn in no room: a terminal too small shows less.
        for (row, area) in rows.iter().zip(form_rows.iter()).filter(|(_, area)| !area.is_empty()) {
            let selected = *row == self.row && self.picking.is_none();
            match row {
                Row::Board => {
                    let mut name = TextState::new().with_value(self.name().to_owned());
                    TextPrompt::new("Board".into()).draw(frame, *area, &mut name);
                }
                Row::Out => text_row(frame, *area, "Out dir (emptied first)", &mut self.out, selected),
                Row::Key => text_row(frame, *area, "Update key", &mut self.key, selected),
            }
            if selected {
                frame.buffer_mut().set_style(*area, Style::new().bg(Color::DarkGray));
            }
        }
        frame.render_widget(Text::from(lines), rest);

        if let Some(list) = &mut self.picking {
            let height = self.boards.len() as u16 + 2;
            let popup = Rect::new(area.x + 15, area.y, 24.min(area.width.saturating_sub(15)), height.min(area.height));
            frame.render_widget(Clear, popup);
            let list_widget = List::new(self.boards.iter().map(String::as_str))
                .block(Block::bordered().title("Board"))
                .highlight_symbol("› ")
                .highlight_style(Color::Yellow);
            frame.render_stateful_widget(list_widget, popup, list);
        }
    }
}

/// An editable row: focused, and so with a cursor, when selected.
fn text_row(frame: &mut Frame, area: Rect, label: &'static str, state: &mut TextState<'static>, selected: bool) {
    match selected {
        true => state.focus(),
        false => state.blur(),
    }
    TextPrompt::new(label.into()).draw(frame, area, state);
}

/// The banner and the message above the area below them, centred.
fn content(frame: &mut Frame, message: &str) -> Rect {
    let [_, main, _] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Max(90), Constraint::Fill(1)]).areas(frame.area());
    let [banner, message_area, area] =
        Layout::vertical([Constraint::Length(5), Constraint::Length(2), Constraint::Fill(1)]).horizontal_margin(1).areas(main);
    frame.render_widget(Text::raw(BANNER), banner);
    frame.render_widget(message.bold(), message_area);
    area
}

fn progress(frame: &mut Frame, update: &Update) {
    let area = content(frame, "Packing");
    let (action, path) = match update {
        Update::BootFile(path) => ("Next to the image", path),
        Update::File(path) => ("Packed", path),
        Update::Ignored(path) => ("Skipped", path),
    };
    frame.render_widget(Line::from(vec![action.bold(), ": ".into(), path.display().to_string().italic()]), area);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(form: &mut Form, code: KeyCode) -> Step {
        form.press(KeyEvent::new(code, KeyModifiers::NONE))
    }

    /// A form on the committed profiles. Run from the crate's directory, it finds
    /// nothing built.
    fn form() -> Form {
        Form::new(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../boards")).unwrap()
    }

    /// Picking a board from the list shows the rows and programs it asks for: the
    /// container takes no update key and carries the daemon alone.
    #[test]
    fn a_board_asks_for_what_its_image_carries() {
        let mut form = form();
        let at = |form: &Form, name: &str| form.boards.iter().position(|b| b == name).unwrap();
        let pick = |form: &mut Form, name: &str| {
            press(form, KeyCode::Right);
            let steps = at(form, name) as isize - form.board as isize;
            for _ in 0..steps.unsigned_abs() {
                press(form, if steps > 0 { KeyCode::Down } else { KeyCode::Up });
            }
            press(form, KeyCode::Enter);
            assert_eq!(form.name(), name);
        };
        pick(&mut form, "qemu-x86-mcu");
        assert_eq!(form.rows(), [Row::Board, Row::Out, Row::Key]);
        let (_, programs) = form.loaded.as_ref().unwrap();
        let what: Vec<_> = programs.all().map(|(what, _)| what).collect();
        assert_eq!(what, ["init", "user", "companion", "MCU firmware"]);

        for (key, row) in [(KeyCode::Down, Row::Out), (KeyCode::Down, Row::Key), (KeyCode::Down, Row::Key), (KeyCode::BackTab, Row::Out)] {
            press(&mut form, key);
            assert_eq!(form.row, row);
        }
        press(&mut form, KeyCode::Up);
        pick(&mut form, "container");
        assert_eq!(form.rows(), [Row::Board, Row::Out]);
        let (_, programs) = form.loaded.as_ref().unwrap();
        assert_eq!(programs.all().map(|(what, _)| what).collect::<Vec<_>>(), ["init"]);
    }

    /// A form that cannot be packed from says why and stays; Esc or Ctrl-C leaves it.
    #[test]
    fn what_is_missing_is_said_in_the_form() {
        let mut form = form();
        assert!(matches!(press(&mut form, KeyCode::Enter), Step::Stay));
        let error = form.error.clone().unwrap();
        assert!(error.starts_with("not built yet: ") && error.contains("`just binaries "), "{error}");
        assert!(matches!(press(&mut form, KeyCode::Esc), Step::Quit));
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        press(&mut form, KeyCode::Right);
        assert!(matches!(form.press(ctrl_c), Step::Quit));
    }
}
