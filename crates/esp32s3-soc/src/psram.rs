//! 32 KB 4-way set-associative Data Cache + 8 MB Octal PSRAM simulator for ESP32-S3R8.
//!
//! Models exact ESP32-S3 cache geometry:
//! - Total DCache: 32 KB (`DCACHE_BYTES`)
//! - Line size: 32 bytes (`DCACHE_LINE_BYTES`)
//! - Associativity: 4-way (`DCACHE_WAYS`) -> 256 sets
//! - Miss penalty: 42 CPU cycles (Octal PSRAM @ 80 MHz DDR) + 18 extra cycles under MSPI GDMA contention.

use waveshare_175c_hal::hw::{DCACHE_LINE_BYTES, DCACHE_WAYS, PSRAM_BYTES};

const NUM_SETS: usize = (32 * 1024) / (DCACHE_LINE_BYTES * DCACHE_WAYS); // 256 sets

/// Cycles spent on a 32-byte DCache miss to 80 MHz Octal PSRAM.
pub const PSRAM_MISS_CYCLES: u64 = 42;
/// Extra stall cycles per miss when SPI2 QSPI GDMA is simultaneously reading from PSRAM.
pub const PSRAM_DMA_CONTENTION_CYCLES: u64 = 18;
/// Cycles for a DCache hit.
pub const PSRAM_HIT_CYCLES: u64 = 1;

#[derive(Clone, Copy, Default)]
struct CacheLine {
    tag: u32,
    valid: bool,
    last_used: u64,
}

pub struct OctalPsram {
    pub memory: Vec<u8>,
    pub bump_offset: u32,
    pub peak_allocated: u32,
    sets: Vec<[CacheLine; DCACHE_WAYS]>,
    access_tick: u64,
    // Per-frame telemetry
    pub frame_hits: u64,
    pub frame_misses: u64,
    pub frame_hit_cycles: u64,
    pub frame_stall_cycles: u64,
    pub frame_contention_misses: u64,
}

impl OctalPsram {
    pub fn new() -> Self {
        Self {
            memory: vec![0u8; PSRAM_BYTES],
            bump_offset: 0,
            peak_allocated: 0,
            sets: vec![[CacheLine::default(); DCACHE_WAYS]; NUM_SETS],
            access_tick: 0,
            frame_hits: 0,
            frame_misses: 0,
            frame_hit_cycles: 0,
            frame_stall_cycles: 0,
            frame_contention_misses: 0,
        }
    }

    pub fn reset_frame_stats(&mut self) {
        self.frame_hits = 0;
        self.frame_misses = 0;
        self.frame_hit_cycles = 0;
        self.frame_stall_cycles = 0;
        self.frame_contention_misses = 0;
    }

    pub fn flush_cache(&mut self) {
        for set in &mut self.sets {
            *set = [CacheLine::default(); DCACHE_WAYS];
        }
    }

    pub fn alloc(&mut self, bytes: u32) -> Option<u32> {
        // Align to 32-byte cache line boundary like real esp_heap_caps_aligned_alloc
        let aligned_offset = (self.bump_offset + 31) & !31;
        let end = aligned_offset.checked_add(bytes)?;
        if (end as usize) > PSRAM_BYTES {
            return None;
        }
        self.bump_offset = end;
        if end > self.peak_allocated {
            self.peak_allocated = end;
        }
        Some(aligned_offset)
    }

    pub fn reset_heap(&mut self) {
        self.bump_offset = 0;
    }

    /// Touch a single address through the 32 KB 4-way LRU DCache and return incurred CPU cycles.
    #[inline]
    pub fn touch_cache_line(&mut self, addr: u32, dma_reading_psram: bool) -> u64 {
        self.access_tick += 1;
        let line_addr = addr >> 5; // divide by 32 bytes
        let set_idx = (line_addr as usize) & (NUM_SETS - 1);
        let tag = line_addr >> 8;

        let set = &mut self.sets[set_idx];
        for way in set.iter_mut() {
            if way.valid && way.tag == tag {
                way.last_used = self.access_tick;
                self.frame_hits += 1;
                self.frame_hit_cycles += PSRAM_HIT_CYCLES;
                return PSRAM_HIT_CYCLES;
            }
        }

        // Cache miss: find invalid way or LRU way
        let mut victim = 0;
        let mut oldest = u64::MAX;
        for (i, way) in set.iter().enumerate() {
            if !way.valid {
                victim = i;
                break;
            }
            if way.last_used < oldest {
                oldest = way.last_used;
                victim = i;
            }
        }
        set[victim] = CacheLine {
            tag,
            valid: true,
            last_used: self.access_tick,
        };

        self.frame_misses += 1;
        let penalty = if dma_reading_psram {
            self.frame_contention_misses += 1;
            PSRAM_MISS_CYCLES + PSRAM_DMA_CONTENTION_CYCLES
        } else {
            PSRAM_MISS_CYCLES
        };
        self.frame_stall_cycles += penalty;
        penalty
    }

    #[inline]
    pub fn read_u16(&mut self, addr: u32, dma_reading_psram: bool) -> (u16, u64) {
        let idx = addr as usize;
        let Some(end) = idx.checked_add(2) else {
            return (0, 0);
        };
        if end > self.memory.len() {
            return (0, 0);
        }
        let mut cycles = self.touch_cache_line(addr, dma_reading_psram);
        // Unaligned u16 crossing a 32-byte cache line touches the next line too
        if (addr & 31) == 31 {
            cycles += self.touch_cache_line(addr + 1, dma_reading_psram);
        }
        let val = u16::from_be_bytes([self.memory[idx], self.memory[idx + 1]]);
        (val, cycles)
    }

    #[inline]
    pub fn write_u16(&mut self, addr: u32, val: u16, dma_reading_psram: bool) -> u64 {
        let idx = addr as usize;
        let Some(end) = idx.checked_add(2) else {
            return 0;
        };
        if end > self.memory.len() {
            return 0;
        }
        let mut cycles = self.touch_cache_line(addr, dma_reading_psram);
        if (addr & 31) == 31 {
            cycles += self.touch_cache_line(addr + 1, dma_reading_psram);
        }
        let bytes = val.to_be_bytes();
        self.memory[idx] = bytes[0];
        self.memory[idx + 1] = bytes[1];
        cycles
    }

    pub fn read_slice(&mut self, addr: u32, dst: &mut [u8], dma_reading_psram: bool) -> u64 {
        let start = addr as usize;
        let len = dst.len();
        let Some(end_idx) = start.checked_add(len) else {
            return 0;
        };
        if len == 0 || end_idx > self.memory.len() {
            return 0;
        }
        dst.copy_from_slice(&self.memory[start..end_idx]);
        let mut cycles = 0u64;
        let mut cur = addr & !31;
        let end = end_idx as u32;
        while cur < end {
            cycles += self.touch_cache_line(cur, dma_reading_psram);
            // Burst copy overhead ~0.5 cyc/byte -> ~8 ALU cycles per 32-byte line
            cycles += 8;
            self.frame_hit_cycles += 8;
            cur = cur.saturating_add(32);
        }
        cycles
    }

    pub fn write_slice(&mut self, addr: u32, src: &[u8], dma_reading_psram: bool) -> u64 {
        let start = addr as usize;
        let len = src.len();
        let Some(end_idx) = start.checked_add(len) else {
            return 0;
        };
        if len == 0 || end_idx > self.memory.len() {
            return 0;
        }
        self.memory[start..end_idx].copy_from_slice(src);
        let mut cycles = 0u64;
        let mut cur = addr & !31;
        let end = end_idx as u32;
        while cur < end {
            cycles += self.touch_cache_line(cur, dma_reading_psram);
            cycles += 8;
            self.frame_hit_cycles += 8;
            cur = cur.saturating_add(32);
        }
        cycles
    }
}

impl Default for OctalPsram {
    fn default() -> Self {
        Self::new()
    }
}
