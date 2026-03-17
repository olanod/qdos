use crate::context::Context;

/// Trait implemented by actors for each message type they handle.
///
/// Generated automatically by `#[messages]` — you don't implement this manually.
pub trait Message<M> {
    type Reply;
    fn handle(&mut self, msg: M, ctx: &mut Context) -> Self::Reply;
}
