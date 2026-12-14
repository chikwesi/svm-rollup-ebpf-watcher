use anchor_lang::prelude::*;

use crate::{
    constants::{COMMITMENT_SEED, CONFIG_SEED, TREASURY_SEED, WALLET_RENT_RESERVE},
    error::SettlementError,
    state::{Commitment, Config, Treasury},
};

#[derive(Accounts)]
pub struct Commit<'info> {
    #[account(seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The wallet locks its own SOL. It signs elsewhere nothing.
    pub wallet: Signer<'info>,
    #[account(mut, seeds = [TREASURY_SEED], bump = treasury.bump)]
    pub treasury: Account<'info, Treasury>,
    #[account(
        init,
        payer = payer,
        space = 8 + Commitment::INIT_SPACE,
        seeds = [COMMITMENT_SEED, wallet.key().as_ref()],
        bump,
    )]
    pub commitment: Account<'info, Commitment>,
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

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
