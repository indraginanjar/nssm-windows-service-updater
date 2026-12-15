//! Core library of `nwsu`: back up NSSM Windows services, remove them and
//! re-create them with a new `nssm.exe`.
//!
//! All operating-system access goes through the [`system::System`] trait.
//! [`system::RealSystem`] talks to the Windows registry, `sc.exe` and `nssm.exe`;
//! [`mock::MockSystem`] is an in-memory stand-in used by tests.

pub mod cli;
pub mod elevation;
pub mod logging;
pub mod mock;
pub mod registry;
pub mod service;
pub mod system;
