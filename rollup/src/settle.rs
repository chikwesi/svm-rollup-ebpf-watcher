//! The settlement boundary: everything that talks to the local chain.
//!
//! Configuration comes from the environment, never from a hard-coded address, so
//! the same binary works against Surfpool or any other cluster that hosts the
//! program.

use std::{env, str::FromStr};

use anchor_lang::{AccountDeserialize, InstructionData};
use anyhow::{anyhow, ensure, Context, Result};
use solana_commitment_config::CommitmentConfig;
use solana_instruction::{AccountMeta, Instruction};
use solana_keypair::{read_keypair_file, Keypair};
use solana_pubkey::Pubkey;
use solana_rpc_client::rpc_client::RpcClient;
use solana_signature::Signature;
use solana_signer::Signer;
use solana_transaction::Transaction;

use settlement::state::Commitment;

/// Which mode produced a result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SettlementStatus {
    NotConfigured,
    Configured,
}

impl std::fmt::Display for SettlementStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotConfigured => f.write_str("not_configured"),
            Self::Configured => f.write_str("configured"),
        }
    }
}

/// What the sequencer needs from the chain. Defined here, by its consumer, so the
/// sequencer can be tested with a chain that fails on purpose.
pub trait SettlementChain: Send {
    /// What a wallet locked when it joined.
    fn commitment_amount(&self, wallet: Pubkey) -> Result<u64>;
    /// Pays a wallet's final balance back; returns the chain transaction signature.
    fn exit(&self, wallet: Pubkey, final_balance: u64) -> Result<Signature>;
}

impl SettlementChain for Settlement {
    fn commitment_amount(&self, wallet: Pubkey) -> Result<u64> {
        Settlement::commitment_amount(self, wallet)
    }

    fn exit(&self, wallet: Pubkey, final_balance: u64) -> Result<Signature> {
        Settlement::exit(self, wallet, final_balance)
    }
}

/// Talks to the settlement program. Holds the only key that may pay wallets out.
pub struct Settlement {
    program_id: Pubkey,
    rpc: RpcClient,
    sequencer: Keypair,
    fee_payer: Keypair,
}

impl Settlement {
    /// Builds the client if `ROLLUP_SETTLEMENT_PROGRAM_ID` is set.
    ///
    /// Every other variable is then required: a half-configured settlement would
    /// fail on the first exit instead of at start-up.
    pub fn from_env(cluster_url: &str) -> Result<Option<Self>> {
        let Some(program_id) = env::var("ROLLUP_SETTLEMENT_PROGRAM_ID").ok() else {
            return Ok(None);
        };
        let sequencer_path = env::var("ROLLUP_SETTLEMENT_SEQUENCER_KEYPAIR").context(
            "ROLLUP_SETTLEMENT_SEQUENCER_KEYPAIR is required when settlement is configured",
        )?;
        let fee_payer_path = env::var("ROLLUP_SETTLEMENT_FEE_PAYER_KEYPAIR").context(
            "ROLLUP_SETTLEMENT_FEE_PAYER_KEYPAIR is required when settlement is configured",
        )?;

        Ok(Some(Self {
            program_id: Pubkey::from_str(&program_id)
                .context("ROLLUP_SETTLEMENT_PROGRAM_ID is not a public key")?,
            rpc: RpcClient::new_with_commitment(
                cluster_url.to_owned(),
                CommitmentConfig::confirmed(),
            ),
            sequencer: read_keypair_file(&sequencer_path)
                .map_err(|error| anyhow!("reading {sequencer_path}: {error}"))?,
            fee_payer: read_keypair_file(&fee_payer_path)
                .map_err(|error| anyhow!("reading {fee_payer_path}: {error}"))?,
        }))
    }

    pub fn status(&self) -> SettlementStatus {
        SettlementStatus::Configured
    }

    /// Pays `final_balance` to the wallet and returns it to System ownership.
    pub fn exit(&self, wallet: Pubkey, final_balance: u64) -> Result<Signature> {
        let ix = Instruction {
            program_id: self.program_id,
            accounts: vec![
                AccountMeta::new_readonly(self.pda(&[b"config"]), false),
                AccountMeta::new_readonly(self.sequencer.pubkey(), true),
                AccountMeta::new(wallet, false),
                AccountMeta::new(self.pda(&[b"treasury"]), false),
                AccountMeta::new(self.pda(&[b"commitment", wallet.as_ref()]), false),
                AccountMeta::new(self.fee_payer.pubkey(), true),
            ],
            data: settlement::instruction::Exit { final_balance }.data(),
        };
        let blockhash = self.rpc.get_latest_blockhash()?;
        let transaction = Transaction::new_signed_with_payer(
            &[ix],
            Some(&self.fee_payer.pubkey()),
            &[&self.sequencer, &self.fee_payer],
            blockhash,
        );
        self.rpc
            .send_and_confirm_transaction(&transaction)
            .context("sending the exit for {wallet}")
    }

    /// What a wallet locked when it joined, read from its commitment account.
    pub fn commitment_amount(&self, wallet: Pubkey) -> Result<u64> {
        let address = self.pda(&[b"commitment", wallet.as_ref()]);
        let account = self.rpc.get_account(&address).with_context(|| {
            format!("{wallet} has no commitment account; it has not joined the rollup")
        })?;
        ensure!(
            account.owner == self.program_id,
            "{address} is not owned by the settlement program"
        );

        // The program's own layout: 8-byte discriminator, then the fields.
        let commitment = Commitment::try_deserialize(&mut account.data.as_slice())
            .context("decoding the commitment account")?;
        ensure!(commitment.active, "{wallet} has already left the rollup");
        ensure!(
            commitment.wallet == wallet,
            "the commitment at {address} belongs to another wallet"
        );
        Ok(commitment.amount)
    }

    fn pda(&self, seeds: &[&[u8]]) -> Pubkey {
        Pubkey::find_program_address(seeds, &self.program_id).0
    }
}

impl std::fmt::Debug for Settlement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settlement")
            .field("program_id", &self.program_id)
            .field("sequencer", &self.sequencer.pubkey())
            .finish_non_exhaustive()
    }
}
