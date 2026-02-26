use std::path::Path;
use std::{
    collections::BTreeMap,
    sync::mpsc::{Receiver, SyncSender},
};

use color_eyre::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::HorizontalAlignment::Right;
use ratatui::prelude::Buffer;
use ratatui::style::{Color, Style};
use ratatui::widgets::{Block, Clear, StatefulWidget, Widget};
use ratatui::{
    layout::{Constraint, Flex, Layout, Rect},
    style::Stylize,
    text::{Line, Text},
};
use strum::{AsRefStr, EnumCount, VariantArray};
use tui_prompts::{State, Status, TextPrompt, TextState};
use tui_widget_list::{ListBuilder, ListState, ListView};

use crate::installer::Update;
use crate::target::Target;

const BANNER: &str = "
  ▄█████▄ ████▄  ▄▄▄▄   ▄▄▄   ▄▄▄ ▄▄▄▄▄▄ 
  ██ ▄ ██ ██  ██ ██▄██ ██▀██ ██▀██  ██   
  ▀█████▀ ████▀  ██▄█▀ ▀███▀ ▀███▀  ██   
       ▀▀                                ";
const MSG: &str = "Install QDos into the output directory [↵]";

pub type Fields = BTreeMap<Field, String>;
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Eq, Ord, EnumCount, AsRefStr)]
pub enum Field {
    Target,
    #[strum(serialize = "Out dir")]
    OutDir,
    User,
}

pub struct App {
    form: ConfigForm,
    cancelled: bool,
    chan_installer_updates: Receiver<Update>,
    chan_start: SyncSender<Fields>,
}

pub enum ExitStatus {
    Cancelled,
    Done,
}

impl App {
    pub fn new(chan_installer_updates: Receiver<Update>) -> (Self, Receiver<Fields>) {
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        (
            Self {
                form: ConfigForm::new(),
                cancelled: false,
                chan_installer_updates,
                chan_start: tx,
            },
            rx,
        )
    }

    pub fn run(&mut self, terminal: &mut ratatui::DefaultTerminal) -> Result<ExitStatus> {
        while !self.form.done && !self.cancelled {
            terminal.draw(|frame| self.render_form(frame))?;
            if let Event::Key(event) = event::read()? {
                self.handle_key_events(event);
            }
        }
        if self.cancelled {
            return Ok(ExitStatus::Cancelled);
        }
        self.chan_start.send(self.form.to_fields())?;

        while let Ok(update) = self.chan_installer_updates.recv() {
            let (action, path) = match update {
                Update::BootFile(path) => ("Adding to boot", path),
                Update::File(path) => ("Installing", path),
                Update::Ignored(path) => ("Skipping", path),
            };
            terminal.draw(|frame| self.render_install(frame, action, &path))?;
        }
        Ok(ExitStatus::Done)
    }

    fn handle_key_events(&mut self, event: KeyEvent) {
        if matches!(event.code, KeyCode::Esc) {
            self.cancelled = true;
        } else {
            self.form.handle_key_event(event);
        }
    }

    fn render_form(&mut self, frame: &mut ratatui::Frame) {
        let area = self.render_header_get_content_area(frame);
        self.form.render(area, frame.buffer_mut());
    }

    fn render_install(&mut self, frame: &mut ratatui::Frame, action: &str, path: &Path) {
        let area = self.render_header_get_content_area(frame);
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

    fn render_header_get_content_area(&mut self, frame: &mut ratatui::Frame) -> Rect {
        // horizontal layout for centering
        let [_, main, _] = Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Min(45),
            Constraint::Fill(1),
        ])
        .areas(frame.area());
        let constraints = [
            Constraint::Length(4),                   // banner
            Constraint::Length(2),                   // message
            Constraint::Length(Field::COUNT as u16), // form
        ];
        let areas = Layout::vertical(constraints)
            .flex(Flex::Center)
            .horizontal_margin(1)
            .areas::<3>(main);

        frame.render_widget(Text::raw(BANNER), areas[0]);
        frame.render_widget(MSG, areas[1]);
        areas[2]
    }
}

struct ConfigForm {
    done: bool,
    fields: BTreeMap<Field, TextState<'static>>,
    field_list: ListState,
    target_list: ListState,
}

impl ConfigForm {
    const DEFAULT_OUT_DIR: &'static str = "./out";
    const DEFAULT_USER: &'static str = "user";

    fn new() -> Self {
        let target = Target::default();
        let fields = BTreeMap::from([
            (
                Field::Target,
                TextState::new().with_value(target.as_ref().to_string()),
            ),
            (
                Field::OutDir,
                TextState::new().with_value(Self::DEFAULT_OUT_DIR),
            ),
            (Field::User, TextState::new().with_value(Self::DEFAULT_USER)),
        ]);
        let mut field_list = ListState::default();
        field_list.select(Some(0));
        Self {
            done: false,
            fields,
            field_list,
            target_list: ListState::default(),
        }
    }

    fn to_fields(&self) -> Fields {
        self.fields
            .iter()
            .map(|(f, v)| (*f, v.value().to_string()))
            .collect()
    }

    fn selected(&mut self) -> (&Field, &mut TextState<'static>) {
        self.field_list
            .selected
            .and_then(|n| self.fields.iter_mut().nth(n))
            .unwrap()
    }

    fn handle_key_event(&mut self, event: KeyEvent) {
        let selecting_target = self.target_list.selected.is_some();
        let (selected_field, selected_prompt) = self.selected();

        match (event.code, event.modifiers) {
            (KeyCode::Up, _) | (KeyCode::Tab, KeyModifiers::SHIFT) => {
                if selecting_target {
                    self.target_list.previous();
                } else {
                    selected_prompt.blur();
                    self.field_list.previous();
                }
            }
            (KeyCode::Down, _) | (KeyCode::Tab, KeyModifiers::NONE) => {
                if selecting_target {
                    self.target_list.next();
                } else {
                    selected_prompt.blur();
                    self.field_list.next();
                }
            }
            (KeyCode::Right, _) => {
                if selected_prompt.is_focused() {
                    selected_prompt.handle_key_event(event);
                } else {
                    selected_prompt.focus();
                    if matches!(selected_field, Field::Target) {
                        self.target_list.select(Some(0));
                    }
                }
            }
            (KeyCode::Enter, _) => {
                if selecting_target {
                    self.target_list.select(None);
                } else {
                    self.done = true;
                }
            }
            (_, _) => {
                if selected_prompt.is_focused() && !matches!(selected_field, Field::Target) {
                    selected_prompt.handle_key_event(event);
                }
            }
        }
    }
}

impl Widget for &mut ConfigForm {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let list = ListView::new(
            ListBuilder::new(|cx| {
                let (field, value) = self.fields.iter().nth(cx.index).expect("valid field");
                let item = if matches!(field, Field::Target) {
                    let selector = self.target_list.selected.map(|_| self.target_list.clone());
                    ListItem::Select(*field, value.clone(), cx.is_selected, selector)
                } else {
                    ListItem::Text(*field, value.clone(), cx.is_selected)
                };
                (item, 1)
            }),
            3,
        );
        list.render(area, buf, &mut self.field_list);
    }
}

enum ListItem {
    Select(Field, TextState<'static>, bool, Option<ListState>),
    Text(Field, TextState<'static>, bool),
}
impl Widget for ListItem {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let (field, mut prompt, selected, maybe_selector) = match self {
            ListItem::Select(l, v, s, ls) => (l, v, s, ls),
            ListItem::Text(l, v, s) => (l, v, s, None),
        };
        if prompt.is_empty() {
            prompt = prompt.with_status(Status::Aborted);
        } else {
            prompt = prompt.with_status(Status::Done);
        }
        TextPrompt::new(field.as_ref().into()).render(area, buf, &mut prompt);

        if selected {
            Text::raw("⮕ ").alignment(Right).render(area, buf);
            let style = Style::new().bg(Color::DarkGray).fg(Color::White);
            buf.set_style(area, style);

            if prompt.is_focused() {
                let (x, y) = prompt.cursor();
                if let Some(mut list) = maybe_selector {
                    let n_targets = Target::VARIANTS.len();
                    let area = Rect::new(x, y, 20, n_targets as u16 + 2);
                    Clear.render(area, buf);

                    ListView::new(
                        ListBuilder::new(|cx| {
                            let s = format!(
                                "{} {}",
                                Target::VARIANTS[cx.index].as_ref(),
                                if cx.is_selected { "🠸" } else { "" },
                            );
                            (s, 1)
                        }),
                        n_targets,
                    )
                    .block(Block::bordered().bg(Color::Gray).fg(Color::White))
                    // NOTE underlying text from the TextPrompt is overwritting the targets content
                    .render(area, buf, &mut list);
                } else {
                    let rect = Rect::new(x, y, 1, 1);
                    buf.set_style(rect, Style::new().reversed().slow_blink());
                };
            }
        }
    }
}
