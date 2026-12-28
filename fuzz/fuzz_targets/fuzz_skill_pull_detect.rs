#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| helmroom_fuzz::skill_pull_detect(data));
