//! The small view that an app shows on the screen of a thing in its world: laid out by itself, with a focus of its own,
//! which only a look and a press reach.

use std::{sync::Arc, time::Instant};

use panels::{Kept, Layout, Target, View};
use s4_conduit::{
    Client, Drawing,
    s4_protocol::{
        CORE_MAJOR, Document, Identifier, InteractionSpec, LayoutSpec, MainAlign, NodeId, TypeRef, UiEvent,
        WidgetInstance,
    },
};

use crate::{
    gpu::{Glass, Small},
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
    /// Where the user looks on it, in its pixels, if they do.
    looks: Option<[f32; 2]>,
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
        let looks = last.as_ref().and_then(|last| last.looks);
        let (mut kept, comes_up) = match last.filter(|last| last.node == node && last.glass == *glass) {
            Some(last) if last.document.root == root => return Some(OnScreen { drawing, ..last }),
            Some(last) => (last.kept, last.comes_up),
            None => Default::default(),
        };
        let document = Document { root, focus: None, ..app.clone() };
        kept.settle(client.documents());
        let layout = Layout::kept(&document, glass.room(), &kept).clear();
        let view = layout.draw(&mut kept);
        let (glass, small) = (glass.clone(), Arc::new(Small::new(node, glass.clone(), view.levels())));
        let mut screen = OnScreen { node, glass, document, drawing, layout, view, small, kept, looks, comes_up };
        screen.looks_on();
        screen.draws();
        Some(screen)
    }

    /// The user looks there on it, or no more: whether that changes how it looks.
    pub fn look(&mut self, at: Option<[f32; 2]>) -> bool {
        self.looks = at;
        self.looks_on();
        self.draws()
    }

    /// Presses what the user looks at by `now`: what to send the app, and of which drawing that is.
    pub fn press(&mut self, now: Instant) -> Option<(UiEvent, Drawing)> {
        self.kept.release();
        let on = self.on()?;
        let event = self.layout.select(&self.view, &mut self.kept, Some(on));
        self.comes_up = self.kept.pressed().map(|_| now + HELD);
        Some((event?, self.drawing))
    }

    /// Takes it that `event` was sent, as this one.
    pub fn sent(&mut self, event: &UiEvent, sequence: u64) {
        self.kept.sent(event, sequence, &self.layout);
    }

    /// Lets what was pressed come up again.
    pub fn come_up(&mut self) {
        self.comes_up = None;
        self.kept.release();
        self.kept.focus_on(None);
    }

    /// Draws it again if it changed: whether it did.
    pub fn draws(&mut self) -> bool {
        let changed = self.kept.changed();
        if changed {
            self.view = self.layout.draw(&mut self.kept);
            self.small = Arc::new(Small::new(self.node, self.glass.clone(), self.view.levels()));
        }
        changed
    }

    /// What a press is for: under the look, or else the first there is.
    fn on(&self) -> Option<Target> {
        let under = self.view.target(self.looks?).filter(|&target| !self.layout.is_field(target));
        under.or_else(|| self.layout.first(&self.kept))
    }

    fn looks_on(&mut self) {
        self.kept.look_at(self.on());
    }

    /// The middles of what there is to look on.
    #[cfg(test)]
    pub fn targets(&self) -> Vec<[f32; 2]> {
        let shown = self.view.targets().iter().filter_map(|&(_, shown)| shown);
        shown.map(|[from, to]| [0, 1].map(|n| (from[n] + to[n]) / 2.0)).collect()
    }
}
