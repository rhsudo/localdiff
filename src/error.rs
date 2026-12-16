use std::fmt;

use connectrpc::ConnectError;

/// Transport-agnostic API error mapped to Connect error codes at the service boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    NotFound(String),
    InvalidArgument(String),
    ResourceExhausted(String),
    FailedPrecondition(String),
    Internal(String),
}

impl ApiError {
    pub fn into_connect(self) -> ConnectError {
        match self {
            Self::NotFound(msg) => ConnectError::not_found(msg),
            Self::InvalidArgument(msg) => ConnectError::invalid_argument(msg),
            Self::ResourceExhausted(msg) => ConnectError::resource_exhausted(msg),
            Self::FailedPrecondition(msg) => ConnectError::failed_precondition(msg),
            Self::Internal(msg) => ConnectError::internal(msg),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(msg)
            | Self::InvalidArgument(msg)
            | Self::ResourceExhausted(msg)
            | Self::FailedPrecondition(msg)
            | Self::Internal(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ApiError {}
