// SPDX-License-Identifier: MIT OR Apache-2.0

//! Consolidated `security_and_fuzz` integration test harness.

mod common;

#[path = "security_and_fuzz/adversarial_fuzz.rs"]
mod adversarial_fuzz;
#[path = "security_and_fuzz/phase20_v10_scale_visual_fuzz_and_api.rs"]
mod phase20_v10_scale_visual_fuzz_and_api;
#[path = "security_and_fuzz/v1_security_hardening.rs"]
mod v1_security_hardening;
