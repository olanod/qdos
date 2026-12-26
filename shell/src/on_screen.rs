//! The small view that an app shows on the screen of a thing in its world: laid out by itself. Only its buttons can be
//! pressed, by a look and a press.

use std::{
    mem,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use panels::{Kept, Layout, Rect, Target, View};
use s4_conduit::{
    Client, Drawing,
    s4_protocol::{
        CORE_MAJOR, Document, Identifier, InteractionSpec, LayoutSpec, MainAlign, NodeId, TypeRef, UiEvent,
        WidgetInstance,
    },
};

use crate::{
    gpu::{Glass, Looked, Small},
    things::Stands,
    views::HELD,
};

pub struct OnScreen {
    /// The thing's.
    node: NodeId,
    glass: Glass,
    document: Document,
    /// What of the app's this was laid out from.
    drawing: Drawing,
    layout: Layout,
    view: View,
    /// That, as the frames have it.
    pub small: Arc<Small>,
    kept: Kept,
    /// Where the user looks on it, if they do: on this one, or on another that a frame showed.
    looks: Option<Looked>,
    /// When what is pressed comes up.
    pub comes_up: Option<Instant>,
}

impl OnScreen {
    /// The view that shows on a screen in `client`'s world, whose things these are, after this `last` one.
    pub fn of(last: Option<OnScreen>, client: &Client, stands: &Stands) -> Option<OnScreen> {
        let ((node, glass, view), drawing) = (stands.screen()?, client.drawing()?);
        let app = client.documents().document()?;
        // In the middle, up and down, and around it the app's commands.
        let interaction = InteractionSpec { commands: app.root.interaction.commands.clone(), ..Default::default() };
        let layout = LayoutSpec { justify: Some(MainAlign::Center), ..LayoutSpec::default() };
        let column = TypeRef::new(Identifier::new("s4.column").ok()?, CORE_MAJOR).ok()?;
        let root = Box::new(WidgetInstance {
            interaction,
            layout,
            children: vec![view.clone()],
            ..WidgetInstance::leaf(app.root.id, column)
        });
        let mut last = last.filter(|last| last.is_on(stands));
        if let Some(last) = last.take_if(|last| last.document.root == root) {
            return Some(OnScreen { drawing, ..last });
        }
        let document = Document { root, focus: None, ..app.clone() };
        let layout = Layout::new(&document, glass.room()).clear();
        let mut kept = last.as_mut().map(|last| mem::take(&mut last.kept)).unwrap_or_default();
        let view = layout.draw(&mut kept);
        // Who presses may see the last one yet. That is as good if it has the same buttons at the same places.
        let last = last.as_ref();
        let same = last.filter(|last| last.buttons().eq(buttons(&document, &layout, &view)));
        static ALL: AtomicU64 = AtomicU64::new(0);
        let nth = same.map_or_else(|| ALL.fetch_add(1, Ordering::Relaxed), |last| last.small.nth);
        let small = Arc::new(Small::new(node, glass.clone(), nth, view.levels()));
        let (looks, comes_up) = last.map_or((None, None), |last| (last.looks, last.comes_up));
        Some(OnScreen { node, glass: glass.clone(), document, drawing, layout, view, small, kept, looks, comes_up })
    }

    /// Whether it is on the screen that is to show a view, of these things.
    pub fn is_on(&self, stands: &Stands) -> bool {
        stands.screen().is_some_and(|(node, glass, _)| (node, glass) == (self.node, &self.glass))
    }

    /// The user looks there, or no more.
    pub fn look(&mut self, at: Option<Looked>) {
        self.looks = at;
    }

    /// Presses the button that the user looks at by `now`: what to send the app, and of which drawing that is.
    pub fn press(&mut self, now: Instant) -> Option<(UiEvent, Drawing)> {
        let on = self.on()?;
        self.kept.release();
        let event = self.layout.select(&self.view, &mut self.kept, Some(on));
        // No key goes here. The mark of the focus would be there for a moment, and hide what is behind a large button.
        self.kept.focus_on(None);
        self.comes_up = self.kept.pressed().map(|_| now + HELD);
        Some((event?, self.drawing))
    }

    /// Lets what was pressed come up again.
    pub fn come_up(&mut self) {
        self.comes_up = None;
        self.kept.release();
    }

    /// Draws it again if it changed: whether it did.
    pub fn draws(&mut self) -> bool {
        let changed = self.kept.changed();
        if changed {
            self.view = self.layout.draw(&mut self.kept);
            self.small = Arc::new(Small::new(self.node, self.glass.clone(), self.small.nth, self.view.levels()));
        }
        changed
    }

    /// The button that a press is for: the one looked at, or the only one if the user looks beside all there is to
    /// press.
    fn on(&self) -> Option<Target> {
        let looks = self.looks.filter(|looks| looks.nth == self.small.nth)?;
        if let Some(target) = self.view.target(looks.at) {
            return Some(target).filter(|&target| self.layout.is_button(target));
        }
        let mut buttons = self.buttons();
        buttons.next().filter(|_| buttons.next().is_none()).map(|(button, ..)| button)
    }

    fn buttons(&self) -> impl Iterator<Item = (Target, Rect, Option<&WidgetInstance>)> {
        buttons(&self.document, &self.layout, &self.view)
    }

    #[cfg(test)]
    pub fn levels(&self) -> &[panels::Level] {
        self.view.levels()
    }

    /// The middles of what there is to look on.
    #[cfg(test)]
    pub fn targets(&self) -> Vec<[f32; 2]> {
        let shown = self.view.targets().iter().filter_map(|&(_, shown)| shown);
        shown.map(|[from, to]| [0, 1].map(|n| (from[n] + to[n]) / 2.0)).collect()
    }
}

/// The buttons that show in the `view` of this `document`: where, and what the app says of each.
fn buttons<'a>(
    document: &'a Document,
    layout: &'a Layout,
    view: &'a View,
) -> impl Iterator<Item = (Target, Rect, Option<&'a WidgetInstance>)> {
    fn find(node: &WidgetInstance, id: NodeId) -> Option<&WidgetInstance> {
        if node.id == id { Some(node) } else { node.children.iter().find_map(|child| find(child, id)) }
    }
    let shown = view.targets().iter().filter_map(|&(target, shown)| Some((target, shown?)));
    let shown = shown.filter(|&(target, _)| layout.is_button(target));
    shown.map(|(target, rect)| (target, rect, find(&document.root, target.node)))
}
