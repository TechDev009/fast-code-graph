//! Zero-parser storage, memory-mapping, atomic filesystem, byte-codec, and
//! token-budgeting primitives for `fcg-core`.

pub mod budget;
pub mod bytes;
pub mod fs;
pub mod mmap;

pub use bytes::{fnv1a_64_lower, read_u16_le, read_u32_le, read_u64_le};
pub use fs::{
    has_magic, hex_encode, open_regular_file, purge_shards, unique_tmp_path, write_atomic_bytes,
    write_magic_blob,
};
pub use mmap::{map_readonly, read_bounded, IndexBacking, MAX_INDEX_FILE_BYTES};
