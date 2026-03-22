#![no_std]

extern crate alloc;

pub mod actor;
pub mod context;
pub mod message;
pub mod schema;

/// Host ABI — only available on PVM (riscv32) targets.
#[cfg(target_arch = "riscv32")]
pub mod host;

/// Runtime support (panic handler, allocator) — only compiled for PVM targets.
#[cfg(target_arch = "riscv32")]
pub mod runtime;

pub use actor::Actor;
pub use context::Context;
pub use message::Message;
pub use schema::{FieldSchema, MessageSchema, SkillSchema};

// Re-export proc macros.
pub use bonzo_macros::messages;
pub use bonzo_macros::skill;

// Re-export rkyv for generated code.
pub use rkyv;

#[cfg(target_arch = "riscv32")]
use rkyv::api::high::{HighDeserializer, HighSerializer, HighValidator};
#[cfg(target_arch = "riscv32")]
use rkyv::ser::allocator::ArenaHandle;
#[cfg(target_arch = "riscv32")]
use rkyv::util::AlignedVec;
#[cfg(target_arch = "riscv32")]
use rkyv::{Archive, Deserialize, Serialize};

#[cfg(target_arch = "riscv32")]
type E = rkyv::rancor::Error;

/// Called by generated entry point code.
///
/// Reads state+message from host, dispatches to the handler, writes state+reply back.
#[cfg(target_arch = "riscv32")]
pub fn run_dispatch<A, M, R>()
where
    A: Actor
        + Message<M, Reply = R>
        + for<'a> Serialize<HighSerializer<AlignedVec<16>, ArenaHandle<'a>, E>>,
    A::Archived: Deserialize<A, HighDeserializer<E>>
        + for<'a> rkyv::bytecheck::CheckBytes<HighValidator<'a, E>>,
    M: Archive,
    M::Archived: Deserialize<M, HighDeserializer<E>>
        + for<'a> rkyv::bytecheck::CheckBytes<HighValidator<'a, E>>,
    R: for<'a> Serialize<HighSerializer<AlignedVec<16>, ArenaHandle<'a>, E>>,
{
    // 1. Read input from host (first call with null buf to get size).
    let input_len = unsafe { host::host_input(core::ptr::null_mut(), 0) };
    let mut input_buf: AlignedVec<16> = AlignedVec::with_capacity(input_len as usize);
    input_buf.resize(input_len as usize, 0);
    unsafe { host::host_input(input_buf.as_mut_ptr(), input_len) };

    // Input format: [state_len: u32 LE][state bytes][message bytes]
    // If state_len == 0, this is a fresh instantiation (use Default).
    let state_len =
        u32::from_le_bytes([input_buf[0], input_buf[1], input_buf[2], input_buf[3]]) as usize;

    let mut actor = if state_len == 0 {
        let mut a = A::default();
        a.on_init();
        a
    } else {
        let state_bytes = &input_buf[4..4 + state_len];
        let mut a: A = rkyv::from_bytes::<A, E>(state_bytes).unwrap_or_else(|_| {
            let mut a = A::default();
            a.on_init();
            a
        });
        a.on_restore();
        a
    };

    let msg_bytes = &input_buf[4 + state_len..];
    let msg: M =
        rkyv::from_bytes::<M, E>(msg_bytes).expect("failed to deserialize msg");

    // Dispatch
    let mut ctx = Context::new();
    let reply = <A as Message<M>>::handle(&mut actor, msg, &mut ctx);

    // Serialize state + reply
    let state_out: AlignedVec<16> =
        rkyv::to_bytes::<E>(&actor).expect("failed to serialize state");
    let reply_out: AlignedVec<16> =
        rkyv::to_bytes::<E>(&reply).expect("failed to serialize reply");

    // Output format: [state_len: u32 LE][state bytes][reply bytes]
    let total_len = 4 + state_out.len() + reply_out.len();
    let mut output: AlignedVec<16> = AlignedVec::with_capacity(total_len);
    output.extend_from_slice(&(state_out.len() as u32).to_le_bytes());
    output.extend_from_slice(&state_out);
    output.extend_from_slice(&reply_out);

    unsafe { host::host_output(output.as_ptr(), output.len() as u32) };
}

