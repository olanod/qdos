use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, SyncSender},
};

use color_eyre::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    layout::{Constraint, Flex, Layout, Rect},
    style::Stylize,
    text::{Line, Text},
};
use tui_prompts::{Prompt, State, TextPrompt, TextState};

use crate::installer::Update;

const BANNER: &str = "
▄█████▄ ████▄  ▄▄▄▄   ▄▄▄   ▄▄▄ ▄▄▄▄▄▄ 
██ ▄ ██ ██  ██ ██▄██ ██▀██ ██▀██  ██   
▀█████▀ ████▀  ██▄█▀ ▀███▀ ▀███▀  ██   
     ▀▀                                ";
const MSG: &str = "Bootstrap tool for QDos installations";

pub struct Defaults {
    pub out_dir: &'static str,
    pub username: &'static str,
    pub hostname: &'static str,
}

#[derive(Debug, Copy, Clone, Ord, Eq, PartialEq, PartialOrd, strum::Display)]
#[repr(u8)]
pub enum Input {
    Username,
    Hostname,
}

pub struct App {
    fields: Fields,
    def: Defaults,
    configuring: bool,
    cancelled: bool,
    chan_installer_updates: Receiver<Update>,
    chan_start: SyncSender<PathBuf>,
}

impl App {
    pub fn new(
        installer_updates: Receiver<Update>,
        defaults: Defaults,
    ) -> (Self, Receiver<PathBuf>) {
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        let fields = Fields::new();
        (
            Self {
                fields,
                def: defaults,
                configuring: true,
                cancelled: false,
                chan_installer_updates: installer_updates,
                chan_start: tx,
            },
            rx,
        )
    }

    pub fn run(&mut self, terminal: &mut ratatui::DefaultTerminal) -> Result<()> {
        while self.configuring {
            self.fields.get_selected().focus();

            terminal.draw(|frame| self.render_form(frame))?;

            if let Event::Key(event) = event::read()? {
                self.handle_key_events(event)?;
            }
        }
        if self.cancelled {
            return Ok(());
        }
        self.chan_start.send(self.def.out_dir.into())?;
        while let Ok(update) = self.chan_installer_updates.recv() {
            let (action, path) = match update {
                Update::BootFile(path) => ("Adding to boot", path),
                Update::CpioFile(path) => ("Installing", path),
                Update::Ignored(path) => ("Skipping", path),
            };
            terminal.draw(|frame| self.render_install(frame, action, &path))?;
        }
        Ok(())
    }

    fn handle_key_events(&mut self, event: KeyEvent) -> Result<()> {
        match (event.code, event.modifiers) {
            (KeyCode::Up, _) | (KeyCode::BackTab, KeyModifiers::SHIFT) => {
                self.fields.focus_prev();
            }
            (KeyCode::Down, _) | (KeyCode::Tab, KeyModifiers::NONE) => {
                self.fields.focus_next();
            }
            (KeyCode::Esc, _) => {
                self.configuring = false;
                self.cancelled = true;
            }
            (KeyCode::Enter, _) => {
                self.configuring = false;
                self.cancelled = false;
            }
            _ => {
                self.fields.get_selected().handle_key_event(event);
            }
        };
        Ok(())
    }

    fn render_form(&mut self, frame: &mut ratatui::Frame) {
        let areas = self.render_common::<{ Input::len() as usize }>(frame);
        for (i, area) in areas.into_iter().enumerate() {
            let state = self.fields.get_nth(i);
            TextPrompt::from(format!("{}", Input::from_index(i))).draw(frame, area, state);
        }
    }

    fn render_install(&mut self, frame: &mut ratatui::Frame, action: &str, path: &Path) {
        let area = self.render_common::<1>(frame).into_iter().next().unwrap();
        let path = path.to_string_lossy();
        let path_witdth = area.width as usize - action.len() - 3;
        let path = path
            .char_indices()
            .nth_back(path_witdth)
            .map_or(path.as_ref(), |(i, _)| &path[i..]);

        let mut txt = Line::from(" ");
        txt.push_span(action.bold());
        txt.push_span(": ");
        txt.push_span(path.italic());
        frame.render_widget(txt, area);
    }

    fn render_common<const CONTENT_ROWS: usize>(
        &mut self,
        frame: &mut ratatui::Frame,
    ) -> [Rect; CONTENT_ROWS]
    where
        [(); 2 + CONTENT_ROWS]:,
    {
        // horizontal layout for centering
        let [_, main, _] = Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Min(50),
            Constraint::Fill(1),
        ])
        .areas(frame.area());
        let constraints = [Constraint::Length(4), Constraint::Length(2)] // banner and text
            .into_iter()
            .chain([Constraint::Length(1); CONTENT_ROWS]);
        let areas = Layout::vertical(constraints)
            .flex(Flex::Center)
            .horizontal_margin(1)
            .areas::<{ 2 + CONTENT_ROWS }>(main);
        let (banner_area, content) = areas.rsplit_array_ref::<CONTENT_ROWS>();

        frame.render_widget(Text::raw(BANNER), banner_area[0]);
        frame.render_widget(MSG, banner_area[1]);
        *content
    }
}

struct Fields {
    pub selected: Input,
    inputs: [TextState<'static>; Input::len() as usize],
}
impl Fields {
    fn new() -> Self {
        let inputs = Default::default();
        Self {
            selected: Self::first(),
            inputs,
        }
    }

    fn first() -> Input {
        Input::from_index(0)
    }

    fn get_nth(&mut self, n: usize) -> &mut TextState<'static> {
        self.inputs.get_mut(n).expect("Field exists")
    }

    fn get_selected(&mut self) -> &mut TextState<'static> {
        self.get_nth(self.selected as usize)
    }

    fn focus_next(&mut self) {
        self.get_selected().blur();
        self.selected = self.selected.next();
    }
    fn focus_prev(&mut self) {
        self.get_selected().blur();
        self.selected = self.selected.prev();
    }
}

impl Input {
    fn from_index(mut n: usize) -> Self {
        n = n.min(Self::len() as usize - 1);
        unsafe { std::mem::transmute(n as u8) }
    }
    #[inline]
    fn index(&self) -> u8 {
        *self as u8
    }
    fn prev(&self) -> Self {
        let n = self.index().saturating_sub(1);
        unsafe { std::mem::transmute(n) }
    }
    fn next(&self) -> Self {
        let n = self.index().saturating_add(1).min(Self::len() - 1);
        unsafe { std::mem::transmute(n) }
    }
    const fn len() -> u8 {
        std::mem::variant_count::<Self>() as u8 // Not going to create more that 2^8 variants
    }
}
