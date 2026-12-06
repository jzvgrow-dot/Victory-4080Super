//! GPU-side instance remapping and quantised-vertex decoding.
//!
//! The remap rewrites each instance descriptor's console structure
//! address to the host address of its native twin, on the card, so a
//! per-frame instance update never round-trips through the CPU. The
//! table behind it is incremental: a rebuilt bottom-level structure
//! updates one entry, not the whole mapping. The CPU functions here are
//! the reference the GPU pass is checked against, and the quant24
//! decoder is written twice — a plain scalar form and a lane-wise form
//! shaped like the GPU decode — because the two must agree byte for
//! byte before the GPU form is trusted.

use super::tlas::{Instance, Scene};

/// Console structure address -> host structure address, updated one
/// entry at a time as structures are built, rebuilt, or evicted.
#[derive(Debug, Default)]
pub struct RemapTable {
    map: std::collections::HashMap<u64, u64>,
    generation: u64,
}

impl RemapTable {
    pub fn new() -> RemapTable {
        RemapTable::default()
    }

    /// Record one structure's host address. Returns true when the entry
    /// changed (a rebuild landing on a new address), which is the only
    /// case where instance buffers referencing it need the GPU pass.
    pub fn set(&mut self, console: u64, host: u64) -> bool {
        let changed = self.map.insert(console, host) != Some(host);
        if changed {
            self.generation += 1;
        }
        changed
    }

    pub fn remove(&mut self, console: u64) -> bool {
        let gone = self.map.remove(&console).is_some();
        if gone {
            self.generation += 1;
        }
        gone
    }

    pub fn lookup(&self, console: u64) -> Option<u64> {
        self.map.get(&console).copied()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// The CPU reference remap: every instance rewritten through the table
/// (unmapped instances get mask 0, per [`Instance::remapped`]).
pub fn remap_cpu(instances: &[Instance], table: &RemapTable) -> Vec<Instance> {
    instances
        .iter()
        .map(|i| i.remapped(table.lookup(i.blas)))
        .collect()
}

/// Remap straight from the scene binding; must agree with
/// [`remap_cpu`] over the same table contents.
pub fn remap_from_scene(instances: &[Instance], scene: &Scene) -> Vec<Instance> {
    instances
        .iter()
        .map(|i| i.remapped(scene.host_addr(i.blas)))
        .collect()
}

/// Whether the card-decode route is on (`VICTORY_HWRT_CARD_DECODE=1`,
/// and the TLAS route with it): the hardware route's CPU-read inputs —
/// quantised vertices, meshlet indices, unaligned transforms — are
/// decoded on the card from what this frame's programs wrote, instead
/// of being read out of title memory on the CPU while the build is
/// recorded. Reading the title's copies raced the title's own writes
/// and smeared reflections; the card sees the finished values.
pub fn card_decode_enabled() -> bool {
    crate::switch::on("VICTORY_HWRT_CARD_DECODE") && super::tlas_enabled()
}

/// One quant24 vertex: three signed 24-bit components, 9 bytes.
pub const QUANT24_VERTEX_BYTES: usize = 9;

fn quant24_component(bytes: &[u8]) -> i32 {
    let raw = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0]);
    // Sign-extend from bit 23.
    (raw << 8) >> 8
}

/// Decode quant24-packed vertices: component value times `scale`, plus
/// the block `origin`. This is the CPU reference decoder.
pub fn decode_quant24(bytes: &[u8], scale: f32, origin: [f32; 3]) -> Vec<[f32; 3]> {
    bytes
        .chunks_exact(QUANT24_VERTEX_BYTES)
        .map(|v| {
            [
                quant24_component(&v[0..3]) as f32 * scale + origin[0],
                quant24_component(&v[3..6]) as f32 * scale + origin[1],
                quant24_component(&v[6..9]) as f32 * scale + origin[2],
            ]
        })
        .collect()
}

/// The lane-wise decode, shaped like the GPU pass: vertices are handled
/// in groups of four lanes and written out as little-endian f32 bytes.
/// Its output bytes must equal the reference decoder's, exactly.
pub fn decode_quant24_lanes(bytes: &[u8], scale: f32, origin: [f32; 3]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() / QUANT24_VERTEX_BYTES * 12);
    let vertices: Vec<&[u8]> = bytes.chunks_exact(QUANT24_VERTEX_BYTES).collect();
    for group in vertices.chunks(4) {
        for v in group {
            for (c, component) in v.chunks_exact(3).enumerate() {
                let value = quant24_component(component) as f32 * scale + origin[c];
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
    }
    out
}

/// The reference decoder's output as the same little-endian byte stream
/// [`decode_quant24_lanes`] produces.
pub fn decode_quant24_bytes(bytes: &[u8], scale: f32, origin: [f32; 3]) -> Vec<u8> {
    decode_quant24(bytes, scale, origin)
        .iter()
        .flat_map(|v| v.iter().flat_map(|f| f.to_le_bytes()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::tlas::Arena;
    use super::*;

    fn inst(blas: u64) -> Instance {
        Instance {
            transform: [0.0; 12],
            id: 0,
            mask: 0xff,
            record_offset: 0,
            flags: 0,
            blas,
        }
    }

    #[test]
    fn remap_matches_cpu_reference_and_scene() {
        let mut table = RemapTable::new();
        let mut arena = Arena::new(1 << 20);
        let mut scene = Scene::new();
        let h1 = scene.insert(&mut arena, 0x100, 128, 0).unwrap();
        let h2 = scene.insert(&mut arena, 0x200, 128, 0).unwrap();
        table.set(0x100, h1);
        table.set(0x200, h2);
        let instances = vec![inst(0x100), inst(0x200), inst(0x300)];
        let via_table = remap_cpu(&instances, &table);
        let via_scene = remap_from_scene(&instances, &scene);
        assert_eq!(via_table, via_scene);
        assert_eq!(via_table[0].blas, h1);
        assert_eq!(via_table[2].mask, 0, "unmapped: mask 0");
    }

    #[test]
    fn incremental_remap_updates_one_entry() {
        let mut table = RemapTable::new();
        table.set(0x100, 0xa000);
        table.set(0x200, 0xb000);
        let g = table.generation();
        assert!(!table.set(0x100, 0xa000), "same address: no change");
        assert_eq!(table.generation(), g);
        assert!(table.set(0x100, 0xc000), "rebuilt elsewhere: changed");
        assert_eq!(table.lookup(0x200), Some(0xb000), "other entry untouched");
        // Equivalence after the rebuild: remap equals a from-scratch table.
        let mut fresh = RemapTable::new();
        fresh.set(0x100, 0xc000);
        fresh.set(0x200, 0xb000);
        let instances = vec![inst(0x100), inst(0x200)];
        assert_eq!(remap_cpu(&instances, &table), remap_cpu(&instances, &fresh));
    }

    fn quant24_bytes_for(values: &[[i32; 3]]) -> Vec<u8> {
        let mut out = Vec::new();
        for v in values {
            for c in v {
                let raw = c & 0x00ff_ffff;
                out.extend_from_slice(&raw.to_le_bytes()[..3]);
            }
        }
        out
    }

    #[test]
    fn quant24_decode_byte_equality() {
        let values = [
            [0, 0, 0],
            [1, -1, 8_388_607],
            [-8_388_608, 123_456, -987_654],
            [42, 42, 42],
            [-5, 9, -13],
        ];
        let bytes = quant24_bytes_for(&values);
        let reference = decode_quant24(&bytes, 0.25, [10.0, -2.0, 0.5]);
        assert_eq!(reference[1][0], 10.25);
        assert_eq!(reference[1][1], -2.25);
        assert_eq!(reference[2][0], -8_388_608.0 * 0.25 + 10.0);
        assert_eq!(
            decode_quant24_lanes(&bytes, 0.25, [10.0, -2.0, 0.5]),
            decode_quant24_bytes(&bytes, 0.25, [10.0, -2.0, 0.5]),
            "lane decode must equal the reference byte for byte"
        );
    }
}
