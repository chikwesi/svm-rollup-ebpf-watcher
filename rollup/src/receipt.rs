//! What a wallet holder sees after a transfer.

use serde::Serialize;
use solana_transaction::versioned::TransactionVersion;

/// The outcome of one submission.
#[derive(Clone, Debug, Serialize)]
pub struct Receipt {
    pub signature: String,
    /// `"legacy"`, `0` or `1`, as Solana RPC reports it.
    pub version: TransactionVersion,
    pub status: Status,
    /// Why execution failed; absent on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Lamports charged to the payer, including any priority fee.
    pub fee: u64,
    pub compute_units_consumed: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Landed and changed state.
    Executed,
    /// Landed, paid its fee, and changed nothing else.
    Failed,
}

/// Why a submission never produced a receipt. None of these charge a fee.
#[derive(Debug, thiserror::Error)]
pub enum SubmitError {
    #[error("{0}")]
    Invalid(String),
    #[error("transaction already processed")]
    AlreadyProcessed,
    /// The SVM could not charge the fee payer.
    #[error("{0}")]
    Rejected(String),
    /// A wallet that takes part in the transfer has not joined the rollup.
    #[error("{0}")]
    NotJoined(String),
}

impl SubmitError {
    pub fn invalid(reason: impl ToString) -> Self {
        Self::Invalid(reason.to_string())
    }
}
