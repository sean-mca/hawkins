//! Errors that separate blame: AWS refused us, the network or AWS failed, or AWS sent data we cannot read.

use std::path::PathBuf;

use aws_sdk_sts::config::http::HttpResponse;
use aws_sdk_sts::error::{ProvideErrorMetadata, SdkError};
use hawkins_core::ProfileName;
use thiserror::Error;

/// Error codes AWS uses for throttling and transient server trouble.
const TRANSIENT_CODES: [&str; 8] = [
    "Throttling",
    "ThrottlingException",
    "RequestLimitExceeded",
    "TooManyRequestsException",
    "RequestThrottled",
    "ServiceUnavailable",
    "InternalError",
    "InternalFailure",
];

/// Error codes AWS uses when a policy denies the call.
const ACCESS_DENIED_CODES: [&str; 3] = ["AccessDeniedException", "AccessDenied", "UnauthorizedOperation"];

/// A failed AWS call for one profile.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum FetchError {
    /// AWS refused the request: expired SSO login, missing permission, Cost Explorer not
    /// enabled, or bad input. Retrying the same call will not help.
    #[error("{operation} was refused for profile {profile}: {message}")]
    Refused {
        /// Profile used.
        profile: ProfileName,
        /// AWS operation, such as `ce:GetCostAndUsage`.
        operation: &'static str,
        /// AWS error code, if AWS sent one.
        code: Option<String>,
        /// Full error text.
        message: String,
    },
    /// Network, timeout, throttling, or AWS server error, after the SDK's own retries.
    /// Safe to retry later.
    #[error("{operation} failed for profile {profile} (network or AWS service problem): {message}")]
    Infra {
        /// Profile used.
        profile: ProfileName,
        /// AWS operation, such as `ce:GetCostAndUsage`.
        operation: &'static str,
        /// Full error text.
        message: String,
    },
    /// AWS answered, but with data Hawkins could not read. Retrying will not help.
    #[error("{operation} returned data hawkins could not read for profile {profile}: {reason}")]
    BadData {
        /// Profile used.
        profile: ProfileName,
        /// AWS operation, such as `ce:GetCostAndUsage`.
        operation: &'static str,
        /// What was wrong.
        reason: String,
    },
}

impl FetchError {
    /// True if trying again later may succeed.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        matches!(self, Self::Infra { .. })
    }

    /// A short next step for the user, when there is an obvious one.
    #[must_use]
    pub fn hint(&self) -> Option<String> {
        let Self::Refused { profile, code, message, .. } = self else {
            return None;
        };
        let lower = message.to_lowercase();
        let code = code.as_deref().unwrap_or("");
        if code == "InvalidClientTokenId" || code == "UnrecognizedClientException" {
            return Some(format!("The keys for profile {profile} are invalid or expired."));
        }
        if lower.contains("sso") || lower.contains("session token") || code == "ExpiredToken" || code == "ExpiredTokenException" {
            return Some(format!("Log in again: aws sso login --profile {profile}"));
        }
        if ACCESS_DENIED_CODES.contains(&code) {
            return Some("This profile lacks permission for this call.".to_owned());
        }
        if code == "DataUnavailableException" {
            return Some("Cost Explorer has no data yet for this account.".to_owned());
        }
        None
    }

    /// True if AWS said the caller may not make this call (HTTP 403 style), for example
    /// because of an IAM policy or an organization rule that blocks a region.
    #[must_use]
    pub fn is_access_denied(&self) -> bool {
        matches!(self, Self::Refused { code: Some(code), .. } if ACCESS_DENIED_CODES.contains(&code.as_str()))
    }

    pub(crate) fn bad_data(profile: &ProfileName, operation: &'static str, reason: impl Into<String>) -> Self {
        Self::BadData { profile: profile.clone(), operation, reason: reason.into() }
    }
}

/// Sorts an SDK error into [`FetchError`] by blame.
pub(crate) fn classify<E>(profile: &ProfileName, operation: &'static str, err: &SdkError<E, HttpResponse>) -> FetchError
where
    E: ProvideErrorMetadata + std::error::Error + 'static,
{
    let code = err.code().map(str::to_owned);
    let message = error_chain(err);
    let transient_code = code.as_deref().is_some_and(|c| TRANSIENT_CODES.contains(&c));
    let retryable = match err {
        SdkError::TimeoutError(_) | SdkError::ResponseError(_) => true,
        SdkError::DispatchFailure(failure) => failure.is_io() || failure.is_timeout(),
        SdkError::ServiceError(ctx) => {
            let status = ctx.raw().status().as_u16();
            status >= 500 || status == 429 || transient_code
        }
        // ConstructionFailure (bad input or no credentials) and any future variants.
        _ => false,
    };
    if retryable {
        FetchError::Infra { profile: profile.clone(), operation, message }
    } else {
        FetchError::Refused { profile: profile.clone(), operation, code, message }
    }
}

/// Joins an error and its sources with `: `, skipping a source whose text repeats the one before.
fn error_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut next = Some(err);
    while let Some(e) = next {
        let text = e.to_string();
        if parts.last().is_none_or(|last| !last.ends_with(&text)) {
            parts.push(text);
        }
        next = e.source();
    }
    parts.join(": ")
}

/// Reading the local AWS config files failed.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ProfileError {
    /// A config file exists but could not be read.
    #[error("could not read {path}")]
    Read {
        /// File that failed.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
}
