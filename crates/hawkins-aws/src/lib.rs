//! AWS SDK calls for Hawkins: cost, budgets, trend, user-built cost queries, and a waste audit.
//!
//! Each call works on one [`Session`], which loads a named AWS CLI profile the same way
//! `aws --profile NAME` does, including SSO. Errors are [`FetchError`], which says who is to
//! blame: AWS refused us ([`FetchError::Refused`], not retried), the network or AWS failed
//! ([`FetchError::Infra`], retryable), or AWS sent unreadable data ([`FetchError::BadData`]).

mod audit;
mod cost;
mod error;
mod explore;
mod profiles;
mod session;

pub use audit::{MAX_RESOURCES_PER_SCAN, fetch_audit, fetch_resource_schema, fetch_resource_types, fetch_samples};
pub use cost::{Dashboard, fetch_dashboard, fetch_trend};
pub use error::{FetchError, ProfileError};
pub use explore::{fetch_dimension_values, fetch_explore, fetch_tag_keys, fetch_tag_values};
pub use profiles::{FileKind, discover_profiles, parse_sections};
pub use session::Session;
