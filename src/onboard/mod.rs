//! Onboarding: the setup flow, its surfaces and its reads. Owner-batch generation (enableModule,
//! addOperator, addGuardian and package-declared initial config) lives in [`setup_batch`] and is
//! re-exported here.

/// EIP-55 on the WIRE for every body posted to the Safe transaction service;
/// see the module docs.
pub(crate) mod wire;

// Reads `policy::global`, which is write-gated, so this follows it.
pub mod access;
#[cfg(feature = "write")]
pub mod add_chain;
pub mod add_chain_context;
#[cfg(feature = "write")]
pub mod auto_renew;
#[cfg(feature = "write")]
pub mod batch_show;
pub mod billing_ping;
pub mod billing_record;
pub mod compose;
pub mod connected_safe;
pub mod context;
pub mod copied_owners;
pub mod corridor;
#[cfg(feature = "write")]
pub mod creation_sent;
pub mod deploy;
pub mod discover;
pub mod driver;
pub mod driver_api;
pub mod envelope;
pub mod evidence;
pub mod executor;
pub mod first_swap;
pub mod funding;
pub mod funding_plan;
#[cfg(feature = "write")]
pub mod headless;
pub mod initial_permissions;
pub mod last_run;
pub mod layer_migration;
pub mod layers;
pub mod linear;
#[cfg(feature = "write")]
pub mod operator_signer;
pub mod optional_packages;
pub mod owner_pin;
pub mod owner_words;
pub mod paid_progress;
#[cfg(feature = "write")]
pub mod paste;
pub mod predicted_safe;
pub mod progress;
pub mod propose;
pub mod proposer;
pub mod proposer_key;
pub mod quick_setup;
pub mod quick_setup_job;
pub mod rail;
pub mod reference_reads;
pub mod reference_rpc;
pub mod review;
pub mod root_update;
pub mod route;
pub mod rpc_choice;
pub mod rpc_list;
#[cfg(test)]
pub(crate) mod rpc_stub_tests_support;
pub mod runner;
pub mod service_credentials;
pub mod service_reads;
#[cfg(feature = "write")]
pub mod setup_approval;
pub mod setup_batch;
pub mod setup_plan;
pub mod setup_scope;
#[cfg(feature = "write")]
pub(crate) mod setup_send;
pub mod subscribe;
pub mod subscription_consent;
#[cfg(feature = "write")]
pub mod subscription_terms;
pub mod surface;
pub mod swap_exec;
pub mod transfer;
#[cfg(feature = "write")]
pub mod unused_wallets;
pub mod working_kit;
pub mod zero_root_update;

pub use setup_batch::*;
