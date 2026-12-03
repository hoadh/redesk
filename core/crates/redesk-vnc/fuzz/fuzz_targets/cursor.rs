//! Fuzz the cursor pseudo-encoding decoder (see ../fuzz_common.rs for the input layout).
#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../fuzz_common.rs"]
mod common;

fuzz_target!(|data: &[u8]| common::run_cursor(data));
