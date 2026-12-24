//! How far things are in front of their panel, all in one unit.
//!
//! Hold a finger before a wall, and shut one eye and then the other: the finger jumps along the
//! wall, and further the nearer it is to you. Two eyes together see from that jump that it is
//! nearer. A height is that jump, in the panel's pixels: at 1.6 a thing is some 6 cm in front of
//! the panel, and at 5.4 some 18. What is on a thing that has a height has its own on top.
//!
//! They were found on the glasses: with a third of them all looked flat, 5.4 was the nicest for a
//! dialog, and at 12.5 things were too near.

/// A plate, as a card; what is to press, as a button; and how much more it is with the focus.
pub(crate) const PLATE: f32 = 1.6;
pub(crate) const PRESS: f32 = 1.1;
pub(crate) const FOCUS: f32 = 1.6;
/// And how far what is pressed goes below what it is on.
pub const DIP: f32 = 0.5;
/// What opens over the rest, as a dialog, which is a plate itself: in front of all that stands
/// out of the panel.
pub(crate) const LEVEL: f32 = 5.4;
/// How much further what opens over that is, as a menu in it: in front of all that stands out
/// there.
pub(crate) const NEXT: f32 = PRESS + FOCUS + 0.3;
/// How much further the shell's keys are than what they are over, which is flat then.
pub(crate) const KEYS: f32 = PLATE + PRESS;
/// The most at rest, whatever a thing is on.
pub(crate) const MOST: f32 = 9.5;
const _: () = assert!(PLATE + PRESS + FOCUS < LEVEL && LEVEL + NEXT < MOST);
