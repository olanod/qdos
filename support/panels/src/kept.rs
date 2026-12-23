//! What the renderer keeps of a view from one layout of its document to the next: where
//! the user is in it. The layout says what the app says, and this what the user does
//! with it, which changes how the layout is drawn, never the layout.
//!
//! It is kept by node. A node's id is its place unless its app keys it, so after
//! an item before it goes, it may name the next one: the focus's ring shows where the
//! focus is. The focus and the scrolls stay all the same while the node's meaning, its
//! generation, changes, as a button's does when a press changes its label, and a list's
//! when it gains a row.

use std::collections::BTreeMap;

use s4_protocol::{NodeId, UiEvent};

use crate::{Target, layout::Layout};

/// What is kept of one view; see [`Layout::draw`] and [`Layout::key`].
#[derive(Debug, Default)]
pub struct Kept {
    focus: Option<Target>,
    /// The node the document last put the focus on, and the one the app last knew it on.
    asked: Option<NodeId>,
    told: Option<NodeId>,
    /// Whether the focus moved since the view was last drawn.
    pub(crate) moved: bool,
    /// How far each scroll is scrolled, by node.
    pub(crate) scrolls: BTreeMap<NodeId, Scrolled>,
}

/// How far a scroll is scrolled, in pixels, down, and the row of a list selected in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Scrolled {
    pub offset: f32,
    pub selected: Option<u64>,
}

impl Kept {
    /// The target the user is on, if any.
    pub fn focus(&self) -> Option<Target> {
        self.focus
    }

    /// Moves the focus `to` a target, or to none.
    pub fn focus_on(&mut self, to: Option<Target>) {
        self.moved |= self.focus != to;
        self.focus = to;
    }

    /// Whether anything changed since the view was last drawn.
    pub fn changed(&self) -> bool {
        self.moved
    }

    /// Goes on with `layout`, a newer one of the view: the focus is where the document
    /// says once it moves it to a node, and else stays on its target while the layout has
    /// it. The app is not told of what it did itself.
    pub fn go_on(&mut self, layout: &Layout) {
        let asks = layout.asked.is_some() && layout.asked != self.asked;
        self.asked = layout.asked;
        let to = if asks { layout.focus } else { self.focus.filter(|&target| layout.press(target).is_some()) };
        if to != self.focus {
            self.focus_on(to);
            self.told = to.map(|target| target.node);
        }
    }

    /// What the app is to know that it was not told: the node the focus is on.
    pub fn reports(&self) -> Option<UiEvent> {
        let node = self.focus.map(|target| target.node);
        (node != self.told).then_some(UiEvent::Focus { node })
    }

    /// Takes it that `event` was sent. One that was not is among the reports again.
    pub fn sent(&mut self, event: &UiEvent) {
        if let UiEvent::Focus { node } = event {
            self.told = *node;
        }
    }
}
