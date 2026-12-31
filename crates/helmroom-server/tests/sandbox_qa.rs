//! MicroVM sandbox tests: every driver against a stand-in provider, storage and access rules, and whole turns inside a mocked VM.
// why: helpers shared by the test modules stop a test at the first broken fixture, as `expect` inside a test does
#![allow(clippy::expect_used)]

#[path = "sandbox_qa/support.rs"]
mod support;

#[path = "sandbox_qa/fake_rackbay.rs"]
mod fake_rackbay;

#[path = "sandbox_qa/daemon.rs"]
mod daemon;

#[path = "sandbox_qa/api.rs"]
mod api;

#[path = "sandbox_qa/onboarding.rs"]
mod onboarding;

#[path = "sandbox_qa/turns.rs"]
mod turns;

#[path = "sandbox_qa/login_sync.rs"]
mod login_sync;

#[path = "sandbox_qa/rackbay.rs"]
mod rackbay;

#[path = "sandbox_qa/cli_drivers.rs"]
mod cli_drivers;

#[path = "sandbox_qa/hosted_a.rs"]
mod hosted_a;

#[path = "sandbox_qa/hosted_b.rs"]
mod hosted_b;
