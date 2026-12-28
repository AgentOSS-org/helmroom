#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| helmroom_fuzz::redact_secrets(data));
