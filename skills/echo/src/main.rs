#![no_std]
#![no_main]

extern crate alloc;
use alloc::format;
use alloc::string::String;

#[allow(unused_imports)]
use bonzo::runtime as _;
use bonzo::{Actor, Context};

#[bonzo::skill]
#[derive(Default)]
struct Echo {
    call_count: u32,
}

impl Actor for Echo {}

#[bonzo::messages]
impl Echo {
    /// Echo back the input string as-is.
    #[message]
    fn echo(&mut self, text: String, ctx: &mut Context) -> String {
        self.call_count += 1;
        ctx.log("echo");
        text
    }

    /// Echo back with a greeting prefix.
    #[message]
    fn greet(&mut self, name: String, ctx: &mut Context) -> String {
        self.call_count += 1;
        ctx.log("greet");
        format!("Hello, {name}!")
    }

    /// Return how many times this skill has been called.
    #[message]
    fn stats(&self, ctx: &mut Context) -> u32 {
        let _ = ctx;
        self.call_count
    }
}
