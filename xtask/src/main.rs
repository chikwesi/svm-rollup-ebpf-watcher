//! Project tasks, run inside the Lima VM as `cargo xtask <task>`.
//!
//! The local chain runs on the Mac (see DECISIONS.md); start it first with
//! `scripts/bootstrap-chain.sh` there.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{bail, ensure, Context, Result};

const USAGE: &str = "\
Usage: cargo xtask <task>

Tasks:
  verify            Format check, clippy with warnings denied, every test
  run               One normal-load run with measurement; results in runs/<time>/
  run --no-probes   The same scenario without measurement (for the cost check)
  demo              A short measured run for the live demo (3 wallets, 30 transfers)
  cost              A run without and a run with probes; compares median latency";

/// The chain as the VM sees it: Surfpool on the Mac.
const CHAIN_URL: &str = "http://host.lima.internal:8899";
const ROLLUP_URL: &str = "http://127.0.0.1:8080";
const ROLLUP_BINARY: &str = "target/release/rollup";

/// The normal-load scenario from docs/user-stories.md, "Measurable limits".
const NORMAL: Scenario = Scenario {
    wallets: 10,
    rate_per_second: 20,
    seconds: 60,
};

/// The same path as `run`, small enough to show live in about three minutes.
const DEMO: Scenario = Scenario {
    wallets: 3,
    rate_per_second: 5,
    seconds: 6,
};

#[derive(Clone, Copy)]
struct Scenario {
    wallets: u32,
    rate_per_second: u32,
    seconds: u32,
}

/// Measurement may slow the median transfer by at most this much.
const MAX_COST_PERCENT: f64 = 5.0;

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let root = project_root()?;
    env::set_current_dir(&root)?;
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["verify"] => verify(),
        ["run"] => run(Probes::On, NORMAL).map(|_| ()),
        ["run", "--no-probes"] => run(Probes::Off, NORMAL).map(|_| ()),
        ["demo"] => run(Probes::On, DEMO).map(|_| ()),
        ["cost"] => cost(),
        _ => bail!("{USAGE}"),
    }
}

fn project_root() -> Result<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .context("xtask lives one level below the project root")
}

fn verify() -> Result<()> {
    cargo(&["fmt", "--all", "--check"], ".")?;
    cargo(
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
        ".",
    )?;
    cargo(&["test", "--workspace"], ".")?;
    // The settlement rules run against the built program, in their own workspace.
    ensure!(
        Path::new("target/deploy/settlement.so").exists(),
        "target/deploy/settlement.so is missing: build it on the Mac with \
         cargo build-sbf --manifest-path programs/settlement/Cargo.toml"
    );
    cargo(&["test"], "programs/settlement-tests")?;
    println!("verify: all checks passed");
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Probes {
    On,
    Off,
}

/// One run of the scenario. Returns the folder it wrote.
fn run(probes: Probes, scenario: Scenario) -> Result<PathBuf> {
    ensure!(
        chain_is_up(),
        "the local chain at {CHAIN_URL} does not answer; run scripts/bootstrap-chain.sh on the Mac"
    );
    let program_id = program_id()?;

    cargo(
        &[
            "build",
            "--release",
            "-p",
            "rollup",
            "-p",
            "client",
            "-p",
            "collector",
        ],
        ".",
    )?;
    ensure_markers_survive()?;

    let dir = PathBuf::from("runs").join(timestamp());
    fs::create_dir_all(&dir)?;

    let _rollup = Rollup::start(&dir, &program_id)?;
    let collector = match probes {
        Probes::On => Some(Collector::start(_rollup.pid(), &dir)?),
        Probes::Off => None,
    };

    let started = Instant::now();
    let output = Command::new("target/release/client")
        .args([
            "run",
            "keys/payer.json",
            &program_id,
            CHAIN_URL,
            ROLLUP_URL,
            &scenario.wallets.to_string(),
            &scenario.rate_per_second.to_string(),
            &scenario.seconds.to_string(),
        ])
        .stderr(Stdio::inherit())
        .output()
        .context("running the load client")?;
    ensure!(output.status.success(), "the load client failed");
    fs::write(dir.join("client.json"), &output.stdout)?;

    if let Some(collector) = collector {
        collector.finish()?;
        // A run with traffic over loopback must see packets. A zero here means the
        // classifier attached but never fired, and the summary would present a
        // missing metric as a real zero.
        let summary: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dir.join("summary.json"))?)?;
        let packets = summary["metrics"]["1_ingress"]["packets"]
            .as_u64()
            .unwrap_or(0);
        ensure!(
            packets > 0,
            "the ingress classifier saw no loopback packets; the run has no metric 1"
        );
    }

    fs::write(
        dir.join("settings.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "probes": probes == Probes::On,
            "wallets": scenario.wallets,
            "rate_per_second": scenario.rate_per_second,
            "seconds": scenario.seconds,
            "wall_clock_seconds": started.elapsed().as_secs_f64(),
            "chain": CHAIN_URL,
            "versions": versions(),
        }))?,
    )?;
    println!("run: results in {}", dir.display());
    Ok(dir)
}

fn cost() -> Result<()> {
    let without = median_latency(&run(Probes::Off, NORMAL)?)?;
    let with = median_latency(&run(Probes::On, NORMAL)?)?;
    let percent = (with as f64 - without as f64) / without as f64 * 100.0;
    println!("cost: median transfer {without} µs without probes, {with} µs with; {percent:+.1}%");
    ensure!(
        percent < MAX_COST_PERCENT,
        "measurement slows the median transfer by {percent:.1}%, above {MAX_COST_PERCENT}%"
    );
    Ok(())
}

fn median_latency(dir: &Path) -> Result<u64> {
    let text = fs::read_to_string(dir.join("client.json"))?;
    let json: serde_json::Value = serde_json::from_str(&text)?;
    json["latency_us"]["p50"]
        .as_u64()
        .context("latency_us.p50 in client.json")
}

/// The rollup for one run, killed when dropped.
struct Rollup(Child);

impl Rollup {
    fn start(dir: &Path, program_id: &str) -> Result<Self> {
        let root = env::current_dir()?;
        let log = fs::File::create(dir.join("rollup.log"))?;
        let child = Command::new(ROLLUP_BINARY)
            .env("ROLLUP_BIND", "127.0.0.1:8080")
            .env("ROLLUP_CLUSTER_URL", CHAIN_URL)
            .env("ROLLUP_SETTLEMENT_PROGRAM_ID", program_id)
            .env(
                "ROLLUP_SETTLEMENT_SEQUENCER_KEYPAIR",
                root.join("keys/sequencer.json"),
            )
            .env(
                "ROLLUP_SETTLEMENT_FEE_PAYER_KEYPAIR",
                root.join("keys/fee-payer.json"),
            )
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .context("starting the rollup")?;
        let rollup = Self(child);
        wait_for(|| http_ok(ROLLUP_URL), "the rollup to answer")?;
        Ok(rollup)
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Rollup {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The collector, started with sudo; `finish` stops it so it writes its files.
struct Collector {
    child: Child,
    dir: PathBuf,
}

impl Collector {
    fn start(rollup_pid: u32, dir: &Path) -> Result<Self> {
        let log = fs::File::create(dir.join("collector.log"))?;
        let child = Command::new("sudo")
            .args([
                "-n",
                "target/release/collector",
                &rollup_pid.to_string(),
                ROLLUP_BINARY,
            ])
            .arg(dir)
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .context("starting the collector with sudo")?;
        let collector = Self {
            child,
            dir: dir.to_path_buf(),
        };
        wait_for(
            || {
                fs::read_to_string(collector.dir.join("collector.log"))
                    .is_ok_and(|l| l.contains("attached"))
            },
            "the collector to attach",
        )?;
        Ok(collector)
    }

    fn finish(mut self) -> Result<()> {
        // sudo forwards SIGTERM to the collector.
        let status = Command::new("sudo")
            .args(["-n", "pkill", "-TERM", "-f", "target/release/collector"])
            .status()?;
        ensure!(status.success(), "could not stop the collector");
        let status = self.child.wait()?;
        ensure!(
            status.success(),
            "the collector failed; see {}/collector.log",
            self.dir.display()
        );
        ensure!(
            self.dir.join("summary.json").exists(),
            "the collector wrote no summary"
        );
        Ok(())
    }
}

/// The marker functions are what the probes attach to. Check they survived the
/// release build, and that they were not folded into one function: if both
/// symbols share an address, both probes fire on every call and every step
/// time is wrong.
fn ensure_markers_survive() -> Result<()> {
    let output = Command::new("nm")
        .arg(ROLLUP_BINARY)
        .output()
        .context("running nm")?;
    let symbols = String::from_utf8_lossy(&output.stdout);
    let address_of = |name: &str| {
        symbols
            .lines()
            .find(|line| line.ends_with(&format!(" {name}")))
            .and_then(|line| line.split_whitespace().next())
            .map(str::to_owned)
    };
    let begin = address_of("rollup_mark_begin").context("rollup_mark_begin is missing")?;
    let end = address_of("rollup_mark_end").context("rollup_mark_end is missing")?;
    ensure!(
        begin != end,
        "rollup_mark_begin and rollup_mark_end share address {begin} in {ROLLUP_BINARY}: \
         the release build folded them, so every step would be measured wrongly"
    );
    Ok(())
}

fn program_id() -> Result<String> {
    let text = fs::read_to_string("Anchor.toml")?;
    text.lines()
        .find_map(|line| line.strip_prefix("settlement = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .map(str::to_owned)
        .context("settlement program id in Anchor.toml")
}

fn chain_is_up() -> bool {
    Command::new("curl")
        .args([
            "-sf",
            "-m",
            "3",
            "-X",
            "POST",
            "-H",
            "content-type: application/json",
        ])
        .args([
            "-d",
            r#"{"jsonrpc":"2.0","id":1,"method":"getHealth"}"#,
            CHAIN_URL,
        ])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn http_ok(url: &str) -> bool {
    Command::new("curl")
        .args(["-sf", "-m", "2", url])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn wait_for(mut ready: impl FnMut() -> bool, what: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if ready() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(200));
    }
    bail!("timed out waiting for {what}")
}

fn versions() -> serde_json::Value {
    let text = |cmd: &str, arg: &str| {
        Command::new(cmd)
            .arg(arg)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_else(|_| "unknown".into())
    };
    serde_json::json!({
        "rollup": env!("CARGO_PKG_VERSION"),
        "rustc": text("rustc", "--version"),
        "kernel": text("uname", "-r"),
        "agave_svm": "4.4.1",
        "anchor_lang": "1.2.2",
    })
}

/// `YYYY-MM-DDTHH-MM-SSZ`, so runs sort by time and never overwrite each other.
fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}-{:02}-{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn cargo(args: &[&str], dir: &str) -> Result<()> {
    let status = Command::new("cargo")
        .args(args)
        .current_dir(dir)
        .status()
        .with_context(|| format!("running cargo {}", args.join(" ")))?;
    ensure!(status.success(), "cargo {} failed", args.join(" "));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_folders_are_named_by_date_and_time() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_801), (2026, 12, 14));
    }
}
