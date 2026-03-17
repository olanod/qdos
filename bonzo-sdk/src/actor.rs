/// Trait for skill actors. Implement this on your state struct.
///
/// The struct must also derive `Default`, `Archive`, `Serialize`, and `Deserialize`
/// (rkyv derives are added automatically by `#[bonzo::skill]`).
pub trait Actor: Default {
    /// Called once when the skill is first instantiated (no prior state).
    fn on_init(&mut self) {}

    /// Called when state is restored from DB before handling a message.
    fn on_restore(&mut self) {}
}
