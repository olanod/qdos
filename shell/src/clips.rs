//! What the user can do with what they selected in a field: cut, copy and paste, and select all of it; and undo, as
//! after the field was cleared. It is for a finger, in a window whose system has a keyboard of its own
//! (`Views::offer`).
//!
//! It is in the place of the app's bar (`s4_conduit::panel::bar`), which is back once nothing is selected. The bar is
//! the app's, and what stands in it then the shell's: the app is told nothing of it. Who offered it does what is
//! pressed, as the clipboard is theirs: none is read before that.

use panels::{Holds, Kept, Layout, Rect, View};
use s4_conduit::{
    s4_protocol::{CrossAlign, Document, Icon, MainAlign, Route, Value, Viewport, WidgetInstance},
    s4_rui::{self, Node, TextVariant, view},
};

use crate::{
    scene::{Level, Stand, sized},
    views::Field,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Clip {
    Undo,
    Cut,
    Copy,
    Paste,
    All,
}

impl Clip {
    /// What it is called, and the name of its icon.
    const fn says(self) -> [&'static str; 2] {
        match self {
            Clip::Undo => ["Undo", "undo"],
            Clip::Cut => ["Cut", "qdos.cut"],
            Clip::Copy => ["Copy", "copy"],
            Clip::Paste => ["Paste", "qdos.paste"],
            Clip::All => ["Select all", "qdos.select-all"],
        }
    }

    /// Those for what is in this `field`, and if there is anything to paste. What a password is doesn't get out.
    fn all(field: &Field, pastes: bool) -> Vec<Clip> {
        let (written, is_open) = (&field.written, field.holds != Holds::Secret);
        let copies = is_open && written.selected > 0;
        // That stays once all is selected, for the others to stay where they are.
        let selects = is_open && !written.text.is_empty();
        let all = [
            (Clip::Undo, is_open && field.undoes),
            (Clip::Cut, copies),
            (Clip::Copy, copies),
            (Clip::Paste, pastes),
            (Clip::All, selects),
        ];
        all.into_iter().filter_map(|(clip, is_there)| is_there.then_some(clip)).collect()
    }
}

/// What is around them, across and down, in units.
const AROUND: [f64; 2] = [0.8, 0.4];

/// One to press, its name under its icon.
fn tile(clip: Clip) -> Node<()> {
    let [name, _] = clip.says();
    // What is in this place shows largest.
    let icon = view::column().child_in("header", view::text("").icon(Icon::Copy)).expect("a name");
    let name = view::text(name).variant(TextVariant::Small).align(CrossAlign::Center);
    // All are as wide, whatever they are called.
    let tile = view::column().width_units(0.0).grow(1.0).align(CrossAlign::Center).justify(MainAlign::Center);
    tile.child(icon).child(name).build()
}

/// Gives the icons in `node` these `names`, one after the other: S4 has no words for most of them.
fn name_icons(node: &mut WidgetInstance, names: &mut impl Iterator<Item = &'static str>) {
    if let Some(icon) = node.props.get_mut("icon")
        && let Some(name) = names.next()
    {
        *icon = Value::Text(name.into());
    }
    node.children.iter_mut().for_each(|child| name_icons(child, names));
}

pub struct Clips {
    /// What the field was as they were last there.
    field: Field,
    pastes: bool,
    /// What shows, and where on the panel.
    pub all: Vec<Clip>,
    pub at: Rect,
    view: View,
}

impl Clips {
    /// Those for this `field`, `at` this place on its panel, if there are any.
    pub fn new(field: Field, pastes: bool, at: Rect) -> Option<Clips> {
        let all = Clip::all(&field, pastes);
        if all.is_empty() {
            return None;
        }
        let row = all.iter().enumerate().fold(view::row(), |row, (nth, clip)| {
            let row = if nth > 0 { row.child(view::separator()) } else { row };
            row.child(tile(*clip))
        });
        let [from, to] = at;
        let size = sized([0, 1].map(|n| (to[n] - from[n]) as u32));
        let card = view::card().body(row.grow(1.0)).build().grow(1.0).padding_x(AROUND[0]).padding_y(AROUND[1]);
        let mut root = Box::new(s4_rui::View::new(view::column().child(card)).into_protocol());
        name_icons(&mut root, &mut all.iter().map(|clip| clip.says()[1]));
        let document = Document { document: 1, route: Route::root(), revision: 1, input_ack: 0, root, focus: None };
        let view = Layout::new(&document, size).clear().draw(&mut Kept::default());
        Some(Clips { field, pastes, all, at, view })
    }

    /// The same once the field is this, and their place there: none for another field, or once nothing is selected any
    /// more, or the caret is elsewhere.
    pub fn goes_on(self, field: Field, at: Rect) -> Option<Clips> {
        let stays = field.target == self.field.target && (field.written.selected > 0 || field == self.field);
        if !stays || at == self.at && Clip::all(&field, self.pastes) == self.all {
            return stays.then_some(Clips { field, ..self });
        }
        Clips::new(field, self.pastes, at)
    }

    /// Whether they are there for what is selected, and not for the caret's place.
    pub fn are_for_text(&self) -> bool {
        self.field.written.selected > 0
    }

    /// The one that is pressed at this point of the panel, if any: between them they have all of their place.
    pub fn pressed(&self, at: [f32; 2]) -> Option<Clip> {
        let [from, to] = self.at;
        let nth = (at[0] - from[0]) / (to[0] - from[0]) * self.all.len() as f32;
        let is_on = (0..2).all(|n| (from[n]..to[n]).contains(&at[n]));
        self.all.get(nth as usize).copied().filter(|_| is_on)
    }

    /// What they look like, on `panel`.
    pub fn level(&self, panel: Stand, size: Viewport) -> Level {
        let on_panel = |at: [f32; 2]| std::array::from_fn(|n| at[n] + self.at[0][n]);
        let mut level = self.view.levels().first().cloned().unwrap_or_default();
        level.solid.iter_mut().chain(&mut level.ink).for_each(|quad| quad.rect = quad.rect.map(on_panel));
        level.rect = self.at;
        // Nothing else of the panel is covered: what it was laid out to cover isn't where that is here.
        Level { surfaces: vec![(self.at, level.height)], ..Level::new(panel, size, &level) }
    }
}
