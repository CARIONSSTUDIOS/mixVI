//! Shared plumbing for every VIctory crate and tool.
//!
//! * [`config`]: where the user's files live (never inside the repository).
//! * [`policy`]: the runtime half of rule #1, refusing to write
//!   game-derived data into the source tree.
//! * [`logging`]: one tracing setup for all binaries.
//! * [`thread_qos`]: which host cores a thread is asked to run on
//!   (`VICTORY_THREAD_QOS`).
//! * [`input`]: the `[input]` layout's pad, the key that stands for each pad
//!   input on foot and in a car, and what a button prompt's key cap says
//!   (`docs/plans/key-prompts.md`).

pub mod config;
pub mod input;
pub mod logging;
pub mod policy;
pub mod thread_qos;

pub use config::Config;
pub use policy::{PolicyError, ensure_outside_repo};
