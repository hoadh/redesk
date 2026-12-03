//! Fuzz the server message loop (FramebufferUpdate with every decoder, cut text, colour map,
//! unknown types). Entry point: `redesk_vnc::fuzz_entry::fuzz_server_messages`.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| redesk_vnc::fuzz_entry::fuzz_server_messages(data));
