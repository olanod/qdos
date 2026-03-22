#![no_std]
#![no_main]

extern crate alloc;

// Pull in panic handler and allocator from the SDK.
#[allow(unused_imports)]
use bonzo::runtime as _;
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

    #[message]
    fn reset(&mut self, ctx: &mut Context) -> u32 {
        let old = self.count;
        self.count = 0;
        ctx.log("reset");
        old
    }
}
