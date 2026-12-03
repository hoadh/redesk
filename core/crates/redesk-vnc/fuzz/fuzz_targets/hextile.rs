//! Fuzz the hextile decoder through `Decoders::decode` (see ../fuzz_common.rs for the input layout).
#![no_main]

use libfuzzer_sys::fuzz_target;
use redesk_vnc::encodings::ids;

#[path = "../fuzz_common.rs"]
mod common;

fuzz_target!(|data: &[u8]| common::run_rect(ids::HEXTILE, data, false));
