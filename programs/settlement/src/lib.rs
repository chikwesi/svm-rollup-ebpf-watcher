//! Holds SOL that wallets have locked into the rollup, and pays it back when a
//! wallet leaves.
//!
//! The sequencer is trusted: the program cannot check that a final balance is the
//! true rollup balance. It checks only that the caller is the configured sequencer
//! and that the treasury can pay.

use anchor_lang::prelude::*;

pub mod constants;
pub mod error;
pub mod instructions;
pub mod state;

pub use constants::*;
pub use error::*;
pub use instructions::*;
pub use state::*;

declare_id!("8kghxCa5NQVRqhVXggfh8Gnqjk4vDEmLeNGu3eLMeLyL");

#[program]
pub mod settlement {
    use super::*;

    /// Stores the sequencer key, once. Creates the treasury.
    pub fn initialize(ctx: Context<Initialize>, sequencer: Pubkey) -> Result<()> {
        instructions::initialize::handle_initialize(ctx, sequencer)
    }

    /// Locks the signing wallet's spendable SOL into the treasury.
    pub fn commit(ctx: Context<Commit>) -> Result<()> {
        instructions::commit::handle_commit(ctx)
    }

    /// Pays a wallet's final rollup balance back and returns it to System ownership.
    pub fn exit(ctx: Context<Exit>, final_balance: u64) -> Result<()> {
        instructions::exit::handle_exit(ctx, final_balance)
    }
}
