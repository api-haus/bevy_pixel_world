//! Deterministic hash functions for simulation randomness.

/// FNV-1a style mixing for 64-bit values.
#[inline]
fn mix64(mut h: u64) -> u64 {
  h = h.wrapping_mul(0x517c_c1b7_2722_0a95);
  h ^= h >> 32;
  h = h.wrapping_mul(0x517c_c1b7_2722_0a95);
  h ^= h >> 32;
  h
}

/// Hash 2 u64 inputs to 1 u64 output.
#[inline]
pub fn hash21uu64(a: u64, b: u64) -> u64 {
  mix64(a ^ b.rotate_left(32))
}

/// Hash 4 u64 inputs to 1 u64 output.
#[inline]
pub fn hash41uu64(a: u64, b: u64, c: u64, d: u64) -> u64 {
  mix64(a ^ b.rotate_left(16) ^ c.rotate_left(32) ^ d.rotate_left(48))
}

/// Decorrelated channel constant for the phase-order permutation draw.
const CH_PHASE_ORDER: u64 = 0xb000_0000_0000_000b;

/// A deterministic permutation of the four checkerboard phase indices `[0, 1, 2, 3]` for this
/// `(seed, tick)`, so no single tile parity always leads the per-tick schedule.
///
/// The four checkerboard phases are disjoint regardless of the order they run in, so the result is
/// order-independent for movement correctness; what the order changes is which of two adjacent tiles
/// processes a shared seam first. A fixed `0..4` order gives the seam between two specific tile-row
/// parities a constant processing-order bias every tick, which the tile-border empty-line artifact is
/// locked to. Permuting the order per tick de-correlates that bias and roughly halves the artifact.
///
/// Being a pure function of `(seed, tick)` keeps the simulation reproducible and, critically, makes
/// the order independent of how tiles are partitioned across rayon threads — every thread within a
/// phase still operates on disjoint tiles, so the parallel result is unchanged by the permutation.
///
/// Fisher-Yates over four elements; each swap index is drawn from a decorrelated channel of
/// [`hash41uu64`].
#[inline]
pub fn phase_order(seed: u64, tick: u64) -> [usize; 4] {
  let mut order = [0usize, 1, 2, 3];
  let mut i = 3usize;
  while i > 0 {
    let h = hash41uu64(seed, tick, CH_PHASE_ORDER, i as u64);
    let j = (h % (i as u64 + 1)) as usize;
    order.swap(i, j);
    i -= 1;
  }
  order
}
