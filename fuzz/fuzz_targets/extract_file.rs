#![no_main]

use libfuzzer_sys::fuzz_target;

const EXTENSIONS: &[&str] = &[
    "src/lib.rs",
    "src/app.ts",
    "src/app.tsx",
    "src/app.py",
    "src/main.go",
    "src/App.svelte",
    "src/App.vue",
    "src/config.json",
    "src/schema.sql",
];

fuzz_target!(|data: &[u8]| {
    if let Some((&ext_idx, body)) = data.split_first() {
        let rel_path = EXTENSIONS[usize::from(ext_idx) % EXTENSIONS.len()];
        let _ = fcg_core::extract::extract_file(rel_path, body, true);
    }
});
