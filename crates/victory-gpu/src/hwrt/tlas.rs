//! Top-level structure construction: the title's instance arrays are
//! already in host shape — a 64-byte structure header whose dword 12 is
//! the root pointer, and 64-byte instance descriptors whose bottom-level
//! structure address sits at byte offset 56 — so this module ingests
//! them as they are, keys each native structure by the console address
//! of the structure it stands for, and accounts every byte against the
//! arena.

/// Bytes in the structure header that precedes an instance array.
pub const HEADER_BYTES: usize = 64;
/// Offset of the root pointer within the header, in dwords.
pub const ROOT_DWORD: usize = 12;
/// Bytes in one instance descriptor.
pub const INSTANCE_BYTES: usize = 64;
/// Offset of the bottom-level structure address within a descriptor.
pub const BLAS_OFFSET: usize = 56;
/// The instance mask byte lives in the descriptor's second dword.
const MASK_SHIFT: u32 = 24;

/// One parsed instance descriptor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Instance {
    pub transform: [f32; 12],
    pub id: u32,
    pub mask: u32,
    pub record_offset: u32,
    pub flags: u32,
    /// Console address of the bottom-level structure.
    pub blas: u64,
}

impl Instance {
    pub fn parse(bytes: &[u8]) -> Option<Instance> {
        if bytes.len() < INSTANCE_BYTES {
            return None;
        }
        // The length check above covers every index these read.
        let f = |i: usize| f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        let w = |i: usize| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        let mut transform = [0.0f32; 12];
        for (i, t) in transform.iter_mut().enumerate() {
            *t = f(i);
        }
        Some(Instance {
            transform,
            id: w(12) & 0x00ff_ffff,
            mask: (w(12) >> MASK_SHIFT) & 0xff,
            record_offset: w(13) & 0x00ff_ffff,
            flags: w(14),
            blas: u64::from_le_bytes(bytes[BLAS_OFFSET..BLAS_OFFSET + 8].try_into().ok()?),
        })
    }

    /// This descriptor with its console structure address replaced by
    /// the host address of the native structure built for it. An
    /// instance whose structure has no native twin is not dropped and
    /// not left pointing at console memory: its mask is zeroed, so a
    /// trace passes over it exactly as if the geometry were absent.
    pub fn remapped(&self, host_blas: Option<u64>) -> Instance {
        match host_blas {
            Some(addr) => Instance { blas: addr, ..*self },
            None => Instance { mask: 0, ..*self },
        }
    }

    pub fn write(&self, out: &mut [u8]) {
        assert!(out.len() >= INSTANCE_BYTES);
        for (i, t) in self.transform.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&t.to_le_bytes());
        }
        let w = |out: &mut [u8], i: usize, v: u32| {
            out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        };
        w(out, 12, (self.id & 0x00ff_ffff) | ((self.mask & 0xff) << MASK_SHIFT));
        w(out, 13, self.record_offset & 0x00ff_ffff);
        w(out, 14, self.flags);
        out[BLAS_OFFSET..BLAS_OFFSET + 8].copy_from_slice(&self.blas.to_le_bytes());
    }
}

/// A parsed instance array: the header's root pointer plus its instances.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceArray {
    pub root: u64,
    pub instances: Vec<Instance>,
}

/// The recorded census shapes (Brief 78 Step 0): the main instance
/// array carries 962 descriptors, the sentinel array 731. Any other
/// count is a shape the census did not record.
pub fn shape_name(count: usize) -> &'static str {
    match count {
        962 => "main-962",
        731 => "sentinel-731",
        _ => "other",
    }
}

impl InstanceArray {
    pub fn parse(bytes: &[u8], count: usize) -> Option<InstanceArray> {
        if bytes.len() < HEADER_BYTES + count * INSTANCE_BYTES {
            return None;
        }
        let root_lo = u32::from_le_bytes(bytes[ROOT_DWORD * 4..ROOT_DWORD * 4 + 4].try_into().ok()?);
        let root_hi =
            u32::from_le_bytes(bytes[ROOT_DWORD * 4 + 4..ROOT_DWORD * 4 + 8].try_into().ok()?);
        let root = (u64::from(root_hi) << 32) | u64::from(root_lo);
        let mut instances = Vec::with_capacity(count);
        for i in 0..count {
            let at = HEADER_BYTES + i * INSTANCE_BYTES;
            instances.push(Instance::parse(&bytes[at..at + INSTANCE_BYTES])?);
        }
        let array = InstanceArray { root, instances };
        if super::tlas_enabled() {
            // One line per ingested array, only under the TLAS switch:
            // the Step 0 census reads instance count, shape class, and
            // the offset-56 BLAS check (nonzero addresses read at byte
            // offset 56 of each descriptor) straight from this line.
            let blas_live = array.instances.iter().filter(|i| i.blas != 0).count();
            tracing::info!(
                target: "hwrt",
                instances = array.instances.len(),
                shape = shape_name(array.instances.len()),
                root = format_args!("{:#x}", array.root),
                blas_at_offset56_live = blas_live,
                "hwrt tlas ingest"
            );
        }
        Some(array)
    }
}

/// The arena every native-structure byte is charged to: the tree's one
/// RT budget, in bytes. Refusal is a value, not a panic — a full arena
/// leaves the software path in charge of that structure.
#[derive(Debug, Clone)]
pub struct Arena {
    cap: u64,
    used: u64,
}

impl Arena {
    pub fn new(cap_bytes: u64) -> Arena {
        Arena { cap: cap_bytes, used: 0 }
    }

    /// The cap from `VICTORY_RT_ARENA_MB`, falling back to the same
    /// default the memory module uses for its page arena.
    pub fn from_env() -> Arena {
        let mb = std::env::var("VICTORY_RT_ARENA_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&mb| mb > 0)
            .unwrap_or(512);
        Arena::new(mb << 20)
    }

    pub fn charge(&mut self, bytes: u64) -> bool {
        if self.used + bytes > self.cap {
            return false;
        }
        self.used += bytes;
        true
    }

    pub fn release(&mut self, bytes: u64) {
        self.used = self.used.saturating_sub(bytes);
    }

    pub fn used(&self) -> u64 {
        self.used
    }
    pub fn cap(&self) -> u64 {
        self.cap
    }
}

/// A reusable allocation: freed blocks are kept by size and handed back
/// out before any new arena charge is made.
#[derive(Debug, Default)]
pub struct AllocPool {
    free: Vec<(u64, u64)>, // (host address, bytes)
    next: u64,
}

impl AllocPool {
    /// Take a block of at least `bytes`, reusing the smallest sufficient
    /// freed block when one exists. `fresh` charges the arena and is
    /// only called on a miss.
    pub fn alloc_or_reuse(&mut self, bytes: u64, fresh: impl FnOnce() -> Option<u64>) -> Option<u64> {
        let mut best: Option<usize> = None;
        for (i, &(_, size)) in self.free.iter().enumerate() {
            if size >= bytes && best.is_none_or(|b| size < self.free[b].1) {
                best = Some(i);
            }
        }
        if let Some(i) = best {
            return Some(self.free.remove(i).0);
        }
        let addr = fresh()?;
        self.next = self.next.max(addr + bytes);
        Some(addr)
    }

    pub fn free(&mut self, addr: u64, bytes: u64) {
        self.free.push((addr, bytes));
    }

    pub fn free_blocks(&self) -> usize {
        self.free.len()
    }
}

/// Scratch for one build, pooled across builds: a build takes the
/// largest pooled buffer that fits, and returns it when it retires.
#[derive(Debug, Default)]
pub struct ScratchPool {
    buffers: Vec<u64>, // sizes, largest last
}

impl ScratchPool {
    pub fn take(&mut self, bytes: u64) -> Option<u64> {
        let at = self.buffers.iter().position(|&s| s >= bytes)?;
        Some(self.buffers.remove(at))
    }
    pub fn give_back(&mut self, bytes: u64) {
        self.buffers.push(bytes);
        self.buffers.sort_unstable();
    }
    pub fn pooled(&self) -> usize {
        self.buffers.len()
    }
}

/// Lifetime of one native structure: leases count builds in flight,
/// holds count shader binds; a structure is evictable only when both
/// reach zero, which is also when the title freeing the underlying
/// memory takes effect.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Holds {
    pub leases: u32,
    pub holds: u32,
}

impl Holds {
    pub fn evictable(&self) -> bool {
        self.leases == 0 && self.holds == 0
    }
}

/// One native structure keyed by its console address.
#[derive(Debug)]
pub struct SceneEntry {
    pub host_addr: u64,
    pub bytes: u64,
    pub scratch: u64,
    pub holds: Holds,
    pub title_freed: bool,
    /// Triangle positions are pooled per bottom-level structure so a
    /// replacement program can fetch a hit's triangle without reading
    /// title memory.
    pub positions: Vec<[f32; 3]>,
}

/// The scene binding: console structure address -> native structure.
#[derive(Debug, Default)]
pub struct Scene {
    entries: std::collections::HashMap<u64, SceneEntry>,
    pool: AllocPool,
    scratch: ScratchPool,
}

impl Scene {
    pub fn new() -> Scene {
        Scene::default()
    }

    /// Register a built native structure. Its allocation comes from the
    /// reuse pool first and the arena second; `None` (arena full) means
    /// no structure was registered and the caller keeps the software
    /// path for it.
    pub fn insert(
        &mut self,
        arena: &mut Arena,
        console_addr: u64,
        bytes: u64,
        scratch_bytes: u64,
    ) -> Option<u64> {
        let mut charged = 0u64;
        let addr = self.pool.alloc_or_reuse(bytes, || {
            if arena.charge(bytes) {
                charged = bytes;
                // Host addresses are synthetic here: the real build
                // substitutes the address the device returns. The pool
                // hands out arena offsets above a fixed base.
                Some(0x1_0000_0000 + arena.used())
            } else {
                None
            }
        });
        let Some(addr) = addr else {
            if super::tlas_enabled() {
                tracing::warn!(
                    target: "hwrt",
                    console = format_args!("{console_addr:#x}"),
                    bytes,
                    arena_used = arena.used(),
                    arena_cap = arena.cap(),
                    "hwrt tlas build refused: arena full"
                );
            }
            return None;
        };
        let _ = charged;
        let scratch = self.scratch.take(scratch_bytes).unwrap_or_else(|| {
            if arena.charge(scratch_bytes) {
                scratch_bytes
            } else {
                0
            }
        });
        self.entries.insert(
            console_addr,
            SceneEntry {
                host_addr: addr,
                bytes,
                scratch,
                holds: Holds::default(),
                title_freed: false,
                positions: Vec::new(),
            },
        );
        if super::tlas_enabled() {
            tracing::info!(
                target: "hwrt",
                console = format_args!("{console_addr:#x}"),
                host = format_args!("{addr:#x}"),
                bytes,
                scratch,
                scene_len = self.entries.len(),
                "hwrt tlas build"
            );
        }
        Some(addr)
    }

    pub fn host_addr(&self, console_addr: u64) -> Option<u64> {
        self.entries.get(&console_addr).map(|e| e.host_addr)
    }

    /// The title freed the memory behind a structure: mark it, and
    /// evict at once if nothing leases or holds it.
    pub fn title_free(&mut self, arena: &mut Arena, console_addr: u64) -> bool {
        match self.entries.get_mut(&console_addr) {
            Some(e) => {
                e.title_freed = true;
                if e.holds.evictable() {
                    self.evict(arena, console_addr)
                } else {
                    false
                }
            }
            None => false,
        }
    }

    pub fn evict(&mut self, _arena: &mut Arena, console_addr: u64) -> bool {
        // The block and the scratch return to their pools, which draw
        // on the arena charge already made — nothing is released back
        // to the arena, and reuse never charges twice.
        let Some(e) = self.entries.remove(&console_addr) else {
            return false;
        };
        self.pool.free(e.host_addr, e.bytes);
        if e.scratch > 0 {
            self.scratch.give_back(e.scratch);
        }
        true
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// What an update request for existing geometry becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Update {
    Refit,
    Rebuild,
}

/// Refit-or-rebuild decision. Refit is only ever chosen when refits are
/// enabled (see [`super::refit_enabled`]) and the topology is unchanged;
/// every other update is a whole build.
pub struct Refit;

impl Refit {
    pub fn decide(refit_enabled: bool, topology_changed: bool) -> Update {
        if refit_enabled && !topology_changed {
            Update::Refit
        } else {
            Update::Rebuild
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn array_bytes(root: u64, blas_addrs: &[u64]) -> Vec<u8> {
        let mut bytes = vec![0u8; HEADER_BYTES + blas_addrs.len() * INSTANCE_BYTES];
        bytes[ROOT_DWORD * 4..ROOT_DWORD * 4 + 8].copy_from_slice(&root.to_le_bytes());
        for (i, &blas) in blas_addrs.iter().enumerate() {
            let inst = Instance {
                transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 7.0],
                id: i as u32,
                mask: 0xff,
                record_offset: 0,
                flags: 0,
                blas,
            };
            inst.write(&mut bytes[HEADER_BYTES + i * INSTANCE_BYTES..]);
        }
        bytes
    }

    #[test]
    fn instance_ingestion_header_root_and_offset56() {
        let bytes = array_bytes(0xdead_beef_1234_5678, &[0xaaaa, 0xbbbb]);
        let array = InstanceArray::parse(&bytes, 2).expect("parses");
        assert_eq!(array.root, 0xdead_beef_1234_5678);
        assert_eq!(array.instances[0].blas, 0xaaaa);
        assert_eq!(array.instances[1].blas, 0xbbbb);
        assert_eq!(array.instances[1].mask, 0xff);
        assert_eq!(array.instances[0].transform[11], 7.0);
        assert!(InstanceArray::parse(&bytes, 3).is_none());
        assert!(InstanceArray::parse(&bytes[..40], 0).is_none());
    }

    #[test]
    fn shape_names_match_the_recorded_census() {
        assert_eq!(shape_name(962), "main-962");
        assert_eq!(shape_name(731), "sentinel-731");
        assert_eq!(shape_name(0), "other");
        assert_eq!(shape_name(963), "other");
    }

    #[test]
    fn census_shape_arrays_ingest() {
        // The recorded census shapes: 962 main + 731 sentinel instances.
        for count in [962usize, 731] {
            let addrs: Vec<u64> = (0..count as u64).map(|i| 0x5000 + i * 0x40).collect();
            let bytes = array_bytes(0x1000, &addrs);
            let array = InstanceArray::parse(&bytes, count).expect("parses");
            assert_eq!(array.instances.len(), count);
            assert_eq!(array.instances[count - 1].blas, *addrs.last().unwrap());
        }
    }

    #[test]
    fn unmapped_instance_gets_mask_zero() {
        let inst = Instance {
            transform: [0.0; 12],
            id: 3,
            mask: 0xff,
            record_offset: 0,
            flags: 0,
            blas: 0x9999,
        };
        assert_eq!(inst.remapped(None).mask, 0);
        let mapped = inst.remapped(Some(0x7777));
        assert_eq!(mapped.blas, 0x7777);
        assert_eq!(mapped.mask, 0xff);
    }

    #[test]
    fn alloc_or_reuse_prefers_freed_block_and_arena_refuses_when_full() {
        let mut arena = Arena::new(1024);
        let mut scene = Scene::new();
        let a = scene.insert(&mut arena, 0x10, 256, 64).expect("fits");
        assert!(scene.insert(&mut arena, 0x20, 4096, 0).is_none(), "over cap refused");
        assert!(arena.used() <= arena.cap());
        assert!(scene.title_free(&mut arena, 0x10));
        assert!(scene.is_empty());
        // The freed block is reused: no new arena charge for the bytes.
        let used_before = arena.used();
        let b = scene.insert(&mut arena, 0x30, 200, 0).expect("reuse fits");
        assert_eq!(b, a);
        assert_eq!(arena.used(), used_before);
    }

    #[test]
    fn held_structure_survives_title_free_until_released() {
        let mut arena = Arena::new(4096);
        let mut scene = Scene::new();
        scene.insert(&mut arena, 0x10, 128, 0).unwrap();
        scene.entries.get_mut(&0x10).unwrap().holds.holds = 1;
        assert!(!scene.title_free(&mut arena, 0x10), "held: not evicted yet");
        assert_eq!(scene.len(), 1);
        scene.entries.get_mut(&0x10).unwrap().holds.holds = 0;
        assert!(scene.evict(&mut arena, 0x10));
        assert!(scene.is_empty());
    }

    #[test]
    fn refit_off_by_default_and_topology_forces_rebuild() {
        assert_eq!(Refit::decide(false, false), Update::Rebuild);
        assert_eq!(Refit::decide(true, true), Update::Rebuild);
        assert_eq!(Refit::decide(true, false), Update::Refit);
    }

    #[test]
    fn scratch_pool_reuses_largest_fitting() {
        let mut pool = ScratchPool::default();
        pool.give_back(128);
        pool.give_back(1024);
        assert_eq!(pool.take(512), Some(1024));
        assert_eq!(pool.take(512), None);
        assert_eq!(pool.take(64), Some(128));
    }
}
