// Example bonzo skill: a simple counter.
//
// This validates that the proc macros generate correct code.
// It won't link without a PVM host (extern functions), but `cargo check` verifies types.

extern crate alloc;

use bonzo::{Actor, Context};

#[bonzo::skill]
#[derive(Default)]
struct Counter {
    count: u32,
}

impl Actor for Counter {}

#[bonzo::messages]
impl Counter {
    #[message]
    fn increment(&mut self, amount: u32, ctx: &mut Context) -> u32 {
        self.count += amount;
        ctx.log("incremented");
        self.count
    }

    #[message]
    fn get_count(&self, ctx: &mut Context) -> u32 {
        let _ = ctx;
        self.count
    }
}

fn main() {}
