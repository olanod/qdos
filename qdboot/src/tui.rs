use std::iter::repeat_n;
use std::ops::Bound;
use std::path::Path;
use std::{
    collections::BTreeMap,
    sync::mpsc::{Receiver, SyncSender},
};

use color_eyre::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    layout::{Constraint, Flex, Layout, Rect},
    style::Stylize,
    text::{Line, Text},
};
use tui_prompts::{Prompt, State, Status, TextPrompt, TextState};

use crate::installer::Update;

const BANNER: &str = "
  ▄█████▄ ████▄  ▄▄▄▄   ▄▄▄   ▄▄▄ ▄▄▄▄▄▄ 
  ██ ▄ ██ ██  ██ ██▄██ ██▀██ ██▀██  ██   
  ▀█████▀ ████▀  ██▄█▀ ▀███▀ ▀███▀  ██   
       ▀▀                                ";
const MSG: &str = "Install QDos into the output directory [↵]";

pub type Fields = BTreeMap<&'static str, String>;

pub struct App {
    fields: BTreeMap<&'static str, TextState<'static>>,
    selected: &'static str,
    configuring: bool,
    cancelled: bool,
    chan_installer_updates: Receiver<Update>,
    chan_start: SyncSender<Fields>,
}

impl App {
    pub fn new(
        installer_updates: Receiver<Update>,
        defaults: impl IntoIterator<Item = (&'static str, String)>,
    ) -> (Self, Receiver<Fields>) {
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        let fields = defaults
            .into_iter()
            .map(|(k, v)| (k, TextState::new().with_value(v).with_status(Status::Done)))
            .collect::<BTreeMap<_, _>>();
        let selected = *fields.first_key_value().unwrap().0;
        (
            Self {
                fields,
                selected,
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
            self.selected_field().focus();
            terminal.draw(|frame| self.render_form(frame))?;

            if let Event::Key(event) = event::read()? {
                self.handle_key_events(event)?;
            }
        }
        if self.cancelled {
            return Ok(());
        }
        let t = self
            .fields
            .iter()
            .map(|(k, v)| (*k, v.value().to_string()))
            .collect();
        self.chan_start.send(t)?;
        while let Ok(update) = self.chan_installer_updates.recv() {
            let (action, path) = match update {
                Update::BootFile(path) => ("Adding to boot", path),
                Update::File(path) => ("Installing", path),
                Update::Ignored(path) => ("Skipping", path),
            };
            terminal.draw(|frame| self.render_install(frame, action, &path))?;
        }
        Ok(())
    }

    fn selected_field(&mut self) -> &mut TextState<'static> {
        self.fields.get_mut(self.selected).unwrap()
    }
    fn next_field(&mut self) -> Option<(&'static str, &mut TextState<'static>)> {
        self.fields
            .range_mut::<&'static str, _>((Bound::Excluded(self.selected), Bound::Unbounded))
            .next()
            .map(|(k, v)| (*k, v))
    }
    fn prev_field(&mut self) -> Option<(&'static str, &mut TextState<'static>)> {
        self.fields
            .range_mut::<&'static str, _>((Bound::Unbounded, Bound::Excluded(self.selected)))
            .next_back()
            .map(|(k, v)| (*k, v))
    }

    fn handle_key_events(&mut self, event: KeyEvent) -> Result<()> {
        match (event.code, event.modifiers) {
            (KeyCode::Up, _) | (KeyCode::BackTab, KeyModifiers::SHIFT) => {
                if let Some((key, _)) = self.prev_field() {
                    self.selected = key;
                }
            }
            (KeyCode::Down, _) | (KeyCode::Tab, KeyModifiers::NONE) => {
                if let Some((key, _)) = self.next_field() {
                    self.selected = key;
                }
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
                self.selected_field().handle_key_event(event);
            }
        };
        Ok(())
    }

    fn render_form(&mut self, frame: &mut ratatui::Frame) {
        let areas = self.render_common(frame, self.fields.len());
        debug_assert_eq!(areas.len(), self.fields.len());
        for (i, (label, field)) in self.fields.iter_mut().enumerate() {
            TextPrompt::from(*label).draw(frame, areas[i], field);
        }
    }

    fn render_install(&mut self, frame: &mut ratatui::Frame, action: &str, path: &Path) {
        let area = self.render_common(frame, 1).into_iter().next().unwrap();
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

    fn render_common(&mut self, frame: &mut ratatui::Frame, lines: usize) -> Vec<Rect> {
        // horizontal layout for centering
        let [_, main, _] = Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Min(45),
            Constraint::Fill(1),
        ])
        .areas(frame.area());
        let constraints = [Constraint::Length(4), Constraint::Length(2)] // banner and text
            .into_iter()
            .chain(repeat_n(Constraint::Length(1), lines));
        let areas = Layout::vertical(constraints)
            .flex(Flex::Center)
            .horizontal_margin(1)
            .split(main);

        frame.render_widget(Text::raw(BANNER), areas[0]);
        frame.render_widget(MSG, areas[1]);
        areas[2..].to_vec()
    }
}
