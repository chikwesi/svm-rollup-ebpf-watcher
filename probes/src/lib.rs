//! eBPF programs that observe the rollup. They never change traffic or results.
//!
//! Every program writes fixed-size events to one ring buffer; the collector in
//! user space pairs them and writes the run's timeline and summary.
//!
//! | Metric | Program |
//! |---|---|
//! | 1 Ingress | `ingress` (TC classifier on loopback: counts packets and bytes, always passes) |
//! | 2 Kernel queue delay | `data_ready` (kprobe `sock_def_readable`), `recv` (kprobe `tcp_recvmsg`), `closed` (kprobe `tcp_close`) |
//! | 3 Sequencer steps | `mark_begin` / `mark_end` (uprobes on the rollup's marker functions) |
//! | 4 Off-CPU | `sched_switch` (tracepoint) |
//! | 5 CPU wait | `sched_wakeup` and `sched_switch` (tracepoints) |
//! | 6 Settlement round trip | the settle step of the markers |
//! | 7 TCP health | `retransmit` (tracepoint `tcp/tcp_retransmit_skb`) |
//!
//! Tracepoint field offsets differ between kernels; the collector reads them from
//! `/sys/kernel/tracing/events/.../format` and writes them into `CONFIG`.

#![no_std]
#![no_main]

use core::panic::PanicInfo;

use aya_ebpf::{
    bindings::TC_ACT_OK,
    helpers::{bpf_ktime_get_ns, bpf_probe_read_user_buf},
    macros::{classifier, kprobe, map, tracepoint, uprobe},
    maps::{Array, HashMap, LruHashMap, RingBuf},
    programs::{ProbeContext, TcContext, TracePointContext},
    EbpfContext,
};

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

/// A transaction signature is 64 bytes.
const SIG_LEN: usize = 64;

// Event kinds. Shared with the collector: never renumber without changing both.
const EV_STEP_BEGIN: u32 = 1;
const EV_STEP_END: u32 = 2;
const EV_OFFCPU_START: u32 = 3;
const EV_OFFCPU_END: u32 = 4;
const EV_WAIT_START: u32 = 5;
const EV_WAIT_END: u32 = 6;
const EV_RETRANSMIT: u32 = 7;
const EV_INGRESS: u32 = 8;
const EV_QUEUE_DELAY: u32 = 9;

/// One event on the ring buffer. `#[repr(C)]` is the wire format to the collector.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Event {
    pub kind: u32,
    /// Sequencer step for step events (1 decode … 5 settle); packet length for
    /// ingress events; 0 otherwise.
    pub step: u32,
    /// Thread id the event happened on.
    pub tid: u32,
    pub _pad: u32,
    /// Kernel monotonic time in nanoseconds. For queue-delay events, the delay.
    pub ts: u64,
    /// Transaction signature for step events; zero otherwise.
    pub sig: [u8; SIG_LEN],
}

impl Event {
    fn new(kind: u32, step: u32, tid: u32) -> Self {
        Self {
            kind,
            step,
            tid,
            _pad: 0,
            ts: unsafe { bpf_ktime_get_ns() },
            sig: [0u8; SIG_LEN],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Config {
    /// Offset of `prev_pid` in the `sched_switch` tracepoint record.
    switch_prev_pid: u32,
    /// Offset of `next_pid` in the `sched_switch` tracepoint record.
    switch_next_pid: u32,
    /// Offset of `pid` in the `sched_wakeup` tracepoint record.
    wakeup_pid: u32,
    _reserved: u32,
}

#[map]
static CONFIG: Array<Config> = Array::with_max_entries(1, 0);

#[map]
static EVENTS: RingBuf = RingBuf::with_byte_size(1 << 22, 0);

/// Events that did not fit in the ring buffer. Non-zero means the run is
/// incomplete; the collector says so instead of reporting partial numbers as whole.
#[map]
static LOST: Array<u64> = Array::with_max_entries(1, 0);

/// Thread ids of the rollup process, filled by the collector.
#[map]
static ROLLUP_TIDS: HashMap<u32, u8> = HashMap::with_max_entries(256, 0);

/// When a rollup thread was switched out (off-CPU start), keyed by tid.
#[map]
static OFFCPU_SINCE: HashMap<u32, u64> = HashMap::with_max_entries(1024, 0);

/// When a rollup thread became runnable (CPU wait start), keyed by tid.
#[map]
static WAKE_AT: HashMap<u32, u64> = HashMap::with_max_entries(1024, 0);

/// When data first became readable on a socket that has not been read yet,
/// keyed by the kernel's `struct sock` address. LRU so sockets nobody reads age out.
#[map]
static READY_AT: LruHashMap<u64, u64> = LruHashMap::with_max_entries(4096, 0);

fn is_rollup(tid: u32) -> bool {
    unsafe { ROLLUP_TIDS.get(&tid) }.is_some()
}

fn emit(event: Event) {
    if let Some(mut entry) = EVENTS.reserve::<Event>(0) {
        entry.write(event);
        entry.submit(0);
    } else if let Some(lost) = LOST.get_ptr_mut(0) {
        // SAFETY: the map value is a u64 that lives as long as the map. The add is
        // not atomic (the BPF target has no AtomicU64 in core); two CPUs racing
        // may undercount, but any loss still leaves it non-zero, which is the
        // signal the collector needs.
        unsafe { *lost += 1 };
    }
}

fn mark(ctx: &ProbeContext, kind: u32) -> u32 {
    let Some(step) = ctx.arg::<u32>(0) else {
        return 0;
    };
    let mut event = Event::new(kind, step, ctx.pid());
    if let Some(signature) = ctx.arg::<*const u8>(1) {
        if !signature.is_null() {
            // The signature lives in the rollup's own memory: a user-space read.
            let _ = unsafe { bpf_probe_read_user_buf(signature, &mut event.sig) };
        }
    }
    emit(event);
    0
}

/// Uprobe on `rollup_mark_begin(step: u32, signature: *const u8)`.
#[uprobe]
pub fn mark_begin(ctx: ProbeContext) -> u32 {
    mark(&ctx, EV_STEP_BEGIN)
}

/// Uprobe on `rollup_mark_end(step: u32, signature: *const u8)`.
#[uprobe]
pub fn mark_end(ctx: ProbeContext) -> u32 {
    mark(&ctx, EV_STEP_END)
}

/// Kprobe on `sock_def_readable(struct sock *sk)`: data has arrived on a socket.
/// Only the first arrival since the last read counts; that is when the wait starts.
#[kprobe]
pub fn data_ready(ctx: ProbeContext) -> u32 {
    let Some(sock) = ctx.arg::<u64>(0) else {
        return 0;
    };
    if unsafe { READY_AT.get(&sock) }.is_none() {
        let now = unsafe { bpf_ktime_get_ns() };
        let _ = READY_AT.insert(&sock, &now, 0);
    }
    0
}

/// Kprobe on `tcp_recvmsg(struct sock *sk, ...)`: a thread reads the socket. If a
/// rollup thread reads, the time since the data arrived is the kernel queue delay.
#[kprobe]
pub fn recv(ctx: ProbeContext) -> u32 {
    let tid = ctx.pid();
    if !is_rollup(tid) {
        return 0;
    }
    let Some(sock) = ctx.arg::<u64>(0) else {
        return 0;
    };
    if let Some(ready) = unsafe { READY_AT.get(&sock) } {
        let ready = *ready;
        let _ = READY_AT.remove(&sock);
        let mut event = Event::new(EV_QUEUE_DELAY, 0, tid);
        event.ts = event.ts.saturating_sub(ready);
        emit(event);
    }
    0
}

/// Kprobe on `tcp_close(struct sock *sk, ...)`: forget a socket's pending arrival.
/// The kernel reuses socket memory, so a stale entry would give the next socket
/// at the same address a delay that never happened.
#[kprobe]
pub fn closed(ctx: ProbeContext) -> u32 {
    if let Some(sock) = ctx.arg::<u64>(0) {
        let _ = READY_AT.remove(&sock);
    }
    0
}

/// Tracepoint `sched:sched_switch`: off-CPU starts and ends, CPU wait ends.
#[tracepoint(name = "sched_switch", category = "sched")]
pub fn sched_switch(ctx: TracePointContext) -> u32 {
    let Some(config) = CONFIG.get(0).copied() else {
        return 0;
    };
    let Ok(prev_pid) = (unsafe { ctx.read_at::<u32>(config.switch_prev_pid as usize) }) else {
        return 0;
    };
    let Ok(next_pid) = (unsafe { ctx.read_at::<u32>(config.switch_next_pid as usize) }) else {
        return 0;
    };
    let now = unsafe { bpf_ktime_get_ns() };

    if is_rollup(prev_pid) {
        let _ = OFFCPU_SINCE.insert(&prev_pid, &now, 0);
        emit(Event::new(EV_OFFCPU_START, 0, prev_pid));
    }
    if is_rollup(next_pid) {
        if unsafe { OFFCPU_SINCE.get(&next_pid) }.is_some() {
            let _ = OFFCPU_SINCE.remove(&next_pid);
            emit(Event::new(EV_OFFCPU_END, 0, next_pid));
        }
        if unsafe { WAKE_AT.get(&next_pid) }.is_some() {
            let _ = WAKE_AT.remove(&next_pid);
            emit(Event::new(EV_WAIT_END, 0, next_pid));
        }
    }
    0
}

/// Tracepoint `sched:sched_wakeup`: a rollup thread became runnable and now waits
/// for a CPU.
#[tracepoint(name = "sched_wakeup", category = "sched")]
pub fn sched_wakeup(ctx: TracePointContext) -> u32 {
    let Some(config) = CONFIG.get(0).copied() else {
        return 0;
    };
    let Ok(pid) = (unsafe { ctx.read_at::<u32>(config.wakeup_pid as usize) }) else {
        return 0;
    };
    if is_rollup(pid) {
        let now = unsafe { bpf_ktime_get_ns() };
        let _ = WAKE_AT.insert(&pid, &now, 0);
        emit(Event::new(EV_WAIT_START, 0, pid));
    }
    0
}

/// Tracepoint `tcp:tcp_retransmit_skb`: one resent packet. Retransmits run in
/// softirq context, so they are counted for every socket on the machine.
#[tracepoint(name = "tcp_retransmit_skb", category = "tcp")]
pub fn retransmit(ctx: TracePointContext) -> u32 {
    emit(Event::new(EV_RETRANSMIT, 0, ctx.pid()));
    0
}

/// TC ingress classifier: counts every packet and its bytes, always lets it pass.
#[classifier]
pub fn ingress(ctx: TcContext) -> i32 {
    emit(Event::new(EV_INGRESS, ctx.len(), 0));
    TC_ACT_OK
}
