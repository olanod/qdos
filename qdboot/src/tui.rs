use std::sync::mpsc::{Receiver, SyncSender};

use color_eyre::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    layout::{Constraint, Flex, Layout},
    text::Text,
};
use tui_prompts::{Prompt, State, TextPrompt, TextState};

use crate::installer::Update;

const BANNER: &str = "
▄█████▄ ████▄  ▄▄▄▄   ▄▄▄   ▄▄▄ ▄▄▄▄▄▄ 
██ ▄ ██ ██  ██ ██▄██ ██▀██ ██▀██  ██   
▀█████▀ ████▀  ██▄█▀ ▀███▀ ▀███▀  ██   
     ▀▀                                ";
const MSG: &str = "Bootstrap tool for QDos installations";

#[derive(Debug, Default, Copy, Clone, Ord, Eq, PartialEq, PartialOrd, strum::Display)]
#[repr(u8)]
pub enum Field {
    #[default]
    Username,
    Hostname,
}

pub struct App {
    configuring: bool,
    cancelled: bool,
    selected: Field,
    fields: [TextState<'static>; Field::len() as usize],
    installer_updates: Receiver<Update>,
    start: SyncSender<()>,
}

impl App {
    pub fn new(installer_updates: Receiver<Update>) -> (Self, Receiver<()>) {
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        let fields = Default::default();
        (
            Self {
                configuring: true,
                cancelled: false,
                selected: Field::default(),
                fields,
                installer_updates,
                start: tx,
            },
            rx,
        )
    }

    pub fn run(&mut self, terminal: &mut ratatui::DefaultTerminal) -> Result<()> {
        while self.configuring {
            // some updates to widgets based on app state
            self.selected_field().focus();

            terminal.draw(|frame| self.render(frame, false))?;

            if let Event::Key(event) = event::read()? {
                self.handle_key_events(event)?;
            }
        }
        if self.cancelled {
            return Ok(());
        }
        self.start.send(())?;
        while let Ok(update) = self.installer_updates.recv() {
            let (msg, path) = match update {
                Update::BootFile(path) => ("Adding boot file", path),
                Update::CpioFile(path) => ("Installing RamDisk file", path),
                Update::Ignored(path) => ("Skipping", path),
            };
            terminal.draw(|frame| self.render(frame, true))?;
        }
        Ok(())
    }

    fn handle_key_events(&mut self, event: KeyEvent) -> Result<()> {
        match (event.code, event.modifiers) {
            (KeyCode::Up, _) | (KeyCode::BackTab, KeyModifiers::SHIFT) => {
                self.focus_prev();
            }
            (KeyCode::Down, _) | (KeyCode::Tab, KeyModifiers::NONE) => {
                self.focus_next();
            }
            (KeyCode::Esc, _) => {
                self.configuring = false;
                self.cancelled = true;
            }
            _ => {
                self.selected_field().handle_key_event(event);
            }
        };
        Ok(())
    }

    fn render(&mut self, frame: &mut ratatui::Frame, configured: bool) {
        // horizontal layout for centering
        let [_, main, _] = Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Min(50),
            Constraint::Fill(1),
        ])
        .areas(frame.area());
        let constraints = [Constraint::Length(4), Constraint::Length(2)] // banner and text
            .into_iter()
            .chain([Constraint::Length(1); Field::len() as usize]); // 1 row per field
        let layout_areas = Layout::vertical(constraints)
            .flex(Flex::Center)
            .horizontal_margin(1)
            .areas::<{ 2 + Field::len() as usize }>(main);

        // draw widgets
        frame.render_widget(Text::raw(BANNER), layout_areas[0]);
        frame.render_widget(MSG, layout_areas[1]);
        for (i, area) in layout_areas[2..].iter().enumerate() {
            let state = self.get_nth_field(i);
            TextPrompt::from(format!("{}", Field::from_index(i))).draw(frame, *area, state);
        }
    }
}

impl App {
    fn get_nth_field(&mut self, n: usize) -> &mut TextState<'static> {
        self.fields.get_mut(n).expect("Field exists")
    }

    fn selected_field(&mut self) -> &mut TextState<'static> {
        self.get_nth_field(self.selected as usize)
    }

    fn focus_next(&mut self) {
        self.selected_field().blur();
        self.selected = self.selected.next();
    }
    fn focus_prev(&mut self) {
        self.selected_field().blur();
        self.selected = self.selected.prev();
    }
}

impl Field {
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
