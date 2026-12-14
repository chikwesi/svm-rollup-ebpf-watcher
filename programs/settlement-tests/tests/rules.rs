//! One test per rule of the settlement program, from `docs/user-stories.md`.
//!
//! Runs the built program (`target/deploy/settlement.so`) in LiteSVM: no chain.

use anchor_lang::{InstructionData, ToAccountMetas};
use litesvm::LiteSVM;
use settlement::{constants::WALLET_RENT_RESERVE, error::SettlementError};
use solana_instruction::{AccountMeta, Instruction};
use solana_keypair::Keypair;
use solana_signer::Signer;
use solana_transaction::Transaction;
use solana_transaction_error::TransactionError;

type Address = anchor_lang::prelude::Pubkey;

const PROGRAM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/deploy/settlement.so");
const SOL: u64 = 1_000_000_000;
const SYSTEM: Address = anchor_lang::solana_program::system_program::ID;

struct Chain {
    svm: LiteSVM,
    payer: Keypair,
    sequencer: Keypair,
}

fn pda(seeds: &[&[u8]]) -> Address {
    Address::find_program_address(seeds, &settlement::ID).0
}

fn treasury() -> Address {
    pda(&[b"treasury"])
}

fn commitment(wallet: &Address) -> Address {
    pda(&[b"commitment", wallet.as_ref()])
}

impl Chain {
    /// A chain with the program deployed and settlement set up.
    fn new() -> Self {
        let mut svm = LiteSVM::new();
        svm.add_program_from_file(settlement::ID, PROGRAM)
            .expect("build the program first: cargo build-sbf --manifest-path programs/settlement/Cargo.toml");
        let payer = Keypair::new();
        let sequencer = Keypair::new();
        svm.airdrop(&payer.pubkey(), 100 * SOL).unwrap();
        let mut chain = Self { svm, payer, sequencer };
        chain.initialize(chain.sequencer.pubkey()).expect("first setup succeeds");
        chain
    }

    fn send(&mut self, ix: Instruction, signers: &[&Keypair]) -> Result<(), TransactionError> {
        let mut all: Vec<&Keypair> = vec![&self.payer];
        all.extend_from_slice(signers);
        let tx = Transaction::new_signed_with_payer(
            &[ix],
            Some(&self.payer.pubkey()),
            &all,
            self.svm.latest_blockhash(),
        );
        let result = self.svm.send_transaction(tx).map(|_| ()).map_err(|failed| failed.err);
        // A fresh blockhash per transaction, so a retry is a new transaction.
        self.svm.expire_blockhash();
        result
    }

    fn initialize(&mut self, sequencer: Address) -> Result<(), TransactionError> {
        let ix = Instruction {
            program_id: settlement::ID,
            accounts: settlement::accounts::Initialize {
                sequencer,
                config: pda(&[b"config"]),
                treasury: treasury(),
                payer: self.payer.pubkey(),
                system_program: SYSTEM,
            }
            .to_account_metas(None),
            data: settlement::instruction::Initialize { sequencer }.data(),
        };
        self.send(ix, &[])
    }

    /// A funded wallet that is not in the rollup yet.
    fn wallet(&mut self, lamports: u64) -> Keypair {
        let wallet = Keypair::new();
        self.svm.airdrop(&wallet.pubkey(), lamports).unwrap();
        wallet
    }

    /// Assign to the program and commit, in one transaction, as the client does.
    fn join(&mut self, wallet: &Keypair) -> Result<(), TransactionError> {
        let assign = Instruction {
            program_id: SYSTEM,
            accounts: vec![AccountMeta::new(wallet.pubkey(), true)],
            // System instruction 1 = Assign { owner }.
            data: [&1u32.to_le_bytes()[..], settlement::ID.as_ref()].concat(),
        };
        let commit = Instruction {
            program_id: settlement::ID,
            accounts: settlement::accounts::Commit {
                config: pda(&[b"config"]),
                wallet: wallet.pubkey(),
                treasury: treasury(),
                commitment: commitment(&wallet.pubkey()),
                payer: self.payer.pubkey(),
                system_program: SYSTEM,
            }
            .to_account_metas(None),
            data: settlement::instruction::Commit {}.data(),
        };
        let tx = Transaction::new_signed_with_payer(
            &[assign, commit],
            Some(&self.payer.pubkey()),
            &[&self.payer, wallet],
            self.svm.latest_blockhash(),
        );
        let result = self.svm.send_transaction(tx).map(|_| ()).map_err(|failed| failed.err);
        // A fresh blockhash per transaction, so a retry is a new transaction.
        self.svm.expire_blockhash();
        result
    }

    fn exit(&mut self, signer: &Keypair, wallet: &Address, final_balance: u64) -> Result<(), TransactionError> {
        let ix = Instruction {
            program_id: settlement::ID,
            accounts: settlement::accounts::Exit {
                config: pda(&[b"config"]),
                sequencer: signer.pubkey(),
                wallet: *wallet,
                treasury: treasury(),
                commitment: commitment(wallet),
                payer: self.payer.pubkey(),
            }
            .to_account_metas(None),
            data: settlement::instruction::Exit { final_balance }.data(),
        };
        let signer = signer.insecure_clone();
        self.send(ix, &[&signer])
    }

    fn balance(&self, address: &Address) -> u64 {
        self.svm.get_balance(address).unwrap_or(0)
    }

    fn owner(&self, address: &Address) -> Address {
        self.svm.get_account(address).expect("account exists").owner
    }
}

/// The custom error code Anchor gives a `SettlementError` variant.
fn code(error: SettlementError) -> u32 {
    anchor_lang::error::ERROR_CODE_OFFSET + error as u32
}

fn custom_error(result: Result<(), TransactionError>) -> Option<u32> {
    match result {
        Err(TransactionError::InstructionError(_, solana_instruction::error::InstructionError::Custom(c))) => Some(c),
        _ => None,
    }
}

#[test]
fn setting_up_twice_fails_and_the_first_setup_stays() {
    let mut chain = Chain::new();
    let intruder = Keypair::new().pubkey();
    assert!(chain.initialize(intruder).is_err());

    // The first sequencer can still settle: the config was not replaced.
    let wallet = chain.wallet(2 * SOL);
    chain.join(&wallet).unwrap();
    let sequencer = chain.sequencer.insecure_clone();
    chain.exit(&sequencer, &wallet.pubkey(), 0).expect("the original sequencer settles");
}

#[test]
fn joining_locks_everything_above_the_rent_reserve() {
    let mut chain = Chain::new();
    let wallet = chain.wallet(SOL + WALLET_RENT_RESERVE);
    let treasury_before = chain.balance(&treasury());

    chain.join(&wallet).unwrap();

    assert_eq!(chain.balance(&wallet.pubkey()), WALLET_RENT_RESERVE);
    assert_eq!(chain.balance(&treasury()), treasury_before + SOL);
    assert_eq!(chain.owner(&wallet.pubkey()), settlement::ID);
}

#[test]
fn joining_twice_fails_and_nothing_changes() {
    let mut chain = Chain::new();
    let wallet = chain.wallet(2 * SOL);
    chain.join(&wallet).unwrap();
    let treasury_before = chain.balance(&treasury());

    assert!(chain.join(&wallet).is_err());
    assert_eq!(chain.balance(&treasury()), treasury_before);
}

#[test]
fn only_the_sequencer_key_can_pay_out() {
    let mut chain = Chain::new();
    let wallet = chain.wallet(2 * SOL);
    chain.join(&wallet).unwrap();
    let treasury_before = chain.balance(&treasury());

    let intruder = Keypair::new();
    let result = chain.exit(&intruder, &wallet.pubkey(), SOL);

    assert_eq!(custom_error(result), Some(code(SettlementError::UnauthorizedSequencer)));
    assert_eq!(chain.balance(&treasury()), treasury_before);
}

#[test]
fn an_exit_larger_than_the_treasury_is_refused() {
    let mut chain = Chain::new();
    let wallet = chain.wallet(2 * SOL);
    chain.join(&wallet).unwrap();
    let too_much = chain.balance(&treasury()) + 1;
    let sequencer = chain.sequencer.insecure_clone();

    let result = chain.exit(&sequencer, &wallet.pubkey(), too_much);
    assert_eq!(custom_error(result), Some(code(SettlementError::TreasuryInsufficient)));
}

#[test]
fn leaving_pays_the_final_balance_on_top_of_the_reserve_and_returns_the_wallet() {
    let mut chain = Chain::new();
    let bob = chain.wallet(SOL + WALLET_RENT_RESERVE);
    let alice = chain.wallet(SOL + WALLET_RENT_RESERVE);
    chain.join(&bob).unwrap();
    chain.join(&alice).unwrap();
    let sequencer = chain.sequencer.insecure_clone();

    // In the rollup Alice paid Bob 0.1 SOL (fee 5,000): Bob leaves first, as the
    // receiver, and is paid from the shared pool.
    let bob_final = SOL + 100_000_000;
    chain.exit(&sequencer, &bob.pubkey(), bob_final).unwrap();

    assert_eq!(chain.balance(&bob.pubkey()), WALLET_RENT_RESERVE + bob_final);
    assert_eq!(chain.owner(&bob.pubkey()), SYSTEM);
    assert!(chain.svm.get_account(&commitment(&bob.pubkey())).map_or(true, |a| a.lamports == 0));
}

#[test]
fn a_wallet_is_never_paid_out_twice() {
    let mut chain = Chain::new();
    let wallet = chain.wallet(2 * SOL);
    chain.join(&wallet).unwrap();
    let sequencer = chain.sequencer.insecure_clone();
    chain.exit(&sequencer, &wallet.pubkey(), SOL).unwrap();
    let after_first = chain.balance(&wallet.pubkey());

    assert!(chain.exit(&sequencer, &wallet.pubkey(), SOL).is_err());
    assert_eq!(chain.balance(&wallet.pubkey()), after_first);
}

#[test]
fn rollup_fees_stay_in_the_treasury() {
    let mut chain = Chain::new();
    let alice = chain.wallet(SOL + WALLET_RENT_RESERVE);
    let bob = chain.wallet(SOL + WALLET_RENT_RESERVE);
    chain.join(&alice).unwrap();
    chain.join(&bob).unwrap();
    let rent_of_treasury = chain.balance(&treasury()) - 2 * SOL;
    let sequencer = chain.sequencer.insecure_clone();

    // One rollup transfer of 0.1 SOL with a 5,000 lamport fee.
    chain.exit(&sequencer, &alice.pubkey(), SOL - 100_000_000 - 5_000).unwrap();
    chain.exit(&sequencer, &bob.pubkey(), SOL + 100_000_000).unwrap();

    assert_eq!(chain.balance(&treasury()), rent_of_treasury + 5_000);
}
