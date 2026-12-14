//! Turns raw probe events into the run's summary and its Firefox Profiler trace.
//!
//! Pure functions over a slice of events: no I/O, so they are tested directly.

use std::collections::HashMap;

use serde_json::{json, Map, Value};

pub const SIG_LEN: usize = 64;

/// The sequencer's steps, by the number the rollup's markers use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    Decode,
    Validate,
    Execute,
    Commit,
    Settle,
}

impl Step {
    pub const ALL: [Step; 5] = [
        Step::Decode,
        Step::Validate,
        Step::Execute,
        Step::Commit,
        Step::Settle,
    ];

    fn from_u32(value: u32) -> Option<Self> {
        Some(match value {
            1 => Self::Decode,
            2 => Self::Validate,
            3 => Self::Execute,
            4 => Self::Commit,
            5 => Self::Settle,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Decode => "decode",
            Self::Validate => "validate",
            Self::Execute => "execute",
            Self::Commit => "commit",
            Self::Settle => "settle",
        }
    }
}

/// What a probe saw. Parsed once from the ring buffer's bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    StepBegin(Step),
    StepEnd(Step),
    OffCpuStart,
    OffCpuEnd,
    WaitStart,
    WaitEnd,
    Retransmit,
    Ingress {
        bytes: u32,
    },
    /// `ts` of the event holds the delay itself.
    QueueDelay,
}

#[derive(Clone, Copy, Debug)]
pub struct Event {
    pub kind: Kind,
    pub tid: u32,
    /// Monotonic nanoseconds; the delay for `QueueDelay`.
    pub ts: u64,
    pub sig: [u8; SIG_LEN],
}

/// The probe's `#[repr(C)]` record: kind, step, tid, pad (u32 each), ts (u64), sig.
const RECORD_LEN: usize = 4 * 4 + 8 + SIG_LEN;

impl Event {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < RECORD_LEN {
            return None;
        }
        let u32_at =
            |at: usize| u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap_or_default());
        let kind_code = u32_at(0);
        let step = u32_at(4);
        let tid = u32_at(8);
        let ts = u64::from_ne_bytes(bytes[16..24].try_into().ok()?);
        let sig: [u8; SIG_LEN] = bytes[24..24 + SIG_LEN].try_into().ok()?;

        let kind = match kind_code {
            1 => Kind::StepBegin(Step::from_u32(step)?),
            2 => Kind::StepEnd(Step::from_u32(step)?),
            3 => Kind::OffCpuStart,
            4 => Kind::OffCpuEnd,
            5 => Kind::WaitStart,
            6 => Kind::WaitEnd,
            7 => Kind::Retransmit,
            8 => Kind::Ingress { bytes: step },
            9 => Kind::QueueDelay,
            _ => return None,
        };
        Some(Self { kind, tid, ts, sig })
    }
}

/// One timed span on one thread.
#[derive(Clone, Debug)]
struct Span {
    name: &'static str,
    tid: u32,
    begin: u64,
    end: u64,
    /// Transaction (or wallet, for settle) this span belongs to, as hex.
    id: Option<String>,
}

pub struct Report {
    pub summary: Value,
    pub trace: Value,
    pub transactions: usize,
}

impl Report {
    pub fn build(events: &[Event], lost: u64, attached: &[String]) -> Self {
        let mut spans = Vec::new();
        let mut open_steps: HashMap<(u32, Step), (u64, [u8; SIG_LEN])> = HashMap::new();
        let mut open_offcpu: HashMap<u32, u64> = HashMap::new();
        let mut open_wait: HashMap<u32, u64> = HashMap::new();

        let mut ingress_packets = 0u64;
        let mut ingress_bytes = 0u64;
        let mut retransmits = 0u64;
        let mut queue_delays = Vec::new();

        let mut ordered = events.to_vec();
        ordered.sort_by_key(|event| match event.kind {
            Kind::QueueDelay => 0,
            _ => event.ts,
        });

        for event in &ordered {
            match event.kind {
                Kind::StepBegin(step) => {
                    open_steps.insert((event.tid, step), (event.ts, event.sig));
                }
                Kind::StepEnd(step) => {
                    if let Some((begin, sig)) = open_steps.remove(&(event.tid, step)) {
                        spans.push(Span {
                            name: step.name(),
                            tid: event.tid,
                            begin,
                            end: event.ts,
                            id: hex(&sig, if step == Step::Settle { 32 } else { SIG_LEN }),
                        });
                    }
                }
                Kind::OffCpuStart => {
                    open_offcpu.insert(event.tid, event.ts);
                }
                Kind::OffCpuEnd => {
                    if let Some(begin) = open_offcpu.remove(&event.tid) {
                        spans.push(Span {
                            name: "off-CPU",
                            tid: event.tid,
                            begin,
                            end: event.ts,
                            id: None,
                        });
                    }
                }
                Kind::WaitStart => {
                    open_wait.insert(event.tid, event.ts);
                }
                Kind::WaitEnd => {
                    if let Some(begin) = open_wait.remove(&event.tid) {
                        spans.push(Span {
                            name: "waiting for CPU",
                            tid: event.tid,
                            begin,
                            end: event.ts,
                            id: None,
                        });
                    }
                }
                Kind::Retransmit => retransmits += 1,
                Kind::Ingress { bytes } => {
                    ingress_packets += 1;
                    ingress_bytes += u64::from(bytes);
                }
                Kind::QueueDelay => queue_delays.push(event.ts),
            }
        }

        let transactions = label_transactions(&mut spans);

        let durations_of = |name: &str| -> Vec<u64> {
            spans
                .iter()
                .filter(|s| s.name == name)
                .map(|s| s.end - s.begin)
                .collect()
        };

        let mut steps = Map::new();
        for step in Step::ALL {
            steps.insert(
                step.name().to_owned(),
                distribution(durations_of(step.name())),
            );
        }

        let has = |probe: &str| attached.iter().any(|name| name == probe);
        let measured = |probe: &str, value: Value| if has(probe) { value } else { no_data("ns") };

        let summary = json!({
            "complete": lost == 0,
            "lost_events": lost,
            "transactions": transactions,
            "metrics": {
                "1_ingress": if has("ingress") {
                    json!({ "packets": ingress_packets, "bytes": ingress_bytes, "where": "loopback" })
                } else { no_data("packets") },
                "2_kernel_queue_delay": measured("recv", distribution(queue_delays)),
                "3_sequencer_steps": Value::Object(steps.clone()),
                "4_off_cpu": measured("sched_switch", distribution(durations_of("off-CPU"))),
                "5_cpu_wait": measured("sched_wakeup", distribution(durations_of("waiting for CPU"))),
                "6_settlement_round_trip": steps.get("settle").cloned().unwrap_or_else(|| no_data("ns")),
                "7_tcp_health": if has("retransmit") {
                    json!({ "retransmits": retransmits, "scope": "whole machine" })
                } else { no_data("retransmits") },
            },
        });

        Self {
            summary,
            trace: trace(&spans),
            transactions,
        }
    }
}

/// Gives every step span of one transaction the transaction's signature.
///
/// Decode and validate run before the signature is parsed, so their markers carry
/// the wire bytes. The sequencer runs one transaction at a time on one thread, so
/// the steps between one decode and the next commit belong together; the signature
/// is taken from the execute step, which carries the real one.
fn label_transactions(spans: &mut [Span]) -> usize {
    let mut by_thread: HashMap<u32, Vec<usize>> = HashMap::new();
    for (index, span) in spans.iter().enumerate() {
        if matches!(span.name, "decode" | "validate" | "execute" | "commit") {
            by_thread.entry(span.tid).or_default().push(index);
        }
    }
    let mut transactions = 0;
    for indices in by_thread.values_mut() {
        indices.sort_by_key(|&i| spans[i].begin);
        let mut group: Vec<usize> = Vec::new();
        for &index in indices.iter() {
            if spans[index].name == "decode" && !group.is_empty() {
                transactions += finish_group(spans, &group);
                group.clear();
            }
            group.push(index);
        }
        transactions += finish_group(spans, &group);
    }
    transactions
}

fn finish_group(spans: &mut [Span], group: &[usize]) -> usize {
    let id = group
        .iter()
        .find(|&&i| spans[i].name == "execute")
        .and_then(|&i| spans[i].id.clone());
    for &i in group {
        spans[i].id = id.clone();
    }
    usize::from(id.is_some())
}

/// p50, p90 and p99 in nanoseconds, or "no data" — never a zero that was not measured.
fn distribution(mut values: Vec<u64>) -> Value {
    if values.is_empty() {
        return no_data("ns");
    }
    values.sort_unstable();
    let at = |p: usize| values[(values.len() - 1) * p / 100];
    json!({ "unit": "ns", "count": values.len(), "p50": at(50), "p90": at(90), "p99": at(99) })
}

fn no_data(unit: &str) -> Value {
    json!({ "value": "no data", "unit": unit })
}

fn hex(bytes: &[u8; SIG_LEN], len: usize) -> Option<String> {
    let bytes = &bytes[..len];
    if bytes.iter().all(|b| *b == 0) {
        return None;
    }
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Chrome Trace Event Format: `ts` and `dur` in microseconds from the first span.
fn trace(spans: &[Span]) -> Value {
    let base = spans.iter().map(|s| s.begin).min().unwrap_or(0);
    let micros = |ns: u64| ns as f64 / 1000.0;

    let mut events = vec![json!({
        "name": "process_name", "ph": "M", "pid": 1, "tid": 0, "args": { "name": "rollup" }
    })];
    let mut threads: Vec<u32> = spans.iter().map(|s| s.tid).collect();
    threads.sort_unstable();
    threads.dedup();
    for tid in threads {
        events.push(json!({
            "name": "thread_name", "ph": "M", "pid": 1, "tid": tid,
            "args": { "name": format!("rollup thread {tid}") }
        }));
    }
    for span in spans {
        let mut args = Map::new();
        if let Some(id) = &span.id {
            args.insert("id".into(), Value::String(id.clone()));
        }
        events.push(json!({
            "name": span.name,
            "cat": category(span.name),
            "ph": "X",
            "pid": 1,
            "tid": span.tid,
            "ts": micros(span.begin - base),
            "dur": micros(span.end.saturating_sub(span.begin)),
            "args": args,
        }));
    }
    json!({ "traceEvents": events, "displayTimeUnit": "ms" })
}

fn category(name: &str) -> &'static str {
    match name {
        "off-CPU" | "waiting for CPU" => "scheduler",
        "settle" => "settlement",
        _ => "sequencer",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(kind: Kind, tid: u32, ts: u64, first_byte: u8) -> Event {
        let mut sig = [0u8; SIG_LEN];
        sig[0] = first_byte;
        Event { kind, tid, ts, sig }
    }

    #[test]
    fn steps_of_one_transaction_share_the_execute_signature() {
        let events = [
            step(Kind::StepBegin(Step::Decode), 7, 100, 0xaa),
            step(Kind::StepEnd(Step::Decode), 7, 110, 0xaa),
            step(Kind::StepBegin(Step::Validate), 7, 120, 0xaa),
            step(Kind::StepEnd(Step::Validate), 7, 150, 0xaa),
            step(Kind::StepBegin(Step::Execute), 7, 160, 0x11),
            step(Kind::StepEnd(Step::Execute), 7, 260, 0x11),
            step(Kind::StepBegin(Step::Commit), 7, 270, 0x11),
            step(Kind::StepEnd(Step::Commit), 7, 280, 0x11),
        ];
        let report = Report::build(&events, 0, &[]);
        assert_eq!(report.transactions, 1);
        let ids: Vec<_> = report.trace["traceEvents"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["args"]["id"].as_str())
            .collect();
        assert_eq!(ids.len(), 4);
        assert!(ids.iter().all(|id| id.starts_with("11")));
        assert_eq!(
            report.summary["metrics"]["3_sequencer_steps"]["execute"]["p50"],
            100
        );
    }

    #[test]
    fn a_metric_without_data_says_so_instead_of_zero() {
        let report = Report::build(&[], 0, &["sched_switch".into()]);
        assert_eq!(report.summary["metrics"]["4_off_cpu"]["value"], "no data");
        assert_eq!(
            report.summary["metrics"]["7_tcp_health"]["value"],
            "no data"
        );
    }

    #[test]
    fn lost_events_mark_the_run_incomplete() {
        let report = Report::build(&[], 3, &[]);
        assert_eq!(report.summary["complete"], false);
        assert_eq!(report.summary["lost_events"], 3);
    }

    #[test]
    fn durations_are_microseconds_in_the_trace() {
        let events = [
            step(Kind::OffCpuStart, 1, 1_000, 0),
            step(Kind::OffCpuEnd, 1, 3_500, 0),
        ];
        let report = Report::build(&events, 0, &["sched_switch".into()]);
        let span = report.trace["traceEvents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "off-CPU")
            .unwrap()
            .clone();
        assert_eq!(span["dur"], 2.5);
    }

    #[test]
    fn parses_the_probe_record_layout() {
        let mut bytes = vec![0u8; RECORD_LEN];
        bytes[0..4].copy_from_slice(&2u32.to_ne_bytes());
        bytes[4..8].copy_from_slice(&3u32.to_ne_bytes());
        bytes[8..12].copy_from_slice(&42u32.to_ne_bytes());
        bytes[16..24].copy_from_slice(&99u64.to_ne_bytes());
        let event = Event::parse(&bytes).unwrap();
        assert_eq!(event.kind, Kind::StepEnd(Step::Execute));
        assert_eq!((event.tid, event.ts), (42, 99));
    }
}
