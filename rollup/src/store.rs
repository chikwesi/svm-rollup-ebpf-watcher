//! The rollup's memory: balances of joined wallets, receipts, and the record of
//! which addresses still have SOL locked behind them on the chain.
//!
//! Owned by the sequencer thread. Lost on restart (stated in the README).

use std::collections::{HashMap, HashSet};

use solana_account::{AccountSharedData, ReadableAccount, WritableAccount};
use solana_pubkey::Pubkey;
use solana_signature::Signature;
use solana_svm_callback::{InvokeContextCallback, TransactionProcessingCallback};

use crate::receipt::Receipt;

/// The rollup's whole state.
#[derive(Default)]
pub struct Store {
    accounts: HashMap<Pubkey, AccountSharedData>,
    receipts: HashMap<Signature, Receipt>,
    /// Addresses whose SOL is locked by the settlement program.
    joined: HashSet<Pubkey>,
}

impl Store {
    /// Starts with the System program alone. Every other account comes from genesis
    /// or has joined through settlement.
    pub fn new() -> Self {
        let mut system = AccountSharedData::empty(1, &solana_sdk_ids::native_loader::id());
        system.set_executable(true);
        let mut store = Self::default();
        store
            .accounts
            .insert(solana_sdk_ids::system_program::id(), system);
        store
    }

    /// Adds a wallet that has committed its SOL on chain. Its rollup balance is the
    /// committed amount: the same number the chain's commitment account records.
    pub fn join(&mut self, address: Pubkey, lamports: u64) {
        let account = AccountSharedData::empty(lamports, &solana_sdk_ids::system_program::id());
        self.accounts.insert(address, account);
        self.joined.insert(address);
    }

    pub fn is_joined(&self, address: &Pubkey) -> bool {
        self.joined.contains(address)
    }

    pub fn balance(&self, address: &Pubkey) -> Option<u64> {
        self.accounts.get(address).map(ReadableAccount::lamports)
    }

    pub fn receipt(&self, signature: &Signature) -> Option<&Receipt> {
        self.receipts.get(signature)
    }

    pub fn is_processed(&self, signature: &Signature) -> bool {
        self.receipts.contains_key(signature)
    }

    /// Removes a wallet after the chain has paid it out.
    pub fn leave(&mut self, address: &Pubkey) {
        self.accounts.remove(address);
        self.joined.remove(address);
    }

    /// Stores the account changes and the receipt as one step.
    ///
    /// A failed transaction keeps only its fee: the caller passes only the rollback
    /// accounts in that case, never the partial writes the SVM left behind.
    pub fn commit(
        &mut self,
        signature: Signature,
        receipt: Receipt,
        accounts: impl IntoIterator<Item = (Pubkey, AccountSharedData)>,
    ) {
        for (address, account) in accounts {
            if account.lamports() == 0 {
                // An account left without lamports no longer exists.
                self.accounts.remove(&address);
            } else {
                self.accounts.insert(address, account);
            }
        }
        self.receipts.insert(signature, receipt);
    }
}

/// Genesis: the balances the rollup starts with, before any wallet joins.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Genesis {
    accounts: Vec<GenesisAccount>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct GenesisAccount {
    address: String,
    lamports: u64,
}

impl Store {
    /// Loads System-owned accounts from a genesis file. These are test balances:
    /// they are not backed by locked SOL, so a transaction touching one is refused
    /// unless settlement is not configured.
    pub fn load_genesis(&mut self, path: &std::path::Path) -> anyhow::Result<()> {
        use anyhow::Context;

        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let genesis: Genesis =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        for account in genesis.accounts {
            let address = account
                .address
                .parse::<Pubkey>()
                .with_context(|| format!("genesis address {}", account.address))?;
            let data =
                AccountSharedData::empty(account.lamports, &solana_sdk_ids::system_program::id());
            self.accounts.insert(address, data);
            self.joined.insert(address);
        }
        Ok(())
    }
}

// The SVM reads every account of a transaction through this callback.
impl TransactionProcessingCallback for Store {
    fn get_account_shared_data(&self, pubkey: &Pubkey) -> Option<AccountSharedData> {
        self.accounts.get(pubkey).cloned()
    }
}

impl InvokeContextCallback for Store {}
