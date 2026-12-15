//! `exit`: the sequencer pays a leaving wallet its final rollup balance.

use anchor_lang::prelude::*;

use crate::{
    constants::{COMMITMENT_SEED, CONFIG_SEED, TREASURY_SEED},
    error::SettlementError,
    state::{Commitment, Config, Treasury},
};

/// Accounts for `exit`. Only the sequencer signs; the wallet does not, because
/// the rollup, not the wallet, knows the final balance.
#[derive(Accounts)]
pub struct Exit<'info> {
    /// Holds the sequencer key and the treasury address to check against.
    #[account(seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// Must be the key stored in `config`; checked in the handler.
    pub sequencer: Signer<'info>,
    /// CHECK: ownership and data are checked in the handler, which must explain
    /// every refusal by itself.
    #[account(mut)]
    pub wallet: UncheckedAccount<'info>,
    #[account(
        mut,
        seeds = [TREASURY_SEED],
        bump = treasury.bump,
        address = config.treasury @ SettlementError::InvalidTreasury,
    )]
    pub treasury: Account<'info, Treasury>,
    /// The wallet's commitment. Closed at the end, its rent returned to `payer`,
    /// so the same wallet can join again later.
    #[account(
        mut,
        close = payer,
        seeds = [COMMITMENT_SEED, wallet.key().as_ref()],
        bump,
    )]
    pub commitment: Account<'info, Commitment>,
    /// The rollup's fee payer; receives the closed commitment's rent.
    #[account(mut)]
    pub payer: Signer<'info>,
}

/// Checks, in order: who signs, whose commitment, still joined, still owned by
/// this program, and that the treasury can pay. Only then moves `final_balance`
/// to the wallet and gives the wallet back to the System program, so it can
/// spend again. Any failed check moves nothing.
pub fn handle_exit(ctx: Context<Exit>, final_balance: u64) -> Result<()> {
    // Authority first: nobody else may move locked SOL.
    require_keys_eq!(
        ctx.accounts.sequencer.key(),
        ctx.accounts.config.sequencer,
        SettlementError::UnauthorizedSequencer
    );
    // Then identity: this commitment belongs to this wallet.
    require_keys_eq!(
        ctx.accounts.commitment.wallet,
        ctx.accounts.wallet.key(),
        SettlementError::InvalidCommitment
    );
    require!(
        ctx.accounts.commitment.active,
        SettlementError::CommitmentInactive
    );
    // Then state: it is still ours, and it is empty.
    require_keys_eq!(
        *ctx.accounts.wallet.owner,
        crate::ID,
        SettlementError::WalletNotCommitted
    );
    require!(
        ctx.accounts.wallet.data_len() == 0,
        SettlementError::WalletHasData
    );
    // Then solvency, before anything moves.
    require!(
        ctx.accounts.treasury.get_lamports() >= final_balance,
        SettlementError::TreasuryInsufficient
    );

    ctx.accounts.treasury.sub_lamports(final_balance)?;
    ctx.accounts.wallet.add_lamports(final_balance)?;
    ctx.accounts.wallet.assign(&system_program::ID);
    ctx.accounts.commitment.active = false;
    Ok(())
}
