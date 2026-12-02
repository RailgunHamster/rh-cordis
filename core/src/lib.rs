//! Domain-neutral plugin runtime. A single owner changes topology; clients can call services concurrently.
mod calls;
mod model;
mod runtime;
pub use model::*;
pub use runtime::*;
pub use semver::{Version, VersionReq};

/// A call reached a provider undergoing a topology transition; it can be retried.
pub const PROVIDER_SWITCHING: &str = "provider switching; retry the call";
