use anchor_lang::prelude::*;

/// One per program: who may settle.
#[account]
#[derive(InitSpace)]
pub struct Config {
    /// The only key that may call `exit`.
    pub sequencer: Pubkey,
    /// The treasury PDA, stored so `exit` can check the account it is given.
    pub treasury: Pubkey,
    pub bump: u8,
}

/// One per wallet that has joined: what it locked, and whether it is still in.
#[account]
#[derive(InitSpace)]
pub struct Commitment {
    pub wallet: Pubkey,
    pub amount: u64,
    pub active: bool,
}

/// One per program: the lamports of every joined wallet, plus the rollup fees.
#[account]
#[derive(InitSpace)]
pub struct Treasury {
    pub bump: u8,
}
