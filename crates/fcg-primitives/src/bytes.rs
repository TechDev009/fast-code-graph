//! Bounds-checked little-endian binary readers and deterministic key hashing.

/// Bounds-checked little-endian `u16` reader (zero `unsafe`).
#[inline]
pub fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let slice: [u8; 2] = bytes.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(slice))
}

/// Bounds-checked little-endian `u32` reader (zero `unsafe`).
#[inline]
pub fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

/// Bounds-checked little-endian `u64` reader (zero `unsafe`).
#[inline]
pub fn read_u64_le(bytes: &[u8], off: usize) -> Option<u64> {
    let slice: [u8; 8] = bytes.get(off..off.checked_add(8)?)?.try_into().ok()?;
    Some(u64::from_le_bytes(slice))
}

/// Lowercased 64-bit FNV-1a hash used for sorted-directory key lookups.
#[inline]
pub fn fnv1a_64_lower(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b.to_ascii_lowercase());
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_readers_and_fnv1a_lower() {
        let buf = 0x1122_3344_5566_7788u64.to_le_bytes();
        assert_eq!(read_u64_le(&buf, 0), Some(0x1122_3344_5566_7788));
        assert_eq!(read_u32_le(&buf, 0), Some(0x5566_7788));
        assert_eq!(read_u16_le(&buf, 0), Some(0x7788));
        assert_eq!(read_u64_le(&buf, 1), None);
        assert_eq!(fnv1a_64_lower("Hello_World"), fnv1a_64_lower("hello_world"));
    }
}
