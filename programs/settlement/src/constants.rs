/// Seeds of the one config account. It holds the sequencer key.
pub const CONFIG_SEED: &[u8] = b"config";

/// Seeds of the one treasury account. It holds every locked lamport.
pub const TREASURY_SEED: &[u8] = b"treasury";

/// Seeds of a wallet's commitment account, followed by the wallet's key.
pub const COMMITMENT_SEED: &[u8] = b"commitment";

/// Rent-exempt minimum of an account without data, at 5080 lamports per byte.
/// A wallet keeps this much on chain so that it stays a valid account after exit.
pub const WALLET_RENT_RESERVE: u64 = 650_240;
