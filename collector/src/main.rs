//! The collector: loads the eBPF probes for one run, reads their events, and
//! writes the run's results.
//!
//! Usage: collector <rollup-pid> <rollup-binary> <out-dir>
//!
//! Runs until SIGINT or SIGTERM, then writes `<out-dir>/trace.json` (Chrome Trace
//! Event Format, for the Firefox Profiler) and `<out-dir>/summary.json`.
//! Needs root, or CAP_BPF and CAP_PERFMON: the rollup itself stays unprivileged.

mod report;

use std::{fs, num::NonZeroU32, path::PathBuf, time::Duration};

use anyhow::{bail, Context, Result};
use aya::{
    include_bytes_aligned,
    maps::{ring_buf::RingBuf, Array, HashMap as BpfHashMap, MapData},
    programs::{tc::TcAttachType, uprobe::UProbeScope, KProbe, NetworkInterface, Program},
    Btf, Ebpf, EbpfLoader, Pod,
};
use tokio::{
    io::unix::AsyncFd,
    signal::unix::{signal, SignalKind},
};

use report::{Event, Report, SIG_LEN};

/// The probes, built by `cargo +nightly build --release` in `probes/`.
static PROBES: &[u8] =
    include_bytes_aligned!("../../probes/target/bpfel-unknown-none/release/libprobes.so");

/// Loopback: where the load client's requests reach the rollup.
const LOOPBACK_IFINDEX: u32 = 1;

/// `CONFIG[0]` in the probes: tracepoint field offsets.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Config {
    switch_prev_pid: u32,
    switch_next_pid: u32,
    wakeup_pid: u32,
    _reserved: u32,
}

// SAFETY: four u32 fields, `#[repr(C)]`, no padding.
unsafe impl Pod for Config {}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [pid, rollup_binary, out_dir] = args.as_slice() else {
        bail!("usage: collector <rollup-pid> <rollup-binary> <out-dir>");
    };
    let pid = NonZeroU32::new(pid.parse().context("rollup pid")?).context("pid must not be 0")?;
    let out_dir = PathBuf::from(out_dir);
    fs::create_dir_all(&out_dir)?;

    let btf = Btf::from_sys_fs().context("reading /sys/kernel/btf/vmlinux")?;
    let mut ebpf = EbpfLoader::new()
        .btf(&btf)
        .load(PROBES)
        .context("loading the probes")?;

    // Maps must stay alive until the run ends: dropping one closes its fd, and
    // programs loaded afterwards would point at a closed map.
    let mut tids_map: BpfHashMap<MapData, u32, u8> =
        BpfHashMap::try_from(ebpf.take_map("ROLLUP_TIDS").context("ROLLUP_TIDS map")?)?;
    for tid in thread_ids(pid.get())? {
        tids_map.insert(&tid, &1, 0)?;
    }

    let config = Config {
        switch_prev_pid: field_offset("sched", "sched_switch", "prev_pid")?,
        switch_next_pid: field_offset("sched", "sched_switch", "next_pid")?,
        wakeup_pid: field_offset("sched", "sched_wakeup", "pid")?,
        _reserved: 0,
    };
    let mut config_map: Array<MapData, Config> =
        Array::try_from(ebpf.take_map("CONFIG").context("CONFIG map")?)?;
    config_map.set(0, &config, 0)?;

    let lost_map: Array<MapData, u64> =
        Array::try_from(ebpf.take_map("LOST").context("LOST map")?)?;

    let attached = attach(&mut ebpf, rollup_binary, pid)?;
    eprintln!(
        "collector: attached {}; press Ctrl-C or send SIGTERM to finish",
        attached.join(", ")
    );

    let ring = RingBuf::try_from(ebpf.take_map("EVENTS").context("EVENTS map")?)?;
    let events = read_until_signal(ring)?;
    let lost = lost_map.get(&0, 0).unwrap_or(0);

    let report = Report::build(&events, lost, &attached);
    fs::write(
        out_dir.join("summary.json"),
        serde_json::to_string_pretty(&report.summary)?,
    )?;
    fs::write(
        out_dir.join("trace.json"),
        serde_json::to_string(&report.trace)?,
    )?;
    eprintln!(
        "collector: {} events, {} transactions, {lost} lost; wrote {}",
        events.len(),
        report.transactions,
        out_dir.display()
    );
    drop((tids_map, config_map));
    Ok(())
}

/// Every thread of the rollup process. The rollup starts its threads at start-up,
/// so a snapshot taken before the run covers the run.
fn thread_ids(pid: u32) -> Result<Vec<u32>> {
    fs::read_dir(format!("/proc/{pid}/task"))
        .with_context(|| format!("reading /proc/{pid}/task; is the rollup running?"))?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().parse::<u32>()?))
        .collect()
}

/// Reads one field's offset from a tracepoint's format file.
///
/// Matches the field name as a whole word: `pid` must not match `common_pid`.
fn field_offset(category: &str, event: &str, field: &str) -> Result<u32> {
    let path = format!("/sys/kernel/tracing/events/{category}/{event}/format");
    let text = fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let declaration = text
        .lines()
        .find(|line| {
            line.split(';')
                .next()
                .and_then(|decl| decl.split_whitespace().last())
                == Some(field)
        })
        .with_context(|| format!("no field {field} in {path}"))?;
    let offset = declaration
        .split("offset:")
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .with_context(|| format!("no offset for {field} in {path}"))?;
    offset.trim().parse().context("parsing the offset")
}

/// Loads and attaches every probe. Returns the names that attached; a probe that
/// cannot attach makes its metric "no data", never zero.
fn attach(ebpf: &mut Ebpf, binary: &str, pid: NonZeroU32) -> Result<Vec<String>> {
    let mut attached = Vec::new();

    for (program, symbol) in [
        ("mark_begin", "rollup_mark_begin"),
        ("mark_end", "rollup_mark_end"),
    ] {
        let Some(Program::UProbe(probe)) = ebpf.program_mut(program) else {
            bail!("the probes have no uprobe named {program}");
        };
        probe.load()?;
        probe
            .attach([symbol], binary, UProbeScope::OneProcess(pid))
            .with_context(|| format!("attaching {program} to {symbol} in {binary}"))?;
        attached.push(program.to_owned());
    }

    for (program, category, name) in [
        ("sched_switch", "sched", "sched_switch"),
        ("sched_wakeup", "sched", "sched_wakeup"),
        ("retransmit", "tcp", "tcp_retransmit_skb"),
    ] {
        let Some(Program::TracePoint(tracepoint)) = ebpf.program_mut(program) else {
            bail!("the probes have no tracepoint named {program}");
        };
        tracepoint.load()?;
        match tracepoint.attach(category, name) {
            Ok(_) => attached.push(program.to_owned()),
            Err(error) => eprintln!("collector: {category}:{name} not attached: {error}"),
        }
    }

    for (program, function) in [
        ("data_ready", "sock_def_readable"),
        ("recv", "tcp_recvmsg"),
        ("closed", "tcp_close"),
    ] {
        let probe: &mut KProbe = ebpf
            .program_mut(program)
            .with_context(|| format!("the probes have no kprobe named {program}"))?
            .try_into()?;
        probe.load()?;
        match probe.attach(function, 0) {
            Ok(_) => attached.push(program.to_owned()),
            Err(error) => eprintln!("collector: kprobe {function} not attached: {error}"),
        }
    }

    let Some(Program::SchedClassifier(classifier)) = ebpf.program_mut("ingress") else {
        bail!("the probes have no classifier named ingress");
    };
    classifier.load()?;
    // Adding the clsact qdisc fails harmlessly if it already exists.
    let _ = aya::programs::tc::qdisc_add_clsact(NetworkInterface::Index(LOOPBACK_IFINDEX));
    classifier
        .attach(
            NetworkInterface::Index(LOOPBACK_IFINDEX),
            TcAttachType::Ingress,
        )
        .context("attaching the ingress classifier to loopback")?;
    attached.push("ingress".to_owned());

    Ok(attached)
}

/// Drains the ring buffer until SIGINT or SIGTERM, then drains it once more.
fn read_until_signal(ring: RingBuf<MapData>) -> Result<Vec<Event>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        // SAFETY: the ring buffer owns its map fd, which stays open and unchanged
        // for as long as the `AsyncFd` holds the ring buffer.
        let mut ring = unsafe { AsyncFd::register(ring) }.map_err(|error| error.into_parts().1)?;
        let mut terminate = signal(SignalKind::terminate())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut events = Vec::new();
        loop {
            tokio::select! {
                _ = terminate.recv() => break,
                _ = interrupt.recv() => break,
                guard = ring.readable_mut() => {
                    let mut guard = guard?;
                    drain(guard.get_inner_mut(), &mut events);
                    guard.clear_ready();
                }
                _ = tokio::time::sleep(Duration::from_millis(100)) => {
                    drain(ring.get_mut(), &mut events);
                }
            }
        }
        drain(ring.get_mut(), &mut events);
        Ok(events)
    })
}

fn drain(ring: &mut RingBuf<MapData>, events: &mut Vec<Event>) {
    while let Some(item) = ring.next() {
        if let Some(event) = Event::parse(&item) {
            events.push(event);
        }
    }
}

const _: () = assert!(SIG_LEN == 64);
