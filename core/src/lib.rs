//! Domain-neutral plugin runtime. A single owner changes topology; clients can call services concurrently.
mod model;
mod runtime;
pub use model::*;
pub use runtime::*;
pub use semver::{Version, VersionReq};
