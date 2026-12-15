use anchor_lang::prelude::*;

/// One per program: who may settle.
#[account]
#[derive(InitSpace)]
pub struct Config {
    /// The only key that may call `exit`.
    pub sequencer: Pubkey,
    /// The treasury PDA, stored so `exit` can check the account it is given.
    pub treasury: Pubkey,
    /// PDA bump, stored so later instructions do not search for it again.
    pub bump: u8,
}

/// One per wallet that has joined: what it locked, and whether it is still in.
#[account]
#[derive(InitSpace)]
pub struct Commitment {
    /// The wallet this commitment belongs to; `exit` checks it matches.
    pub wallet: Pubkey,
    /// Lamports locked at join. The rollup starts the wallet at this balance.
    pub amount: u64,
    /// True from `commit` until `exit`; a second `exit` is refused.
    pub active: bool,
}

/// One per program: the lamports of every joined wallet, plus the rollup fees.
/// It holds no data of its own; its lamport balance is the point.
#[account]
#[derive(InitSpace)]
pub struct Treasury {
    /// PDA bump, stored so later instructions do not search for it again.
    pub bump: u8,
}
