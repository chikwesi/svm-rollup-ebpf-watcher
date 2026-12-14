//! The rollup server: read the configuration, build the parts, wire them, run.
//!
//! One thread owns the state (the sequencer). The HTTP server holds only a channel
//! to it, so no lock is shared between them and no handler can see half a transfer.

use std::{env, thread};

use anyhow::{ensure, Context, Result};
use tokio::sync::mpsc;

mod api;
mod markers;
mod receipt;
mod sequencer;
mod settle;
mod store;

use api::Api;
use sequencer::Sequencer;
use settle::{Settlement, SettlementChain, SettlementStatus};
use store::Store;

/// How many requests may wait for the sequencer before senders block.
const QUEUE: usize = 128;

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::init_from_env(env_logger::Env::new().default_filter_or("info"));

    let bind = env::var("ROLLUP_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let cluster_url = env::var("ROLLUP_CLUSTER_URL").ok();
    let genesis = env::var("ROLLUP_GENESIS").ok();

    ensure!(
        cluster_url.is_some() || genesis.is_some(),
        "set ROLLUP_CLUSTER_URL to the local chain's RPC URL, or ROLLUP_GENESIS to a \
         genesis JSON file, or both"
    );
    ensure!(
        cluster_url.is_some() || env::var_os("ROLLUP_SETTLEMENT_PROGRAM_ID").is_none(),
        "settlement requires ROLLUP_CLUSTER_URL"
    );

    let settlement = match cluster_url.as_deref() {
        Some(url) => Settlement::from_env(url)?,
        None => None,
    };
    let settlement_status = settlement
        .as_ref()
        .map(Settlement::status)
        .unwrap_or(SettlementStatus::NotConfigured);

    let mut store = Store::new();
    if let Some(path) = &genesis {
        store
            .load_genesis(std::path::Path::new(path))
            .with_context(|| format!("loading genesis from {path}"))?;
    }

    let settlement = settlement.map(|client| Box::new(client) as Box<dyn SettlementChain>);
    let sequencer = Sequencer::new(store, settlement)?;
    let (sender, receiver) = mpsc::channel(QUEUE);

    let worker = thread::Builder::new()
        .name("sequencer".into())
        .spawn(move || sequencer.run(receiver))
        .context("spawning the sequencer thread")?;

    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .with_context(|| format!("binding {bind}"))?;
    log::info!(
        "rollup listening on http://{bind}; state in memory, settlement {}",
        settlement_status
    );

    let result = axum::serve(listener, Api::new(sender, settlement_status).router())
        .with_graceful_shutdown(shutdown_signal())
        .await;

    // Dropping the sender closes the channel, which ends the sequencer loop.
    result.context("HTTP server stopped with an error")?;
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("sequencer thread panicked"))?;
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
