//! The guided build: pick a board from `boards/` and a distro from `distros/`, see
//! what their image carries and whether that is built, say where the image goes and
//! which key it takes updates signed with, and pack it.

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
    distro::Distro,
    installer::{self, Build, Programs, Update},
    lock::Lock,
};

const BANNER: &str = "
  ▄█████▄ ████▄  ▄▄▄▄   ▄▄▄   ▄▄▄ ▄▄▄▄▄▄
  ██ ▄ ██ ██  ██ ██▄██ ██▀██ ██▀██  ██
  ▀█████▀ ████▀  ██▄█▀ ▀███▀ ▀███▀  ██
       ▀▀                               ";
const HELP: &str = "↑↓ move · → pick · ↵ pack · Esc quit";
/// Where the profiles are, from the repository's root.
const BOARDS: &str = "boards";
const DISTROS: &str = "distros";
/// The cargo profile of the programs packed: hardware gets `release`.
const PROFILE: &str = "release";
/// The development key pair's public half, which `just install` packs too.
const DEV_KEY: &str = "keys/dev.pub";

/// Runs the guided build; 130 if it was left without packing.
pub fn run() -> Result<ExitCode> {
    let form = Form::new(Path::new(BOARDS), Path::new(DISTROS));
    let mut form = form.map_err(|e| eyre!("{e}; run qdboot from the repository's root"))?;
    let packed = ratatui::run(|terminal| -> Result<Option<Choice>> {
        let Some(choice) = form.run(terminal)? else {
            return Ok(None);
        };
        let (cargo_profile, bundle_pub) = (PROFILE.into(), choice.bundle_pub);
        // The screen is the form's.
        let build = Build { cargo_profile, bundle_pub, signing: None, say: |_| () };
        let mut report = |update| terminal.draw(|frame| progress(frame, &update)).map(drop);
        build.install(&choice.board, &choice.distro, &choice.out, &mut report)?;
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
    board: PathBuf,
    distro: PathBuf,
    out: PathBuf,
    bundle_pub: Option<[u8; bundle::PUBLIC_KEY]>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Row {
    Board,
    Distro,
    Out,
    Key,
}

/// The profiles in a directory, one of them picked.
struct Profiles {
    /// What they are, as the form labels them.
    label: &'static str,
    dir: PathBuf,
    names: Vec<String>,
    picked: usize,
}

impl Profiles {
    /// Those in `dir`, of which there must be one.
    fn new(label: &'static str, dir: &Path) -> Result<Profiles> {
        let names = board::names(dir)?;
        if names.is_empty() {
            return Err(eyre!("{}: no profiles", dir.display()));
        }
        Ok(Profiles { label, dir: dir.into(), names, picked: 0 })
    }

    fn name(&self) -> &str {
        &self.names[self.picked]
    }

    fn path(&self) -> PathBuf {
        self.dir.join(format!("{}.toml", self.name()))
    }

    /// Their row of the form, which shows the one picked.
    fn draw(&self, frame: &mut Frame, area: Rect) {
        let mut name = TextState::new().with_value(self.name().to_owned());
        TextPrompt::new(self.label.into()).draw(frame, area, &mut name);
    }
}

/// What a key press leads to.
enum Step {
    Stay,
    Quit,
    Pack(Choice),
}

struct Form {
    boards: Profiles,
    distros: Profiles,
    /// The board's profile and what the image carries, or why they cannot be read.
    loaded: Result<(Board, Programs), String>,
    out: TextState<'static>,
    key: TextState<'static>,
    row: Row,
    /// The list of the row's profiles, while one is being picked.
    picking: Option<ListState>,
    /// Why the last try to pack did not start.
    error: Option<String>,
}

impl Form {
    /// A form on the board profiles in `boards` and the distro profiles in `distros`,
    /// of each of which there must be one.
    fn new(boards: &Path, distros: &Path) -> Result<Form> {
        let mut form = Form {
            boards: Profiles::new("Board", boards)?,
            distros: Profiles::new("Distro", distros)?,
            loaded: Err(String::new()),
            out: TextState::new().with_value("out"),
            key: TextState::new().with_value(DEV_KEY),
            row: Row::Board,
            picking: None,
            error: None,
        };
        form.load();
        Ok(form)
    }

    /// Loads the board and distro picked.
    fn load(&mut self) {
        let (profile, distro_profile) = (self.boards.path(), self.distros.path());
        let distro = Distro::load(&distro_profile).map_err(|e| e.to_string());
        self.loaded = Board::load(&profile).map_err(|e| e.to_string()).and_then(|board| {
            let programs = Programs::of(&board, &distro?, PROFILE)
                .map_err(|e| format!("{} with {}: {e}", profile.display(), distro_profile.display()))?;
            Ok((board, programs))
        });
    }

    /// The profiles the row picks from, if it picks.
    fn profiles(&mut self, row: Row) -> Option<&mut Profiles> {
        match row {
            Row::Board => Some(&mut self.boards),
            Row::Distro => Some(&mut self.distros),
            Row::Out | Row::Key => None,
        }
    }

    /// The rows the board asks for: the update key only for a board that boots an
    /// image, which an update replaces.
    fn rows(&self) -> Vec<Row> {
        let boots = matches!(&self.loaded, Ok((board, _)) if board.boot.is_some());
        [Row::Board, Row::Distro, Row::Out].into_iter().chain(boots.then_some(Row::Key)).collect()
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
                    let selected = list.selected();
                    self.picking = None;
                    if let Some(profiles) = self.profiles(self.row) {
                        profiles.picked = selected.unwrap_or(profiles.picked).min(profiles.names.len() - 1);
                    }
                    self.load();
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
            KeyCode::Right | KeyCode::Char(' ') if let Some(profiles) = self.profiles(self.row) => {
                self.picking = Some(ListState::default().with_selected(Some(profiles.picked)));
            }
            _ => match self.row {
                Row::Board | Row::Distro => {}
                Row::Out => self.out.handle_key_event(event),
                Row::Key => self.key.handle_key_event(event),
            },
        }
        Step::Stay
    }

    /// The form's values, if the image can be packed from them, as their files are now.
    fn check(&mut self) -> Result<Choice, String> {
        self.load();
        let (board, programs) = self.loaded.as_ref().map_err(Clone::clone)?;
        let profile = self.boards.path();
        programs.check(self.boards.name(), PROFILE, self.distros.name()).map_err(|e| e.to_string())?;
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
        let name = format!("{} with {}", self.boards.name(), self.distros.name());
        Ok(Choice { name, board: profile, distro: self.distros.path(), out: out.into(), bundle_pub })
    }

    fn render(&mut self, frame: &mut Frame) {
        let area = content(frame, "Pack qdOS for a board");
        let rows = self.rows();
        let mut lines = Vec::new();
        match &self.loaded {
            Ok((_, programs)) => {
                let (board, distro) = (self.boards.name(), self.distros.name());
                lines.push(Line::from(format!("Packs, as `just binaries {board} {PROFILE} {distro}` builds them:")));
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
                Row::Board => self.boards.draw(frame, *area),
                Row::Distro => self.distros.draw(frame, *area),
                Row::Out => text_row(frame, *area, "Out dir (emptied first)", &mut self.out, selected),
                Row::Key => text_row(frame, *area, "Update key", &mut self.key, selected),
            }
            if selected {
                frame.buffer_mut().set_style(*area, Style::new().bg(Color::DarkGray));
            }
        }
        frame.render_widget(Text::from(lines), rest);

        if let Some(list) = &mut self.picking {
            let profiles = match self.row {
                Row::Distro => &self.distros,
                _ => &self.boards,
            };
            // At the row it picks for.
            let above = rows.iter().position(|row| *row == self.row).unwrap_or(0) as u16;
            let height = profiles.names.len() as u16 + 2;
            let popup = Rect::new(
                area.x + 15,
                area.y + above.min(area.height),
                24.min(area.width.saturating_sub(15)),
                height.min(area.height.saturating_sub(above)),
            );
            frame.render_widget(Clear, popup);
            let list_widget = List::new(profiles.names.iter().map(String::as_str))
                .block(Block::bordered().title(profiles.label))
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

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    /// A form on the committed profiles. Run from the crate's directory, it finds
    /// nothing built.
    fn form() -> Form {
        Form::new(&root().join("boards"), &root().join("distros")).unwrap()
    }

    /// Picks `name` from the list of the row's profiles.
    fn pick(form: &mut Form, name: &str) {
        press(form, KeyCode::Right);
        let profiles = form.profiles(form.row).unwrap();
        let steps = profiles.names.iter().position(|n| n == name).unwrap() as isize - profiles.picked as isize;
        for _ in 0..steps.unsigned_abs() {
            press(form, if steps > 0 { KeyCode::Down } else { KeyCode::Up });
        }
        press(form, KeyCode::Enter);
        assert_eq!(form.profiles(form.row).unwrap().name(), name);
    }

    /// What the image of the board and distro picked carries.
    fn carried(form: &Form) -> Vec<&str> {
        let (_, programs) = form.loaded.as_ref().unwrap();
        programs.all().map(|(what, _)| what).collect()
    }

    /// Picking a board from the list shows the rows and programs it asks for: the
    /// container takes no update key.
    #[test]
    fn a_board_asks_for_what_its_image_carries() {
        let mut form = form();
        pick(&mut form, "qemu-x86-mcu");
        press(&mut form, KeyCode::Down);
        pick(&mut form, "dev");
        assert_eq!(form.rows(), [Row::Board, Row::Distro, Row::Out, Row::Key]);
        assert_eq!(carried(&form), ["init", "apps/test", "companion", "MCU firmware"]);

        for (key, row) in [(KeyCode::Down, Row::Out), (KeyCode::Down, Row::Key), (KeyCode::Down, Row::Key), (KeyCode::BackTab, Row::Out)] {
            press(&mut form, key);
            assert_eq!(form.row, row);
        }
        press(&mut form, KeyCode::Up);
        press(&mut form, KeyCode::Up);
        pick(&mut form, "container");
        assert_eq!(form.rows(), [Row::Board, Row::Distro, Row::Out]);
        assert_eq!(carried(&form), ["init", "apps/test"]);
    }

    /// A distro is picked as a board is, and the image carries its programs.
    #[test]
    fn a_distro_is_picked_as_a_board_is() {
        let mut form = form();
        pick(&mut form, "qemu-x86");
        press(&mut form, KeyCode::Down);
        pick(&mut form, "bare");
        assert_eq!(carried(&form), ["init", "companion"]);
        pick(&mut form, "dev");
        assert_eq!(carried(&form), ["init", "apps/test", "companion"]);
        assert_eq!(form.boards.name(), "qemu-x86");

        // The list of distros is drawn at its row, over the form.
        press(&mut form, KeyCode::Right);
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 24)).unwrap();
        terminal.draw(|frame| form.render(frame)).unwrap();
        let cells = terminal.backend().buffer().content();
        let lines: Vec<String> = cells.chunks(90).map(|row| row.iter().map(|c| c.symbol()).collect()).collect();
        let at = |text: &str| lines.iter().position(|line| line.contains(text));
        assert_eq!(at("┌Distro"), at("Distro › dev"), "{lines:#?}");
        assert!(at("› dev").is_some(), "{lines:#?}");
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
