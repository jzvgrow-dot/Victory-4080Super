//! Title-image heap budgets, enlarged before the image is mapped.
//!
//! Two Series X budgets are constants of the retail image: a render
//! target heap entry (stock 2,199 of a 13,312 total, at image offset
//! 0x6186250) and a 64 KiB-unit scene pool (stock 0x2c60 units). Both
//! patch sites are checked against the stock values first, in either
//! the plain-megabyte or the byte encoding; a site that does not hold
//! the stock value is refused, never patched. Off unless
//! `VICTORY_RT_HEAP_MB` / `VICTORY_SCENE_POOL_MB` ask for a size.

/// Image offset of the render-target heap entry.
pub const RT_HEAP_OFFSET: usize = 0x618_6250;
pub const STOCK_RT_MB: u32 = 2199;
pub const STOCK_RT_TOTAL_MB: u32 = 13312;
pub const STOCK_SCENE_UNITS: u32 = 0x2c60;

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    bytes.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}
fn write_u32(bytes: &mut [u8], at: usize, v: u32) -> bool {
    match bytes.get_mut(at..at + 4) { Some(b) => { b.copy_from_slice(&v.to_le_bytes()); true } None => false }
}

/// The asked sizes, in megabytes; zero means leave that budget alone.
pub fn asked() -> (u32, u32) {
    let get = |name: &str| std::env::var(name).ok().and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(0);
    (get("VICTORY_RT_HEAP_MB"), get("VICTORY_SCENE_POOL_MB"))
}

/// Enlarges the render-target heap entry at `at` to `mb`. The adjacent
/// total, when it holds the stock total in the same encoding, rises by
/// the same amount. Returns false (nothing patched) on any mismatch.
pub fn patch_rt_heap(bytes: &mut [u8], at: usize, mb: u32) -> bool {
    if mb <= STOCK_RT_MB { return false; }
    let (stock, total_stock, scale) = match read_u32(bytes, at) {
        Some(v) if v == STOCK_RT_MB => (STOCK_RT_MB, STOCK_RT_TOTAL_MB, 1u32),
        Some(v) if v == STOCK_RT_MB << 20 => (STOCK_RT_MB << 20, STOCK_RT_TOTAL_MB << 20, 1u32 << 20),
        _ => return false,
    };
    let _ = stock;
    if read_u32(bytes, at + 4) == Some(total_stock) {
        write_u32(bytes, at + 4, total_stock + (mb - STOCK_RT_MB) * scale);
    }
    write_u32(bytes, at, mb * scale)
}

/// Enlarges the scene pool at `at` to `mb` megabytes of 64 KiB units.
/// Returns false (nothing patched) when the site does not hold the
/// stock unit count.
pub fn patch_scene_pool(bytes: &mut [u8], at: usize, mb: u32) -> bool {
    if read_u32(bytes, at) != Some(STOCK_SCENE_UNITS) { return false; }
    let units = mb.saturating_mul(16); // 1 MiB = 16 x 64 KiB
    if units <= STOCK_SCENE_UNITS { return false; }
    write_u32(bytes, at, units)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rt_heap_patches_only_stock_sites() {
        let mut bytes = vec![0u8; 64];
        bytes[8..12].copy_from_slice(&STOCK_RT_MB.to_le_bytes());
        bytes[12..16].copy_from_slice(&STOCK_RT_TOTAL_MB.to_le_bytes());
        assert!(patch_rt_heap(&mut bytes, 8, 8000));
        assert_eq!(read_u32(&bytes, 8), Some(8000));
        assert_eq!(read_u32(&bytes, 12), Some(STOCK_RT_TOTAL_MB + 8000 - STOCK_RT_MB));
        let mut other = vec![0u8; 64];
        assert!(!patch_rt_heap(&mut other, 8, 8000));
    }
    #[test]
    fn scene_pool_patches_only_stock_sites() {
        let mut bytes = vec![0u8; 64];
        bytes[4..8].copy_from_slice(&STOCK_SCENE_UNITS.to_le_bytes());
        assert!(patch_scene_pool(&mut bytes, 4, 1600));
        assert_eq!(read_u32(&bytes, 4), Some(1600 * 16));
        assert!(!patch_scene_pool(&mut vec![0u8; 64], 4, 1600));
    }
}
