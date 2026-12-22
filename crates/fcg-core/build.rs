use std::path::{Path, PathBuf};

// Cached parse results are only valid for the extractor that produced them.
fn main() {
    println!("cargo:rerun-if-changed=src/extract");
    println!("cargo:rerun-if-changed=src/ir.rs");
    let mut files = vec![PathBuf::from("src/ir.rs")];
    collect(Path::new("src/extract"), &mut files);
    files.sort();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for file in &files {
        let bytes = std::fs::read(file).unwrap_or_default();
        for b in bytes.into_iter().filter(|b| *b != b'\r') {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    // A grammar upgrade changes what is parsed without touching any source here. The lockfile is
    // absent in a published crate, where the package version in the ID covers it.
    let lock_path = Path::new("../../Cargo.lock");
    if lock_path.exists() {
        println!("cargo:rerun-if-changed=../../Cargo.lock");
        let lock = std::fs::read_to_string(lock_path).unwrap_or_default();
        let mut lines = lock.lines();
        while let Some(line) = lines.next() {
            if line.starts_with("name = \"tree-sitter") {
                for b in line.bytes().chain(lines.next().unwrap_or("").bytes()) {
                    hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
                }
            }
        }
    }
    println!(
        "cargo:rustc-env=FCG_EXTRACTOR_ID={}-{hash:016x}",
        std::env::var("CARGO_PKG_VERSION").unwrap_or_default()
    );
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else {
            out.push(path);
        }
    }
}
