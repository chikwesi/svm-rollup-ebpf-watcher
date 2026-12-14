//! The sequencer: the one owner of the rollup's state.
//!
//! One thread takes messages in arrival order and runs one transfer at a time, so
//! no two transfers use an account at the same moment and the rollup needs no
//! account locks. Readers cannot see half a transaction.

use std::{
    collections::{HashSet, VecDeque},
    sync::{Arc, RwLock},
};

use agave_feature_set::{self as feature, FeatureSet};
use agave_reserved_account_keys::ReservedAccountKeys;
use anyhow::{anyhow, Result};
use solana_account::AccountSharedData;
use solana_clock::{Slot, MAX_PROCESSING_AGE};
use solana_fee::{self, FeeFeatures};
use solana_fee_structure::FeeStructure;
use solana_hash::Hash;
use solana_keypair::Keypair;
use solana_message::{v1, SanitizedMessage, SimpleAddressLoader};
use solana_packet::PACKET_DATA_SIZE;
use solana_program_runtime::{
    execution_budget::{SVMTransactionExecutionAndFeeBudgetLimits, SVMTransactionExecutionBudget},
    loaded_programs::{BlockRelation, ForkGraph, ProgramRuntimeEnvironments},
    program_cache_entry::ProgramCacheEntry,
    solana_sbpf::program::BuiltinFunctionDefinition,
};
use solana_pubkey::Pubkey;
use solana_rent::Rent;
use solana_runtime_transaction::{
    runtime_transaction::RuntimeTransaction, transaction_meta::TransactionMeta,
};
use solana_sdk_ids::system_program;
use solana_signature::Signature;
use solana_signer::Signer;
use solana_svm::{
    account_loader::CheckedTransactionDetails,
    transaction_processing_result::ProcessedTransaction,
    transaction_processor::{
        TransactionBatchProcessor, TransactionProcessingConfig, TransactionProcessingEnvironment,
    },
};
use solana_svm_transaction::svm_message::SVMStaticMessage;
use solana_system_interface::instruction::SystemInstruction;
use solana_system_program::system_processor;
use solana_transaction::{
    sanitized::{MessageHash, SanitizedTransaction, MAX_TX_ACCOUNT_LOCKS},
    versioned::{TransactionVersion, VersionedTransaction},
};
use tokio::sync::{mpsc, oneshot};

use crate::{
    markers::{self, Step},
    receipt::{Receipt, Status, SubmitError},
    settle::SettlementChain,
    store::Store,
};

/// Mainnet rent since SIMD-0437: 5080 lamports per byte, 650_240 per empty account.
const LAMPORTS_PER_BYTE: u64 = feature::set_lamports_per_byte_to_5080::LAMPORTS_PER_BYTE;

/// Account locks per transaction while `increase_tx_account_lock_limit` is inactive.
const BASE_TX_ACCOUNT_LOCKS: usize = 64;

/// How many recent blockhashes the rollup accepts, as a validator does.
const BLOCKHASH_QUEUE: usize = MAX_PROCESSING_AGE;

/// Agave 4.4.1 features that Mainnet had not activated, so the rollup runs with
/// the same behaviour as the sample's snapshot.
const MAINNET_INACTIVE_FEATURES: [Pubkey; 37] = [
    feature::full_inflation::devnet_and_testnet::ID,
    feature::stake_raise_minimum_delegation_to_1_sol::ID,
    feature::blake3_syscall_enabled::ID,
    feature::zk_token_sdk_enabled::ID,
    feature::libsecp256k1_fail_on_bad_count::ID,
    feature::increase_tx_account_lock_limit::ID,
    feature::enable_big_mod_exp_syscall::ID,
    feature::virtual_address_space_adjustments::ID,
    feature::account_data_direct_mapping::ID,
    feature::include_loaded_accounts_data_size_in_fee_calculation::ID,
    feature::remaining_compute_units_syscall_enabled::ID,
    feature::enable_loader_v4::ID,
    feature::enable_zk_transfer_with_fee::ID,
    feature::enable_zk_proof_from_account::ID,
    feature::chained_merkle_conflict_duplicate_proofs::ID,
    feature::verify_retransmitter_signature::ID,
    feature::vote_only_retransmitter_signed_fec_sets::ID,
    feature::deprecate_legacy_vote_ixs::ID,
    feature::disable_sbpf_v0_execution::ID,
    feature::reenable_sbpf_v0_execution::ID,
    feature::disable_sbpf_v0_v1_v2_deployment::ID,
    feature::enable_extend_program_checked::ID,
    feature::raise_cpi_nesting_limit_to_8::ID,
    feature::enforce_correct_proof_size::ID,
    feature::set_lamports_per_byte_to_2575::ID,
    feature::set_lamports_per_byte_to_1322::ID,
    feature::set_lamports_per_byte_to_696::ID,
    feature::block_revenue_sharing::ID,
    feature::vote_account_initialize_v2::ID,
    feature::direct_account_pointers_in_program_input::ID,
    feature::enable_sha512_syscall::ID,
    feature::set_lamports_per_byte_to_6960::ID,
    feature::alpenglow_fast_leader_handover::ID,
    feature::relax_fee_payer_constraint::ID,
    feature::double_disinflation_rate::ID,
    feature::remove_inactive_stakes::ID,
    feature::loader_v3_set_program_data_to_elf_length::ID,
];

/// A transaction that passed sanitization and signature checks.
type ValidTransaction = RuntimeTransaction<SanitizedTransaction>;

/// Everything the sequencer can be asked to do. Each request carries its reply.
pub enum Request {
    Blockhash {
        reply: oneshot::Sender<Hash>,
    },
    Submit {
        /// The serialized transaction, exactly as a validator would receive it.
        wire_transaction: Vec<u8>,
        reply: oneshot::Sender<std::result::Result<Receipt, SubmitError>>,
    },
    Receipt {
        signature: Signature,
        reply: oneshot::Sender<Option<Receipt>>,
    },
    Balance {
        address: Pubkey,
        reply: oneshot::Sender<Option<u64>>,
    },
    Join {
        address: Pubkey,
        reply: oneshot::Sender<Result<u64>>,
    },
    Exit {
        address: Pubkey,
        reply: oneshot::Sender<Result<Signature>>,
    },
}

// The rollup has one chain and no forks.
struct SingleChain;

impl ForkGraph for SingleChain {
    fn relationship(&self, a: Slot, b: Slot) -> BlockRelation {
        if a == b {
            BlockRelation::Equal
        } else {
            BlockRelation::Unrelated
        }
    }
}

/// The state owner. Not `Clone`: it lives on one thread.
pub struct Sequencer {
    store: Store,
    recent_blockhashes: VecDeque<Hash>,
    feature_set: FeatureSet,
    reserved_account_keys: HashSet<Pubkey>,
    processor: TransactionBatchProcessor<SingleChain>,
    environment: TransactionProcessingEnvironment,
    settlement: Option<Box<dyn SettlementChain>>,
    // The program cache holds only a Weak reference to this graph.
    _chain: Arc<RwLock<SingleChain>>,
}

impl Sequencer {
    /// Prepares the SVM once: features, program cache, builtins and the environment
    /// every transaction executes in.
    pub fn new(store: Store, settlement: Option<Box<dyn SettlementChain>>) -> Result<Self> {
        let mut feature_set = FeatureSet::all_enabled();
        for feature_id in &MAINNET_INACTIVE_FEATURES {
            feature_set.deactivate(feature_id);
        }
        let mut reserved_account_keys = ReservedAccountKeys::default();
        reserved_account_keys.update_active_set(&feature_set);

        let processor = TransactionBatchProcessor::new_uninitialized(0, 0);
        let chain = Arc::new(RwLock::new(SingleChain));
        processor
            .global_program_cache
            .write()
            .map_err(|_| anyhow!("program cache lock poisoned"))?
            .set_fork_graph(Arc::downgrade(&chain));
        processor.add_builtin(
            system_program::id(),
            ProgramCacheEntry::new_builtin(system_processor::Entrypoint::register),
        );

        // Native System transfers need no SBF loader or syscall environment.
        let runtime = processor.program_runtime_environment.clone();
        let environment = TransactionProcessingEnvironment {
            blockhash: Hash::default(),
            blockhash_lamports_per_signature: FeeStructure::default().lamports_per_signature,
            alpenglow_migration_succeeded: feature_set.is_active(&feature::alpenglow::ID),
            epoch_total_stake: 0,
            feature_set: feature_set.runtime_features(),
            program_runtime_environments: ProgramRuntimeEnvironments::new(runtime.clone(), runtime),
            rent: Rent::with_lamports_per_byte(LAMPORTS_PER_BYTE),
        };

        Ok(Self {
            store,
            recent_blockhashes: VecDeque::new(),
            feature_set,
            reserved_account_keys: reserved_account_keys.active,
            processor,
            environment,
            settlement,
            _chain: chain,
        })
    }

    /// The scheduler loop. Blocks until the channel closes.
    pub fn run(mut self, mut receiver: mpsc::Receiver<Request>) {
        while let Some(request) = receiver.blocking_recv() {
            match request {
                Request::Blockhash { reply } => {
                    let _ = reply.send(self.issue_blockhash());
                }
                Request::Submit {
                    wire_transaction,
                    reply,
                } => {
                    let result = self.execute(&wire_transaction);
                    if reply.send(result).is_err() {
                        log::debug!("caller left; a committed receipt remains available");
                    }
                }
                Request::Receipt { signature, reply } => {
                    let _ = reply.send(self.store.receipt(&signature).cloned());
                }
                Request::Balance { address, reply } => {
                    let _ = reply.send(self.store.balance(&address));
                }
                Request::Join { address, reply } => {
                    let result = self.join(address);
                    let _ = reply.send(result);
                }
                Request::Exit { address, reply } => {
                    let result = self.exit(address).map_err(|error| anyhow!("{error:#}"));
                    let _ = reply.send(result);
                }
            }
        }
    }

    /// Adds a wallet whose SOL is locked on chain. The balance is read from the
    /// commitment account, so the rollup cannot be told a number the chain does not
    /// hold.
    fn join(&mut self, address: Pubkey) -> Result<u64> {
        // Joining again would reset the balance to what was locked on chain and
        // undo every transfer since: refuse, and change nothing.
        if self.store.is_joined(&address) {
            return Err(anyhow!("{address} has already joined the rollup"));
        }
        let settlement = self
            .settlement
            .as_ref()
            .ok_or_else(|| anyhow!("settlement is not configured"))?;
        let amount = settlement.commitment_amount(address)?;
        self.store.join(address, amount);
        Ok(amount)
    }

    fn issue_blockhash(&mut self) -> Hash {
        // A fresh hash per request makes two identical payments distinct signatures.
        let blockhash = Hash::new_from_array(Keypair::new().pubkey().to_bytes());
        if self.recent_blockhashes.len() == BLOCKHASH_QUEUE {
            self.recent_blockhashes.pop_front();
        }
        self.recent_blockhashes.push_back(blockhash);
        blockhash
    }

    fn exit(&mut self, address: Pubkey) -> Result<Signature> {
        let settlement = self
            .settlement
            .as_ref()
            .ok_or_else(|| anyhow!("settlement is not configured"))?;
        let final_balance = self
            .store
            .balance(&address)
            .ok_or_else(|| anyhow!("{address} is not in the rollup"))?;

        // The chain pays first. The wallet is removed only after it confirms, so a
        // failed exit leaves the balance in place and the holder can try again.
        // The marker reads 64 bytes: the wallet address, then zeros.
        let mut id = [0u8; 64];
        id[..32].copy_from_slice(&address.to_bytes());
        let signature = markers::timed(Step::Settle, &id, || {
            settlement.exit(address, final_balance)
        })?;
        self.store.leave(&address);
        Ok(signature)
    }

    /// One transaction, one phase after another. The markers around each phase are
    /// where the probes attach, so the timeline names the same steps as this code.
    fn execute(&mut self, wire_transaction: &[u8]) -> std::result::Result<Receipt, SubmitError> {
        // Decode and validate run before the signature is parsed, so they are marked
        // with the wire bytes; the first 64 bytes of a legacy or v0 transaction are
        // its signature, which is what the collector matches on.
        let transaction = markers::timed(Step::Decode, wire_transaction, || {
            self.decode(wire_transaction)
        })?;
        let transaction = markers::timed(Step::Validate, wire_transaction, || {
            self.validate(transaction)
        })?;

        let message = transaction.message();
        self.ensure_joined(message)?;

        let signature = *transaction.signature();
        let checked = self.budget(&transaction)?;

        let signature_bytes = signature.as_ref();
        let processed = markers::timed(Step::Execute, signature_bytes, || {
            self.process(&transaction, checked)
        })?;
        let receipt = markers::timed(Step::Commit, signature_bytes, || {
            self.commit(wire_transaction, &transaction, processed)
        });
        Ok(receipt)
    }

    /// Phase 1: wire bytes become a transaction inside its version's size limit.
    ///
    /// Agave: `precheck_transaction` and `translate_to_runtime_view`
    /// https://github.com/anza-xyz/agave/blob/v4.4.1/core/src/banking_stage/transaction_scheduler/receive_and_buffer.rs#L64
    fn decode(
        &self,
        wire_transaction: &[u8],
    ) -> std::result::Result<VersionedTransaction, SubmitError> {
        let is_v1 = wire_transaction.first() == Some(&v1::V1_PREFIX);
        let size_limit = if is_v1 {
            v1::MAX_TRANSACTION_SIZE
        } else {
            PACKET_DATA_SIZE
        };
        if wire_transaction.len() > size_limit {
            return Err(SubmitError::invalid(format!(
                "transaction is {} bytes; the limit for its version is {size_limit}",
                wire_transaction.len()
            )));
        }
        if is_v1 && !self.feature_set.is_active(&feature::enable_tx_v1::ID) {
            return Err(SubmitError::invalid("v1 transactions are not enabled"));
        }
        wincode::deserialize_exact(wire_transaction).map_err(SubmitError::invalid)
    }

    /// Phase 2: signatures, sanitization, account locks, blockhash age, the
    /// SOL-transfer rule and replay protection.
    ///
    /// Agave: `run_transaction_task` (sigverify) and `check_blockhash_age`
    /// https://github.com/anza-xyz/agave/blob/v4.4.1/core/src/sigverify.rs#L266
    fn validate(
        &self,
        transaction: VersionedTransaction,
    ) -> std::result::Result<ValidTransaction, SubmitError> {
        let message_hash = transaction
            .verify_and_hash_message()
            .map_err(SubmitError::invalid)?;

        // No address lookup table program, so v0 lookups cannot resolve.
        let transaction = RuntimeTransaction::<SanitizedTransaction>::try_create(
            transaction,
            MessageHash::Precomputed(message_hash),
            None,
            SimpleAddressLoader::Disabled,
            &self.reserved_account_keys,
        )
        .map_err(SubmitError::invalid)?;

        let message = transaction.message();
        SanitizedTransaction::validate_account_locks(message, self.account_lock_limit())
            .map_err(SubmitError::invalid)?;

        if !self.recent_blockhashes.contains(message.recent_blockhash()) {
            return Err(SubmitError::invalid(
                "blockhash is not one this rollup issued recently",
            ));
        }
        if message.instructions().is_empty() {
            return Err(SubmitError::invalid(
                "at least one SOL transfer is required",
            ));
        }
        for (program_id, instruction) in message.program_instructions_iter() {
            if *program_id != system_program::id() {
                return Err(SubmitError::invalid(
                    "the rollup accepts SOL transfers only",
                ));
            }
            let instruction: SystemInstruction =
                solana_bincode::limited_deserialize(&instruction.data, PACKET_DATA_SIZE as u64)
                    .map_err(SubmitError::invalid)?;
            if !matches!(instruction, SystemInstruction::Transfer { .. }) {
                return Err(SubmitError::invalid(
                    "only System Transfer instructions are accepted",
                ));
            }
        }
        if self.store.is_processed(transaction.signature()) {
            return Err(SubmitError::AlreadyProcessed);
        }
        Ok(transaction)
    }

    fn account_lock_limit(&self) -> usize {
        if self.environment.feature_set.increase_tx_account_lock_limit {
            MAX_TX_ACCOUNT_LOCKS
        } else {
            BASE_TX_ACCOUNT_LOCKS
        }
    }

    /// Every writable account must have locked SOL behind it on the chain;
    /// otherwise the rollup could move a balance that nothing backs.
    fn ensure_joined(&self, message: &SanitizedMessage) -> std::result::Result<(), SubmitError> {
        for (index, address) in message.account_keys().iter().enumerate() {
            if message.is_writable(index) && !self.store.is_joined(address) {
                return Err(SubmitError::NotJoined(format!(
                    "{address} has not joined the rollup"
                )));
            }
        }
        Ok(())
    }

    /// Phase 3 (budget): compute limits and the fee, derived as a validator derives them.
    ///
    /// Agave: `check_compute_budget_and_limits`, `calculate_fee_details`
    /// https://github.com/anza-xyz/agave/blob/v4.4.1/runtime/src/bank/check_transactions.rs#L148
    fn budget(
        &self,
        transaction: &ValidTransaction,
    ) -> std::result::Result<CheckedTransactionDetails, SubmitError> {
        let configuration = transaction
            .transaction_configuration(&self.feature_set)
            .map_err(SubmitError::invalid)?;

        let fee_details = solana_fee::calculate_fee_details(
            transaction,
            self.environment.blockhash_lamports_per_signature,
            configuration.priority_fee_lamports,
            FeeFeatures {},
        );

        let budget = SVMTransactionExecutionBudget {
            compute_unit_limit: u64::from(configuration.compute_unit_limit),
            heap_size: configuration.updated_heap_bytes,
            ..SVMTransactionExecutionBudget::new_with_defaults(
                self.environment.feature_set.raise_cpi_nesting_limit_to_8,
            )
        };

        Ok(CheckedTransactionDetails::new(
            None,
            SVMTransactionExecutionAndFeeBudgetLimits {
                budget,
                loaded_accounts_data_size_limit: configuration.loaded_accounts_data_size_limit,
                fee_details,
            },
        ))
    }

    /// Phase 4 (execute): the SVM loads the accounts, charges the fee and runs the
    /// instructions. From this call on, the rollup runs the validator's own code.
    ///
    /// Agave: `TransactionBatchProcessor::load_and_execute_sanitized_transactions`
    /// https://github.com/anza-xyz/agave/blob/v4.4.1/svm/src/transaction_processor.rs#L454
    fn process(
        &mut self,
        transaction: &ValidTransaction,
        checked: CheckedTransactionDetails,
    ) -> std::result::Result<ProcessedTransaction, SubmitError> {
        self.environment.blockhash = *transaction.message().recent_blockhash();

        let output = self.processor.load_and_execute_sanitized_transactions(
            &self.store,
            std::slice::from_ref(transaction),
            vec![Ok(checked)],
            &self.environment,
            &TransactionProcessingConfig::default(),
        );

        output
            .processing_results
            .into_iter()
            .next()
            .ok_or_else(|| SubmitError::Rejected("the SVM returned no result".into()))?
            .map_err(|error| SubmitError::Rejected(error.to_string()))
    }

    /// Phase 5 (commit): store the account changes and the receipt together.
    ///
    /// Agave: `Committer::commit_transactions` and `Bank::commit_transactions`
    /// https://github.com/anza-xyz/agave/blob/v4.4.1/core/src/banking_stage/committer.rs#L60
    fn commit(
        &mut self,
        wire_transaction: &[u8],
        transaction: &ValidTransaction,
        processed: ProcessedTransaction,
    ) -> Receipt {
        let message = transaction.message();
        let signature = *transaction.signature();
        let outcome = processed.status();

        let receipt = Receipt {
            signature: signature.to_string(),
            version: match message {
                SanitizedMessage::Legacy(_) => TransactionVersion::LEGACY,
                SanitizedMessage::V0(_) => TransactionVersion::Number(0),
                SanitizedMessage::V1(_) => TransactionVersion::Number(1),
            },
            status: if outcome.is_ok() {
                Status::Executed
            } else {
                Status::Failed
            },
            error: outcome.as_ref().err().map(ToString::to_string),
            fee: processed.fee_details().total_fee(),
            compute_units_consumed: processed.executed_units(),
        };

        let accounts: Vec<(Pubkey, AccountSharedData)> = match processed {
            // Only what the SVM itself would store after a successful transaction.
            ProcessedTransaction::Executed(executed) if outcome.is_ok() => executed
                .loaded_transaction
                .accounts
                .into_iter()
                .zip(executed.loaded_transaction.touched_flags)
                .enumerate()
                .filter(|(index, (_, touched))| {
                    *touched
                        && message.is_writable(*index)
                        && (!message.is_invoked(*index) || message.is_instruction_account(*index))
                })
                .map(|(_, (account, _))| account)
                .collect(),
            // Never keep the partial writes a failed execution leaves behind.
            ProcessedTransaction::Executed(executed) => {
                rollback(&executed.loaded_transaction.rollback_accounts)
            }
            ProcessedTransaction::FeesOnly(fees_only) => rollback(&fees_only.rollback_accounts),
            ProcessedTransaction::NoOp(_) => Vec::new(),
        };

        let _ = wire_transaction;
        self.store.commit(signature, receipt.clone(), accounts);
        receipt
    }
}

fn rollback(
    accounts: &solana_svm::rollback_accounts::RollbackAccounts,
) -> Vec<(Pubkey, AccountSharedData)> {
    accounts
        .into_iter()
        .map(|(address, account)| (*address, account.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    //! One test per rule of the "Pay another wallet" and "Join" stories.

    use solana_keypair::Keypair;
    use solana_message::{
        v1::{Message, TransactionConfig},
        VersionedMessage,
    };
    use solana_system_interface::instruction as system_instruction;

    use super::*;

    const FEE: u64 = 5_000;
    const ALICE_START: u64 = 1_000_000_000;
    const BOB_START: u64 = 1_000_000_000;
    const TRANSFER_CONFIG: TransactionConfig = TransactionConfig::empty()
        .with_compute_unit_limit(150)
        .with_loaded_accounts_data_size_limit(32 * 1024);

    struct World {
        sequencer: Sequencer,
        alice: Keypair,
        bob: Keypair,
    }

    fn world() -> World {
        let alice = Keypair::new();
        let bob = Keypair::new();
        let mut store = Store::new();
        store.join(alice.pubkey(), ALICE_START);
        store.join(bob.pubkey(), BOB_START);
        World {
            sequencer: Sequencer::new(store, None).expect("the SVM sets up"),
            alice,
            bob,
        }
    }

    fn transfer(sequencer: &mut Sequencer, from: &Keypair, to: &Pubkey, lamports: u64) -> Vec<u8> {
        let blockhash = sequencer.issue_blockhash();
        let instruction = system_instruction::transfer(&from.pubkey(), to, lamports);
        let message = Message::try_compile_with_config(
            &from.pubkey(),
            &[instruction],
            blockhash,
            TRANSFER_CONFIG,
        )
        .expect("message compiles");
        let transaction = VersionedTransaction::try_new(VersionedMessage::V1(message), &[from])
            .expect("transaction signs");
        wincode::serialize(&transaction).expect("transaction serializes")
    }

    #[test]
    fn a_transfer_moves_the_amount_and_charges_the_fee() {
        let mut w = world();
        let wire = transfer(&mut w.sequencer, &w.alice, &w.bob.pubkey(), 100_000_000);
        let receipt = w.sequencer.execute(&wire).expect("accepted");

        assert_eq!(receipt.status, Status::Executed);
        assert_eq!(receipt.fee, FEE);
        assert_eq!(
            w.sequencer.store.balance(&w.alice.pubkey()),
            Some(ALICE_START - 100_000_000 - FEE)
        );
        assert_eq!(
            w.sequencer.store.balance(&w.bob.pubkey()),
            Some(BOB_START + 100_000_000)
        );
    }

    #[test]
    fn the_same_transfer_sent_twice_is_refused_without_a_fee() {
        let mut w = world();
        let wire = transfer(&mut w.sequencer, &w.alice, &w.bob.pubkey(), 1_000);
        w.sequencer.execute(&wire).expect("first is accepted");
        let after_first = w.sequencer.store.balance(&w.alice.pubkey());

        let second = w.sequencer.execute(&wire);
        assert!(matches!(second, Err(SubmitError::AlreadyProcessed)));
        assert_eq!(w.sequencer.store.balance(&w.alice.pubkey()), after_first);
    }

    #[test]
    fn a_wallet_that_has_not_joined_cannot_be_paid() {
        let mut w = world();
        let stranger = Keypair::new().pubkey();
        let wire = transfer(&mut w.sequencer, &w.alice, &stranger, 1_000_000);

        assert!(matches!(
            w.sequencer.execute(&wire),
            Err(SubmitError::NotJoined(_))
        ));
        assert_eq!(
            w.sequencer.store.balance(&w.alice.pubkey()),
            Some(ALICE_START)
        );
    }

    #[test]
    fn a_wallet_that_has_not_joined_cannot_pay() {
        let mut w = world();
        let stranger = Keypair::new();
        let wire = transfer(&mut w.sequencer, &stranger, &w.bob.pubkey(), 1_000);

        assert!(matches!(
            w.sequencer.execute(&wire),
            Err(SubmitError::NotJoined(_))
        ));
        assert_eq!(w.sequencer.store.balance(&w.bob.pubkey()), Some(BOB_START));
    }

    #[test]
    fn a_failed_transfer_pays_its_fee_and_changes_nothing_else() {
        let mut w = world();
        // More than Alice has: the transfer fails inside the System program.
        let wire = transfer(&mut w.sequencer, &w.alice, &w.bob.pubkey(), ALICE_START * 2);
        let receipt = w.sequencer.execute(&wire).expect("lands as failed");

        assert_eq!(receipt.status, Status::Failed);
        assert_eq!(
            w.sequencer.store.balance(&w.alice.pubkey()),
            Some(ALICE_START - FEE)
        );
        assert_eq!(w.sequencer.store.balance(&w.bob.pubkey()), Some(BOB_START));
    }

    #[test]
    fn malformed_bytes_are_refused_without_a_fee() {
        let mut w = world();
        assert!(matches!(
            w.sequencer.execute(&[1, 2, 3]),
            Err(SubmitError::Invalid(_))
        ));
        assert_eq!(
            w.sequencer.store.balance(&w.alice.pubkey()),
            Some(ALICE_START)
        );
    }

    #[test]
    fn a_payer_that_cannot_cover_the_fee_is_refused() {
        let poor = Keypair::new();
        let bob = Keypair::new();
        let mut store = Store::new();
        store.join(poor.pubkey(), FEE - 1);
        store.join(bob.pubkey(), BOB_START);
        let mut sequencer = Sequencer::new(store, None).expect("the SVM sets up");
        let wire = transfer(&mut sequencer, &poor, &bob.pubkey(), 1);

        assert!(matches!(
            sequencer.execute(&wire),
            Err(SubmitError::Rejected(_))
        ));
        assert_eq!(sequencer.store.balance(&poor.pubkey()), Some(FEE - 1));
    }

    #[test]
    fn joining_twice_is_refused_and_keeps_the_balance() {
        let mut w = world();
        let wire = transfer(&mut w.sequencer, &w.alice, &w.bob.pubkey(), 1_000);
        w.sequencer.execute(&wire).expect("accepted");
        let before = w.sequencer.store.balance(&w.alice.pubkey());

        assert!(w.sequencer.join(w.alice.pubkey()).is_err());
        assert_eq!(w.sequencer.store.balance(&w.alice.pubkey()), before);
    }

    /// A chain that refuses every exit until told otherwise.
    struct FlakyChain {
        accept: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl SettlementChain for FlakyChain {
        fn commitment_amount(&self, _wallet: Pubkey) -> Result<u64> {
            Ok(ALICE_START)
        }

        fn exit(&self, _wallet: Pubkey, _final_balance: u64) -> Result<Signature> {
            if self.accept.load(std::sync::atomic::Ordering::SeqCst) {
                Ok(Signature::default())
            } else {
                Err(anyhow!("the chain did not answer"))
            }
        }
    }

    #[test]
    fn a_failed_leave_keeps_the_wallet_and_its_balance_and_can_be_retried() {
        let accept = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let alice = Keypair::new();
        let mut store = Store::new();
        store.join(alice.pubkey(), ALICE_START);
        let chain = FlakyChain {
            accept: accept.clone(),
        };
        let mut sequencer = Sequencer::new(store, Some(Box::new(chain))).expect("the SVM sets up");

        assert!(sequencer.exit(alice.pubkey()).is_err());
        assert_eq!(sequencer.store.balance(&alice.pubkey()), Some(ALICE_START));
        assert!(sequencer.store.is_joined(&alice.pubkey()));

        accept.store(true, std::sync::atomic::Ordering::SeqCst);
        sequencer.exit(alice.pubkey()).expect("the retry succeeds");
        assert_eq!(sequencer.store.balance(&alice.pubkey()), None);
        assert!(!sequencer.store.is_joined(&alice.pubkey()));
    }

    #[test]
    fn leaving_without_having_joined_is_refused() {
        let accept = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let chain = FlakyChain { accept };
        let mut sequencer =
            Sequencer::new(Store::new(), Some(Box::new(chain))).expect("the SVM sets up");
        assert!(sequencer.exit(Keypair::new().pubkey()).is_err());
    }

    #[test]
    fn the_marker_symbols_survive_in_the_binary() {
        // Taking their addresses keeps the linker honest in test builds too.
        let begin = markers::rollup_mark_begin as *const () as usize;
        let end = markers::rollup_mark_end as *const () as usize;
        assert_ne!(begin, end);
    }
}
