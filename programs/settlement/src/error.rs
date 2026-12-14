use anchor_lang::prelude::*;

/// One variant per refusal, so a test can assert which rule fired.
#[error_code]
pub enum SettlementError {
    #[msg("the treasury does not belong to this program's config")]
    InvalidTreasury,
    #[msg("the wallet is not owned by the settlement program")]
    WalletNotCommitted,
    #[msg("a joined wallet must have no data")]
    WalletHasData,
    #[msg("the wallet cannot pay the rent reserve and something to join with")]
    InsufficientCommitBalance,
    #[msg("the signer is not the configured sequencer")]
    UnauthorizedSequencer,
    #[msg("the commitment was created for a different wallet")]
    InvalidCommitment,
    #[msg("the wallet has already left")]
    CommitmentInactive,
    #[msg("the treasury cannot fund this exit")]
    TreasuryInsufficient,
    #[msg("the config already exists")]
    AlreadyInitialized,
}
