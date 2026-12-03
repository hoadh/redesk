//! Fuzz the RFB handshake (version, security list, VeNCrypt prologue, SecurityResult) against a
//! server that sends arbitrary bytes. Entry point: `redesk_vnc::fuzz_entry::fuzz_handshake`.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| redesk_vnc::fuzz_entry::fuzz_handshake(data));
