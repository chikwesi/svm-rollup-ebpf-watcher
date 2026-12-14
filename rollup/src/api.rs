//! The HTTP surface. Every handler turns the request into one message for the
//! sequencer and turns the answer into a status code; no handler touches state.

use std::str::FromStr;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{prelude::BASE64_STANDARD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::json;
use solana_pubkey::Pubkey;
use solana_signature::Signature;
use tokio::sync::{mpsc, oneshot};

use crate::{
    receipt::{Receipt, SubmitError},
    sequencer::Request,
    settle::SettlementStatus,
};

/// What every handler needs: a way to reach the sequencer, and the mode.
#[derive(Clone)]
pub struct Api {
    sequencer: mpsc::Sender<Request>,
    settlement: SettlementStatus,
}

impl Api {
    pub fn new(sequencer: mpsc::Sender<Request>, settlement: SettlementStatus) -> Self {
        Self {
            sequencer,
            settlement,
        }
    }

    pub fn router(self) -> Router {
        Router::new()
            .route("/", get(health))
            .route("/blockhash", get(blockhash))
            .route("/account/{address}", get(account))
            .route("/receipt/{signature}", get(receipt))
            .route("/submit", post(submit))
            .route("/join", post(join))
            .route("/exit", post(exit))
            .with_state(self)
    }
}

/// One error type for this boundary; `IntoResponse` maps it once.
enum ApiError {
    BadRequest(String),
    NotFound(String),
    Conflict(String),
    Unprocessable(String),
    Unavailable(String),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            Self::BadRequest(m) => (StatusCode::BAD_REQUEST, m),
            Self::NotFound(m) => (StatusCode::NOT_FOUND, m),
            Self::Conflict(m) => (StatusCode::CONFLICT, m),
            Self::Unprocessable(m) => (StatusCode::UNPROCESSABLE_ENTITY, m),
            Self::Unavailable(m) => (StatusCode::SERVICE_UNAVAILABLE, m),
        };
        (status, Json(json!({ "error": message }))).into_response()
    }
}

impl From<SubmitError> for ApiError {
    fn from(error: SubmitError) -> Self {
        match error {
            SubmitError::Invalid(reason) => Self::BadRequest(reason),
            SubmitError::AlreadyProcessed => Self::Conflict(error.to_string()),
            SubmitError::Rejected(reason) | SubmitError::NotJoined(reason) => {
                Self::Unprocessable(reason)
            }
        }
    }
}

/// Sends one request and waits for its reply.
async fn ask<T>(
    api: &Api,
    build: impl FnOnce(oneshot::Sender<T>) -> Request,
) -> Result<T, ApiError> {
    let (reply, response) = oneshot::channel();
    api.sequencer
        .send(build(reply))
        .await
        .map_err(|_| ApiError::Unavailable("sequencer unavailable".into()))?;
    response
        .await
        .map_err(|_| ApiError::Unavailable("sequencer stopped".into()))
}

fn address(text: &str) -> Result<Pubkey, ApiError> {
    Pubkey::from_str(text).map_err(|_| ApiError::BadRequest("invalid address".into()))
}

async fn health(State(api): State<Api>) -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "application": "rollup",
        "settlement": api.settlement.to_string(),
    }))
}

async fn blockhash(State(api): State<Api>) -> Result<Json<serde_json::Value>, ApiError> {
    let hash = ask(&api, |reply| Request::Blockhash { reply }).await?;
    Ok(Json(json!({ "blockhash": hash.to_string() })))
}

async fn account(
    State(api): State<Api>,
    Path(text): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let address = address(&text)?;
    let balance = ask(&api, |reply| Request::Balance { address, reply })
        .await?
        .ok_or_else(|| ApiError::NotFound("wallet is not in the rollup".into()))?;
    Ok(Json(
        json!({ "address": address.to_string(), "lamports": balance }),
    ))
}

async fn receipt(
    State(api): State<Api>,
    Path(text): Path<String>,
) -> Result<Json<Receipt>, ApiError> {
    let signature =
        Signature::from_str(&text).map_err(|_| ApiError::BadRequest("invalid signature".into()))?;
    ask(&api, |reply| Request::Receipt { signature, reply })
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::NotFound("no receipt for that signature".into()))
}

#[derive(Deserialize)]
struct SubmitBody {
    /// Base64 of the serialized transaction, as Solana's `sendTransaction` takes it.
    sol_transaction: String,
}

async fn submit(
    State(api): State<Api>,
    Json(body): Json<SubmitBody>,
) -> Result<Json<Receipt>, ApiError> {
    let wire_transaction = BASE64_STANDARD
        .decode(&body.sol_transaction)
        .map_err(|_| ApiError::BadRequest("sol_transaction must be base64".into()))?;
    let receipt = ask(&api, |reply| Request::Submit {
        wire_transaction,
        reply,
    })
    .await??;
    Ok(Json(receipt))
}

#[derive(Deserialize)]
struct AddressBody {
    address: String,
}

#[derive(Serialize)]
struct JoinResponse {
    address: String,
    lamports: u64,
}

async fn join(
    State(api): State<Api>,
    Json(body): Json<AddressBody>,
) -> Result<Json<JoinResponse>, ApiError> {
    let address = address(&body.address)?;
    let lamports = ask(&api, |reply| Request::Join { address, reply })
        .await?
        .map_err(|error| ApiError::Unprocessable(format!("{error:#}")))?;
    Ok(Json(JoinResponse {
        address: address.to_string(),
        lamports,
    }))
}

async fn exit(
    State(api): State<Api>,
    Json(body): Json<AddressBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let address = address(&body.address)?;
    let signature = ask(&api, |reply| Request::Exit { address, reply })
        .await?
        .map_err(|error| ApiError::Unprocessable(format!("{error:#}")))?;
    Ok(Json(json!({
        "address": address.to_string(),
        "signature": signature.to_string(),
    })))
}

#[cfg(test)]
mod tests {
    //! The "Check a payment" story, through the same HTTP routes a wallet holder
    //! uses, against a real sequencer thread.

    use axum::{body::Body, http::Request as HttpRequest};
    use http_body_util::BodyExt;
    use serde_json::Value;
    use solana_hash::Hash;
    use solana_keypair::Keypair;
    use solana_message::{
        v1::{Message, TransactionConfig},
        VersionedMessage,
    };
    use solana_signer::Signer;
    use solana_system_interface::instruction as system_instruction;
    use solana_transaction::versioned::VersionedTransaction;
    use tower::ServiceExt;

    use super::*;
    use crate::{sequencer::Sequencer, store::Store};

    const ALICE_START: u64 = 1_000_000_000;
    const BOB_START: u64 = 1_000_000_000;
    const FEE: u64 = 5_000;

    struct Rollup {
        router: Router,
        alice: Keypair,
        bob: Keypair,
    }

    /// A rollup with Alice and Bob joined, its sequencer on its own thread.
    fn rollup() -> Rollup {
        let alice = Keypair::new();
        let bob = Keypair::new();
        let mut store = Store::new();
        store.join(alice.pubkey(), ALICE_START);
        store.join(bob.pubkey(), BOB_START);
        let sequencer = Sequencer::new(store, None).expect("the SVM sets up");
        let (sender, receiver) = mpsc::channel(8);
        std::thread::spawn(move || sequencer.run(receiver));
        Rollup {
            router: Api::new(sender, SettlementStatus::NotConfigured).router(),
            alice,
            bob,
        }
    }

    impl Rollup {
        async fn get(&self, path: &str) -> (StatusCode, Value) {
            let request = HttpRequest::get(path).body(Body::empty()).unwrap();
            self.send(request).await
        }

        async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
            let request = HttpRequest::post(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            self.send(request).await
        }

        async fn send(&self, request: HttpRequest<Body>) -> (StatusCode, Value) {
            let response = self.router.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        }

        /// Signs a transfer against a fresh rollup blockhash and submits it.
        async fn pay(&self, from: &Keypair, to: &Pubkey, lamports: u64) -> Value {
            let (_, answer) = self.get("/blockhash").await;
            let blockhash: Hash = answer["blockhash"].as_str().unwrap().parse().unwrap();
            let config = TransactionConfig::empty()
                .with_compute_unit_limit(150)
                .with_loaded_accounts_data_size_limit(32 * 1024);
            let instruction = system_instruction::transfer(&from.pubkey(), to, lamports);
            let message =
                Message::try_compile_with_config(&from.pubkey(), &[instruction], blockhash, config)
                    .unwrap();
            let transaction =
                VersionedTransaction::try_new(VersionedMessage::V1(message), &[from]).unwrap();
            let wire = wincode::serialize(&transaction).unwrap();
            let (status, receipt) = self
                .post(
                    "/submit",
                    json!({ "sol_transaction": BASE64_STANDARD.encode(wire) }),
                )
                .await;
            assert_eq!(status, StatusCode::OK, "submit answered {receipt}");
            receipt
        }
    }

    #[tokio::test]
    async fn a_payment_can_be_looked_up_by_its_signature() {
        let rollup = rollup();
        let paid = rollup
            .pay(&rollup.alice, &rollup.bob.pubkey(), 100_000_000)
            .await;
        let signature = paid["signature"].as_str().unwrap();

        let (status, found) = rollup.get(&format!("/receipt/{signature}")).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(found["signature"], signature);
        assert_eq!(found["status"], "executed");
        assert_eq!(found["fee"], FEE);
    }

    #[tokio::test]
    async fn a_failed_payment_can_be_looked_up_and_says_failed() {
        let rollup = rollup();
        // More than Alice has: it lands, pays its fee, and fails.
        let paid = rollup
            .pay(&rollup.alice, &rollup.bob.pubkey(), ALICE_START * 2)
            .await;
        let signature = paid["signature"].as_str().unwrap();

        let (status, found) = rollup.get(&format!("/receipt/{signature}")).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(found["status"], "failed");
        assert_eq!(found["fee"], FEE);
        assert!(found["error"].is_string());
    }

    #[tokio::test]
    async fn an_unknown_signature_is_not_found() {
        let rollup = rollup();
        let unknown = Signature::from([7u8; 64]);

        let (status, answer) = rollup.get(&format!("/receipt/{unknown}")).await;

        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(answer["error"].as_str().unwrap().contains("no receipt"));
    }

    #[tokio::test]
    async fn a_malformed_signature_is_a_bad_request() {
        let rollup = rollup();
        let (status, _) = rollup.get("/receipt/not-a-signature").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_balance_shows_the_result_of_a_payment() {
        let rollup = rollup();
        rollup
            .pay(&rollup.alice, &rollup.bob.pubkey(), 100_000_000)
            .await;

        let (status, alice) = rollup
            .get(&format!("/account/{}", rollup.alice.pubkey()))
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(alice["lamports"], ALICE_START - 100_000_000 - FEE);

        let (_, bob) = rollup
            .get(&format!("/account/{}", rollup.bob.pubkey()))
            .await;
        assert_eq!(bob["lamports"], BOB_START + 100_000_000);
    }

    #[tokio::test]
    async fn a_wallet_that_is_not_in_the_rollup_is_not_found() {
        let rollup = rollup();
        let stranger = Keypair::new().pubkey();

        let (status, answer) = rollup.get(&format!("/account/{stranger}")).await;

        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(answer["error"]
            .as_str()
            .unwrap()
            .contains("not in the rollup"));
    }
}
