use anchor_lang::prelude::*;

use crate::{
    constants::{COMMITMENT_SEED, CONFIG_SEED, TREASURY_SEED},
    error::SettlementError,
    state::{Commitment, Config, Treasury},
};

#[derive(Accounts)]
pub struct Exit<'info> {
    #[account(seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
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
    #[account(
        mut,
        close = payer,
        seeds = [COMMITMENT_SEED, wallet.key().as_ref()],
        bump,
    )]
    pub commitment: Account<'info, Commitment>,
    #[account(mut)]
    pub payer: Signer<'info>,
}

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
