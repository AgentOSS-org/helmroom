//! Proofs for the arithmetic of Helmroom that must hold for every input, not only for the inputs of a test.
//!
//! `proofs` is what Kani checks. Half of it calls the real functions of `helmroom-core`. The other half
//! proves `model`, which is a copy of arithmetic that sits inside private or database code, and the
//! ordinary tests in `tests/` hold every copy against the real code, so a copy cannot go its own way.

pub mod model;

#[cfg(kani)]
mod proofs;
