// SPDX-License-Identifier: MIT OR Apache-2.0

//! Consolidated `cli_and_wasm` integration test harness.

mod common;

#[path = "cli_and_wasm/cli_and_wasm_surface.rs"]
mod cli_and_wasm_surface;
#[path = "cli_and_wasm/phase22_soranemark_direct.rs"]
mod phase22_soranemark_direct;
