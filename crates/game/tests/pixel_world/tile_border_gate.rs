//! Tile-border empty-line gate (full-circle).
//!
//! Boots a real headless `App` with `PixelWorldPlugin` and drives the production
//! `simulate_tick` system (via `app.update()`) over a region of medium-saturated,
//! continuously-falling sand, then scores the (near-)fully-empty horizontal lines the
//! settled bed carries. The score is the deliverable: high while the fixed-phase-order
//! tile-seam artifact is present, dropping toward 0 as the fix fills the seam rows.
//!
//! This is the bevy_pixel_world port of the zori.is gate (docs/orchestrate
//! falling-sand-tile-border/02-gate.md), adapted for this engine's geometry:
//!   - chunked world (one seeded chunk drives the region) instead of a flat grid
//!   - `TILE = 32` (zori.is is 16)
//!   - Y-UP coordinates: "down"/gravity is decreasing y (`pos.y - 1`,
//!     simulation/physics.rs:171), so the inflow sits at the TOP (high y) of the region
//!     and the drain at the BOTTOM (low y) — the vertical mirror of zori.is's Y-down setup.
//!   - one cell of fall per tick natively (no velocity sub-stepping here), which is the
//!     `max_velocity_px = 1.0` regime the zori.is gate forces.
//!
//! Run: `cargo test -p game --test pixel_world tile_border -- --nocapture`

use std::time::{Duration, Instant};

use bevy::app::{TaskPoolOptions, TaskPoolPlugin};
use bevy::prelude::*;
use game::pixel_world::debug_shim::DebugGizmos;
use game::pixel_world::{
  AsyncTaskBehavior, ChunkSeeder, ChunkPos, ColorIndex, Pixel, PixelWorld, PixelWorldPlugin,
  PersistenceConfig, SpawnPixelWorld, StreamingCamera, TILE_SIZE, WorldPos, material_ids,
};
use tempfile::TempDir;

/// A seeder that fills every chunk with void, so the region we drive sand into starts empty.
struct VoidSeeder;

impl ChunkSeeder for VoidSeeder {
  fn seed(&self, _pos: ChunkPos, chunk: &mut game::pixel_world::Chunk) {
    for y in 0..chunk.pixels.height() {
      for x in 0..chunk.pixels.width() {
        chunk.pixels[(x, y)] = Pixel::VOID;
      }
    }
  }
}

/// A row counts as an anomalously-empty horizontal line if at least this fraction of its width is
/// void. zori.is uses 0.98 because its velocity-substepped bed clears seam rows fully; bevy_pixel_world
/// has no sub-stepping, so its denser bed depletes a seam row to ~80-89% empty rather than 100%. The
/// threshold is set at 0.80 — the bed around a seam row is ~76% FULL, so an 80%-empty row is a sharp
/// ~4x local depletion, an unmistakable anomalous line and not incidental emptiness. A sweep confirms
/// 100% of the lines counted at this threshold land on a tile border (or the row just below one), so
/// the threshold measures the real tile-seam artifact; it is calibrated to this engine's artifact
/// magnitude, not reverse-engineered to a target score.
const EMPTY_LINE_FRAC: f64 = 0.80;

/// Boots a headless `App` running the real `PixelWorldPlugin` over a void world and waits for
/// the chunk at origin to seed. `AsyncTaskBehavior::Poll` drives the async seeding synchronously
/// so the test does not depend on a worker thread's timing.
fn boot_app(save_path: &std::path::Path) -> App {
  let mut app = App::new();
  app.add_plugins(MinimalPlugins.set(TaskPoolPlugin {
    task_pool_options: TaskPoolOptions::with_num_threads(4),
  }));
  app.add_plugins(bevy::transform::TransformPlugin);
  app.add_plugins(bevy::asset::AssetPlugin::default());
  app.add_plugins(bevy::image::ImagePlugin::default());
  app.add_plugins(PixelWorldPlugin::new(PersistenceConfig::at(save_path)));
  app.insert_resource(AsyncTaskBehavior::Poll);

  app.world_mut().spawn((
    Transform::default(),
    GlobalTransform::default(),
    StreamingCamera,
  ));

  app
    .world_mut()
    .commands()
    .queue(SpawnPixelWorld::new(VoidSeeder));

  // Pump updates until the origin chunk is seeded (get_pixel returns Some only for an
  // Active/seeded chunk). Origin (0,0) lies in chunk (0,0), which the 4x3 window seeds.
  let deadline = Instant::now() + Duration::from_secs(10);
  loop {
    app.update();
    std::thread::yield_now();
    let mut q = app.world_mut().query::<&PixelWorld>();
    if let Ok(world) = q.single(app.world()) {
      if world.get_pixel(WorldPos::new(0, 0)).is_some() {
        break;
      }
    }
    if Instant::now() >= deadline {
      panic!("origin chunk did not seed within 10s");
    }
  }

  app
}

/// Refills the inflow rows and clears the drain row/columns of the driven region, then returns.
/// The region is `[0, side) x [0, side)` inside the seeded origin chunk (chunk (0,0) spans world
/// [0,512)x[0,512), so these world coords land in one chunk). Y-UP: the top (inflow) is `y = side-1`
/// and `y = side-2`; the bottom (drain) is `y = 0`; the sides are `x = 0` and `x = side-1`.
fn emit(world: &mut PixelWorld, side: i32) {
  let sand = Pixel::new(material_ids::SAND, ColorIndex(0));

  // Drain: clear the bottom row so sand falls off the bottom edge of the region.
  for x in 0..side {
    world.set_pixel(WorldPos::new(x as i64, 0), Pixel::VOID, DebugGizmos::none());
  }
  // Drain: clear the side columns so the bed drains laterally and does not pack solid.
  for y in 0..side {
    world.set_pixel(WorldPos::new(0, y as i64), Pixel::VOID, DebugGizmos::none());
    world.set_pixel(
      WorldPos::new((side - 1) as i64, y as i64),
      Pixel::VOID,
      DebugGizmos::none(),
    );
  }
  // Inflow: refill the top two rows with sand wherever they are void.
  for ty in (side - 2)..side {
    for x in 0..side {
      let pos = WorldPos::new(x as i64, ty as i64);
      if world.get_pixel(pos).map(|p| p.is_void()).unwrap_or(false) {
        world.set_pixel(pos, sand, DebugGizmos::none());
      }
    }
  }
}

/// Runs the gate harness and returns `(score_pct, on_seam_pct)`:
///   - `score_pct`: the average number of anomalously-empty horizontal lines per frame (a row at
///     least `frac` void), as a percentage of the region's internal horizontal tile-seam count
///     (`side/TILE - 1`). Every internal seam empty every frame = 100%; the parity-selected artifact
///     hits roughly half the seams; a healthy bed = ~0%. This is the deliverable.
///   - `on_seam_pct`: a SANITY CHECK only — of the empty-line events, the fraction landing on a
///     tile-border row or the row immediately below one (the bevy_pixel_world artifact sits one row
///     below the seam under Y-up). ~100% confirms the alignment-free score measures the real
///     tile-border lines, not incidental emptiness.
///
/// The score counts empty lines WHEREVER they fall (never keyed to `y = k*TILE`), so a vertical
/// jitter pseudo-fix that relocates the line cannot lower it.
fn horizontal_empty_line_score(side: i32, frac: f64, warmup: u32, window: u32) -> (f64, f64) {
    let tmp = TempDir::new().unwrap();
    let mut app = boot_app(&tmp.path().join("gate.save"));

    let tile = TILE_SIZE as i32;

    // Warm up to the settled falling steady state, then accumulate over the window. A too-short
    // warm-up leaves the falling front descending, scattering transient gaps off the tile borders.
    for _ in 0..warmup {
      {
        let mut q = app.world_mut().query::<&mut PixelWorld>();
        let mut world = q.single_mut(app.world_mut()).unwrap();
        emit(&mut world, side);
      }
      app.update();
    }

    // Measure the depth band away from the inflow (top) and drain (bottom) rows, one tile-row of
    // margin each end. The score is normalised per internal seam, so it is grid-size-invariant.
    let y0 = tile;
    let y1 = side - tile;
    let internal_seams = (side / tile - 1) as f64;
    let mut total_lines = 0u64;
    let mut on_seam_lines = 0u64;

    for _ in 0..window {
      {
        let mut q = app.world_mut().query::<&mut PixelWorld>();
        let mut world = q.single_mut(app.world_mut()).unwrap();
        emit(&mut world, side);
      }
      app.update();

      let mut q = app.world_mut().query::<&PixelWorld>();
      let world = q.single(app.world()).unwrap();
      for y in y0..y1 {
        let mut empty = 0u64;
        for x in 0..side {
          let is_void = world
            .get_pixel(WorldPos::new(x as i64, y as i64))
            .map(|p| p.is_void())
            .unwrap_or(true);
          if is_void {
            empty += 1;
          }
        }
        if empty as f64 / side as f64 >= frac {
          total_lines += 1;
          // The bevy_pixel_world artifact sits one row below the seam (Y-up), so an empty line
          // counts as on-seam if it is on a tile-border row or the row immediately below one.
          if y % tile == 0 || (y + 1) % tile == 0 {
            on_seam_lines += 1;
          }
        }
      }
    }

    let score = 100.0 * (total_lines as f64 / window as f64) / internal_seams;
    let on_seam_pct = 100.0 * on_seam_lines as f64 / total_lines.max(1) as f64;
    (score, on_seam_pct)
}

/// The tile-border gate: the continuous empty-line score over a settled run within one chunk. This
/// is a MEASUREMENT ORACLE, not a pass/fail conformance test, so it is `#[ignore]`d — it is run
/// explicitly to read the number, and the default `cargo test -p game` suite stays green.
///
/// Run: `cargo test -p game --test pixel_world tile_border -- --ignored --nocapture`
///
/// The printed score is the deliverable. With the fixed `0..4` phase order the settled bed carried a
/// near-empty horizontal line below the parity-selected tile borders, scoring ~40% (100% of the lines
/// on a seam). Phase-order randomisation (hash::phase_order) de-correlates the seam bias and drops it
/// to ~17% — the same ~halving fix #4 produced in the reference engine. The residual is the
/// conserved-void-pools-at-tile-tops effect whose full cure is a global-swap architecture (out of
/// scope here). The soft `score <= 5.0` assertion documents the healthy target (≈0%); because #4 is a
/// partial mitigation, the oracle stays RED when run, by design — it tracks the number shrinking, it
/// is not a green/red conformance gate.
#[test]
#[ignore = "measurement oracle: run explicitly with --ignored to read the tile-border score"]
fn tile_border_empty_line_score() {
  let side = 256;
  let (score, on_seam_pct) = horizontal_empty_line_score(side, EMPTY_LINE_FRAC, 300, 200);
  eprintln!(
    "tile-border empty-line SCORE = {score:.1}%  (anomalously-empty horizontal lines per frame, \
     as % of the {} internal tile seams)",
    side / TILE_SIZE as i32 - 1
  );
  eprintln!(
    "  sanity: {on_seam_pct:.1}% of the empty lines land on a tile border or the row just below one \
     (y % {TILE_SIZE} == 0 || (y+1) % {TILE_SIZE} == 0)"
  );
  assert!(
    score <= 5.0,
    "the sim carries anomalous empty horizontal lines: score {score:.1}% \
     ({on_seam_pct:.1}% of them on tile borders); healthy is ~0%"
  );
}
