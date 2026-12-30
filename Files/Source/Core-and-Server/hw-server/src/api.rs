//! Request decoding and error reporting shared by every route.
//! A request that cannot be decoded, or a save that cannot be written, must never look like success.

use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;

use hw_core::dto::ResponsePktBase;
use hw_core::game_error::GameError;
use hw_core::sanitizer::error_result;

use crate::msgpack_response;

#[derive(Debug)]
pub enum ApiError {
    /// The client sent something we cannot decode. The save was not touched.
    BadRequest(String),
    /// The rules of the game forbid it. The client shows its own message for the code.
    Refused(GameError),
    /// Storage or another internal step failed. The transaction was rolled back.
    Internal(anyhow::Error),
}

pub type ApiResult = Result<Response, ApiError>;

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        match e.downcast_ref::<GameError>() {
            Some(refusal) => Self::Refused(*refusal),
            None => Self::Internal(e),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::BadRequest(msg) => {
                tracing::warn!("bad request: {msg}");
                (StatusCode::BAD_REQUEST, msg).into_response()
            }
            Self::Refused(e) => {
                tracing::warn!("refused with code {}: {e}", e.code());
                msgpack_response(&ResponsePktBase { result: error_result(e.code()) })
            }
            Self::Internal(e) => {
                tracing::error!("request failed: {e:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")).into_response()
            }
        }
    }
}

/// MessagePack request body.
pub struct Msgpack<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Msgpack<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let path = req.uri().path().to_owned();
        let body = Bytes::from_request(req, state)
            .await
            .map_err(|e| ApiError::BadRequest(format!("{path}: cannot read body: {e}")))?;
        rmp_serde::from_slice(&body)
            .map(Self)
            .map_err(|e| ApiError::BadRequest(format!("{path}: cannot decode {} bytes: {e}", body.len())))
    }
}
