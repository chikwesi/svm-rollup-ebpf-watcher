//! The wallet client: join, pay, check, leave, and run the normal-load scenario.
//!
//! Spoken commands:
//!   client initialize <payer.json> <sequencer-pubkey> <program-id> <rpc-url>
//!   client join   <wallet.json> <fee-payer.json> <program-id> <rpc-url> <rollup-url>
//!   client pay    <wallet.json> <to> <lamports> <rollup-url>
//!   client check  <signature|address> <rollup-url>
//!   client leave  <wallet.json> <rollup-url>
//!   client run    <fee-payer.json> <program-id> <rpc-url> <rollup-url> [wallets] [rate] [seconds]

use std::{
    env,
    path::Path,
    process::ExitCode,
    str::FromStr,
    time::{Duration, Instant},
};

use anchor_lang::InstructionData;
use anyhow::{bail, Context, Result};
use base64::{prelude::BASE64_STANDARD, Engine};
use serde_json::{json, Value};
use solana_hash::Hash;
use solana_instruction::{AccountMeta, Instruction};
use solana_keypair::read_keypair_file;
use solana_message::{
    v1::{self, Message},
    VersionedMessage,
};
use solana_pubkey::Pubkey;
use solana_rpc_client::rpc_client::RpcClient;
use solana_signature::Signature;
use solana_signer::Signer;
use solana_system_interface::instruction as system_instruction;
use solana_transaction::versioned::VersionedTransaction;

const USAGE: &str = "\
Usage: client <command> ...

Commands:
  initialize <payer.json> <sequencer-pubkey> <program-id> <rpc-url>
  join  <wallet.json> <fee-payer.json> <program-id> <rpc-url> <rollup-url>
  pay   <wallet.json> <to> <lamports> <rollup-url>
  check <signature or address> <rollup-url>
  leave <wallet.json> <rollup-url>
  run   <fee-payer.json> <program-id> <rpc-url> <rollup-url> [wallets] [rate-per-second] [seconds]";

/// What the System program needs for one transfer, stated in the v1 message config.
const TRANSFER_CONFIG: v1::TransactionConfig = v1::TransactionConfig::empty()
    .with_compute_unit_limit(150)
    .with_loaded_accounts_data_size_limit(32 * 1024);

const DEFAULT_ROLLUP: &str = "http://127.0.0.1:8080";
const JOIN_LAMPORTS: u64 = 1_000_000_000;
const RENT_RESERVE: u64 = 650_240;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let (command, rest) = args.split_first().context(USAGE)?;
    match (command.as_str(), rest) {
        ("initialize", [payer, sequencer, program, rpc]) => {
            initialize(payer, sequencer, program, rpc).map(|_| ())
        }
        ("join", [wallet, payer, program, rpc, rollup]) => {
            join(wallet, payer, program, rpc, rollup).map(|_| ())
        }
        ("pay", [wallet, to, lamports, rollup]) => {
            let receipt = pay(wallet, to, parse(lamports)?, rollup)?;
            println!("{}", serde_json::to_string_pretty(&receipt)?);
            Ok(())
        }
        ("check", [what, rollup]) => check(what, rollup),
        ("leave", [wallet, rollup]) => leave(wallet, rollup).map(|_| ()),
        ("run", rest) if rest.len() >= 4 => scenario(rest),
        _ => bail!("{USAGE}"),
    }
}

fn parse<T: FromStr>(text: &str) -> Result<T>
where
    T::Err: std::fmt::Display,
{
    text.parse::<T>()
        .map_err(|error| anyhow::anyhow!("{text}: {error}"))
}

/// Sets up settlement once: stores the sequencer key and creates the treasury.
fn initialize(payer_path: &str, sequencer: &str, program_id: &str, rpc_url: &str) -> Result<Value> {
    let payer = read_keypair_file(payer_path)
        .map_err(|error| anyhow::anyhow!("reading {payer_path}: {error}"))?;
    let sequencer = Pubkey::from_str(sequencer).context("sequencer public key")?;
    let program = Pubkey::from_str(program_id).context("program id")?;
    let rpc = RpcClient::new_with_commitment(rpc_url.to_owned(), Default::default());

    let ix = Instruction {
        program_id: program,
        accounts: vec![
            AccountMeta::new_readonly(sequencer, false),
            AccountMeta::new(pda(&[b"config"], &program), false),
            AccountMeta::new(pda(&[b"treasury"], &program), false),
            AccountMeta::new(payer.pubkey(), true),
            AccountMeta::new_readonly(solana_sdk_ids::system_program::id(), false),
        ],
        data: settlement::instruction::Initialize { sequencer }.data(),
    };
    let blockhash = rpc.get_latest_blockhash()?;
    let transaction = solana_transaction::Transaction::new_signed_with_payer(
        &[ix],
        Some(&payer.pubkey()),
        &[&payer],
        blockhash,
    );
    let signature = rpc
        .send_and_confirm_transaction(&transaction)
        .context("sending initialize")?;
    println!("{}", json!({ "signature": signature.to_string() }));
    Ok(json!({ "signature": signature.to_string() }))
}

/// Locks the wallet's SOL in the settlement program, then tells the rollup.
fn join(
    wallet_path: &str,
    payer_path: &str,
    program_id: &str,
    rpc_url: &str,
    rollup_url: &str,
) -> Result<Value> {
    let wallet = read_keypair_file(wallet_path)
        .map_err(|error| anyhow::anyhow!("reading {wallet_path}: {error}"))?;
    let payer = read_keypair_file(payer_path)
        .map_err(|error| anyhow::anyhow!("reading {payer_path}: {error}"))?;
    let program = Pubkey::from_str(program_id).context("program id")?;
    let rpc = RpcClient::new_with_commitment(rpc_url.to_owned(), Default::default());

    let config = pda(&[b"config"], &program);
    let treasury = pda(&[b"treasury"], &program);
    let commitment = pda(&[b"commitment", wallet.pubkey().as_ref()], &program);

    // A program may take over the account only while it has no data, so the wallet
    // assigns itself to the program in the same transaction that commits.
    let assign = system_instruction::assign(&wallet.pubkey(), &program);
    let commit = Instruction {
        program_id: program,
        accounts: vec![
            AccountMeta::new_readonly(config, false),
            AccountMeta::new_readonly(wallet.pubkey(), true),
            AccountMeta::new(treasury, false),
            AccountMeta::new(commitment, false),
            AccountMeta::new(payer.pubkey(), true),
            AccountMeta::new_readonly(solana_sdk_ids::system_program::id(), false),
        ],
        data: settlement::instruction::Commit {}.data(),
    };

    let blockhash = rpc.get_latest_blockhash()?;
    let transaction = solana_transaction::Transaction::new_signed_with_payer(
        &[assign, commit],
        Some(&payer.pubkey()),
        &[&wallet, &payer],
        blockhash,
    );
    let signature = rpc
        .send_and_confirm_transaction(&transaction)
        .context("sending the commit")?;

    let joined = post(
        &format!("{rollup_url}/join"),
        &json!({ "address": wallet.pubkey().to_string() }),
    )?;
    Ok(json!({ "commit": signature.to_string(), "rollup": joined }))
}

/// Sends one transfer through the rollup and prints the receipt.
fn pay(wallet_path: &str, to: &str, lamports: u64, rollup_url: &str) -> Result<Value> {
    let wallet = read_keypair_file(wallet_path)
        .map_err(|error| anyhow::anyhow!("reading {wallet_path}: {error}"))?;
    let to = Pubkey::from_str(to).context("recipient address")?;

    let blockhash: Hash = get(&format!("{rollup_url}/blockhash"))?["blockhash"]
        .as_str()
        .context("blockhash in the answer")?
        .parse()
        .context("blockhash")?;

    // A v1 transaction, the current Mainnet format: it states its own compute and
    // data limits, which the rollup reads from the message config.
    let instruction = system_instruction::transfer(&wallet.pubkey(), &to, lamports);
    let message = Message::try_compile_with_config(
        &wallet.pubkey(),
        &[instruction],
        blockhash,
        TRANSFER_CONFIG,
    )
    .context("compiling the transfer message")?;
    let transaction = VersionedTransaction::try_new(VersionedMessage::V1(message), &[&wallet])?;
    let wire = wincode::serialize(&transaction).context("serializing the transaction")?;

    let receipt = post(
        &format!("{rollup_url}/submit"),
        &json!({ "sol_transaction": BASE64_STANDARD.encode(wire) }),
    )?;
    Ok(receipt)
}

/// Looks up a receipt by signature, or a balance by address.
fn check(what: &str, rollup_url: &str) -> Result<()> {
    let answer = if let Ok(signature) = Signature::from_str(what) {
        get(&format!("{rollup_url}/receipt/{signature}"))?
    } else {
        match Pubkey::from_str(what) {
            Ok(address) => get(&format!("{rollup_url}/account/{address}"))?,
            Err(_) => bail!("expected a transaction signature or a wallet address"),
        }
    };
    println!("{}", serde_json::to_string_pretty(&answer)?);
    Ok(())
}

/// Asks the rollup to pay the wallet's final balance back on chain.
fn leave(wallet_path: &str, rollup_url: &str) -> Result<Value> {
    let wallet = read_keypair_file(wallet_path)
        .map_err(|error| anyhow::anyhow!("reading {wallet_path}: {error}"))?;
    post(
        &format!("{rollup_url}/exit"),
        &json!({ "address": wallet.pubkey().to_string() }),
    )
}

/// The normal-load scenario: wallets join, pay each other, then everyone leaves.
///
/// Prints one line of JSON with the settings and the client-side latencies, which
/// is what the measurement-cost check compares against a run with probes off.
fn scenario(args: &[String]) -> Result<()> {
    let payer = &args[0];
    let program = &args[1];
    let rpc = &args[2];
    let rollup = args
        .get(3)
        .cloned()
        .unwrap_or_else(|| DEFAULT_ROLLUP.to_owned());
    let wallets: u32 = args.get(4).map(|v| parse(v)).transpose()?.unwrap_or(10);
    let rate: u32 = args.get(5).map(|v| parse(v)).transpose()?.unwrap_or(20);
    let seconds: u32 = args.get(6).map(|v| parse(v)).transpose()?.unwrap_or(60);

    let payer_key =
        read_keypair_file(payer).map_err(|error| anyhow::anyhow!("reading {payer}: {error}"))?;
    let rpc_client = RpcClient::new_with_commitment(rpc.to_owned(), Default::default());
    let dir = Path::new("target/scenario");
    std::fs::create_dir_all(dir)?;

    // One keypair per wallet, created once and reused by every run so balances and
    // addresses stay comparable.
    let mut keys = Vec::new();
    for index in 0..wallets {
        let path = dir.join(format!("wallet-{index}.json"));
        let key = if path.exists() {
            read_keypair_file(&path)
                .map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))?
        } else {
            let key = solana_keypair::Keypair::new();
            solana_keypair::write_keypair_file(&key, &path)
                .map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))?;
            key
        };
        // A reused key file starts at zero on a fresh chain, so top up whatever is
        // missing. Without this, a chain restart makes every run fail at the first
        // join.
        let target = JOIN_LAMPORTS + RENT_RESERVE;
        let balance = rpc_client.get_balance(&key.pubkey())?;
        if balance < target {
            fund(&rpc_client, &payer_key, &key.pubkey(), target - balance)?;
        }
        keys.push((path, key));
    }

    for (path, _) in &keys {
        join(&path.display().to_string(), payer, program, rpc, &rollup)?;
    }

    let expected = seconds as u64 * rate as u64;
    let interval = Duration::from_micros(1_000_000 / u64::from(rate));
    let started = Instant::now();
    let mut latencies = Vec::with_capacity(expected as usize);

    for index in 0..expected {
        let due = started + interval * index as u32;
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        let (from_path, _) = &keys[index as usize % keys.len()];
        let (_, to) = &keys[(index as usize + 1) % keys.len()];
        let at = Instant::now();
        pay(
            &from_path.display().to_string(),
            &to.pubkey().to_string(),
            1_000,
            &rollup,
        )
        .with_context(|| format!("transfer {index}"))?;
        latencies.push(at.elapsed().as_micros() as u64);
    }

    for (path, _) in &keys {
        leave(&path.display().to_string(), &rollup)?;
    }

    latencies.sort_unstable();
    let percentile = |p: usize| latencies[(latencies.len() - 1) * p / 100];
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "wallets": wallets,
            "rate_per_second": rate,
            "seconds": seconds,
            "transfers": expected,
            "latency_us": { "p50": percentile(50), "p90": percentile(90), "p99": percentile(99) },
        }))?
    );
    Ok(())
}

fn fund(
    rpc: &RpcClient,
    payer: &solana_keypair::Keypair,
    to: &Pubkey,
    lamports: u64,
) -> Result<()> {
    let blockhash = rpc.get_latest_blockhash()?;
    let instruction = system_instruction::transfer(&payer.pubkey(), to, lamports);
    let transaction = solana_transaction::Transaction::new_signed_with_payer(
        &[instruction],
        Some(&payer.pubkey()),
        &[payer],
        blockhash,
    );
    rpc.send_and_confirm_transaction(&transaction)
        .with_context(|| format!("funding {to}"))?;
    Ok(())
}

fn pda(seeds: &[&[u8]], program: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(seeds, program).0
}

fn get(url: &str) -> Result<Value> {
    let response = reqwest::blocking::get(url).with_context(|| format!("GET {url}"))?;
    let status = response.status();
    let body: Value = response
        .json()
        .with_context(|| format!("GET {url}: not JSON"))?;
    if !status.is_success() {
        bail!("GET {url}: {status}: {body}");
    }
    Ok(body)
}

fn post(url: &str, body: &Value) -> Result<Value> {
    let response = reqwest::blocking::Client::new()
        .post(url)
        .json(body)
        .send()
        .with_context(|| format!("POST {url}"))?;
    let status = response.status();
    let answer: Value = response
        .json()
        .with_context(|| format!("POST {url}: not JSON"))?;
    if !status.is_success() {
        bail!("POST {url}: {status}: {answer}");
    }
    Ok(answer)
}
