//! How far things are in front of their panel, all in one unit.
//!
//! Hold a finger before a wall, and shut one eye and then the other: the finger jumps along the
//! wall, and further the nearer it is to you. Two eyes together see from that jump that it is
//! nearer. A height is that jump, in the panel's pixels: at 1.6 a thing is some 6 cm in front of
//! the panel, and at 5.4 some 18. What is on a thing that has a height has its own on top.
//!
//! They were found on the glasses: with a third of them all looked flat, 5.4 was the nicest for a
//! dialog, and at 12.5 things were too near.

/// What opens over the rest, as a dialog.
pub(crate) const LEVEL: f32 = 5.4;
/// How much further what opens over that is, as a menu in it: in front of all that stands out
/// there.
pub(crate) const NEXT: f32 = 3.0;
/// How much further the shell's keys are than what they are over.
pub(crate) const KEYS: f32 = 2.7;
/// The most, whatever a thing is on.
pub(crate) const MOST: f32 = 9.5;
