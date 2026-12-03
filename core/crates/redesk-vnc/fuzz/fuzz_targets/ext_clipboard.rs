//! Fuzz Extended Clipboard parsing (caps / request / peek / notify / provide with zlib) and the
//! clipboard state machine. Entry point: `redesk_vnc::fuzz_entry::fuzz_ext_clipboard`.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| redesk_vnc::fuzz_entry::fuzz_ext_clipboard(data));
