//! `commit`: a wallet joins the rollup by locking its SOL in the treasury.

use anchor_lang::prelude::*;

use crate::{
    constants::{COMMITMENT_SEED, CONFIG_SEED, TREASURY_SEED, WALLET_RENT_RESERVE},
    error::SettlementError,
    state::{Commitment, Config, Treasury},
};

/// Accounts for `commit`. The client sends a System `Assign` (wallet to this
/// program) and then `commit`, in one transaction, so the wallet cannot spend the
/// locked SOL while it is in the rollup.
#[derive(Accounts)]
pub struct Commit<'info> {
    /// Proves the program was initialized.
    #[account(seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The joining wallet. It must sign: only its owner can lock its SOL.
    pub wallet: Signer<'info>,
    /// Receives everything above the wallet's rent reserve.
    #[account(mut, seeds = [TREASURY_SEED], bump = treasury.bump)]
    pub treasury: Account<'info, Treasury>,
    /// Created here, one per wallet. `init` also stops a wallet joining twice.
    #[account(
        init,
        payer = payer,
        space = 8 + Commitment::INIT_SPACE,
        seeds = [COMMITMENT_SEED, wallet.key().as_ref()],
        bump,
    )]
    pub commitment: Account<'info, Commitment>,
    /// Pays the commitment account's rent (the rollup's fee payer).
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

/// Moves `balance - WALLET_RENT_RESERVE` lamports to the treasury and records it.
/// Refuses a wallet with data, or one that would have nothing left to lock.
pub fn handle_commit(ctx: Context<Commit>) -> Result<()> {
    let wallet = &ctx.accounts.wallet;
    // A program may take over an account only while it has no data.
    require!(wallet.data_is_empty(), SettlementError::WalletHasData);

    let balance = wallet.get_lamports();
    let amount = balance
        .checked_sub(WALLET_RENT_RESERVE)
        .filter(|amount| *amount > 0)
        .ok_or(SettlementError::InsufficientCommitBalance)?;

    // The wallet hands itself to the program with a System `Assign` in the same
    // transaction; from here it can no longer spend, and the treasury holds the SOL.
    ctx.accounts.treasury.add_lamports(amount)?;
    wallet.sub_lamports(amount)?;

    let commitment = &mut ctx.accounts.commitment;
    commitment.wallet = wallet.key();
    commitment.amount = amount;
    commitment.active = true;
    Ok(())
}
