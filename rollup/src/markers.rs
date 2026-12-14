//! Marker functions the eBPF probes attach to.
//!
//! Each one does nothing but sit in the binary at a known name. An uprobe on
//! `rollup_mark_begin` / `rollup_mark_end` reads the step and the transaction
//! signature from the arguments, so a probe can time one phase of one transaction
//! and the collector can put the timeline back together.
//!
//! `#[inline(never)]` keeps the call, `#[no_mangle]` keeps the symbol, and
//! `black_box` stops the optimiser from deleting the arguments. The two bodies
//! must differ: identical empty functions are folded to one address by the
//! release build, and then both probes fire on every call. Each passes its own
//! constant to `black_box` for that reason. `cargo xtask run` checks with `nm`
//! that the two symbols have different addresses before measuring.

use std::hint::black_box;

/// Which part of a transaction's path a marker belongs to. The same numbers the
/// collector uses; never renumber one without changing the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Step {
    Decode = 1,
    Validate = 2,
    Execute = 3,
    Commit = 4,
    Settle = 5,
}

impl Step {
    pub const fn as_u32(self) -> u32 {
        self as u32
    }
}

/// Distinct values that keep the two marker bodies different.
const BEGIN: u32 = 0xB;
const END: u32 = 0xE;

/// Begins a step for one transaction. `signature` points at 64 bytes that stay
/// alive for the duration of the call.
#[no_mangle]
#[inline(never)]
pub extern "C" fn rollup_mark_begin(step: u32, signature: *const u8) {
    black_box((BEGIN, step, signature));
}

/// Ends the step that `rollup_mark_begin` began for the same signature.
#[no_mangle]
#[inline(never)]
pub extern "C" fn rollup_mark_end(step: u32, signature: *const u8) {
    black_box((END, step, signature));
}

/// Runs `body` between the two markers of `step`.
#[inline]
pub fn timed<T>(step: Step, signature: &[u8], body: impl FnOnce() -> T) -> T {
    rollup_mark_begin(step.as_u32(), signature.as_ptr());
    let value = body();
    rollup_mark_end(step.as_u32(), signature.as_ptr());
    value
}
