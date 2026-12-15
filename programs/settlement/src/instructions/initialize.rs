//! `initialize`: one-time setup of the config and the treasury.

use anchor_lang::prelude::*;

use crate::{
    constants::{CONFIG_SEED, TREASURY_SEED},
    error::SettlementError,
    state::{Config, Treasury},
};

/// Accounts for `initialize`. Both PDAs have fixed seeds, so there is exactly one
/// config and one treasury per deployed program.
#[derive(Accounts)]
pub struct Initialize<'info> {
    /// CHECK: the sequencer key is stored as data; it does not sign here.
    pub sequencer: UncheckedAccount<'info>,
    #[account(
        init,
        payer = payer,
        space = 8 + Config::INIT_SPACE,
        seeds = [CONFIG_SEED],
        bump,
    )]
    pub config: Account<'info, Config>,
    #[account(
        init,
        payer = payer,
        space = 8 + Treasury::INIT_SPACE,
        seeds = [TREASURY_SEED],
        bump,
    )]
    pub treasury: Account<'info, Treasury>,
    /// Pays rent for both accounts.
    #[account(mut)]
    pub payer: Signer<'info>,
    pub system_program: Program<'info, System>,
}

/// Stores the sequencer key and the treasury address. Refuses a second call.
pub fn handle_initialize(ctx: Context<Initialize>, sequencer: Pubkey) -> Result<()> {
    // `init` already fails on a second call; the explicit check says why.
    require!(
        ctx.accounts.config.sequencer == Pubkey::default(),
        SettlementError::AlreadyInitialized
    );

    let config = &mut ctx.accounts.config;
    config.sequencer = sequencer;
    config.treasury = ctx.accounts.treasury.key();
    config.bump = ctx.bumps.config;
    ctx.accounts.treasury.bump = ctx.bumps.treasury;
    Ok(())
}
