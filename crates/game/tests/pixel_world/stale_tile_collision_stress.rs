//! Stress test for stale tile collision cache.
//!
//! Rapidly paints and erases terrain while moving the query point to
//! trigger collision mesh regeneration. Verifies that the collision cache
//! never contains stale geometry that disagrees with the actual pixel data.
//!
//! Run: cargo test -p game stale_tile_collision_stress

use std::path::Path;
use std::time::{Duration, Instant};

use bevy::app::{TaskPoolOptions, TaskPoolPlugin};
use bevy::prelude::*;
use game::pixel_world::{
  AsyncTaskBehavior, CollisionCache, CollisionConfig, CollisionQueryPoint, ColorIndex,
  MaterialSeeder, Materials, PersistenceConfig, Pixel, PixelWorld, PixelWorldPlugin,
  SpawnPixelWorld, StreamingCamera, TilePos, WorldPos, WorldRect, extract_tile_grid,
  grid_has_collision, material_ids,
};
use tempfile::TempDir;

const TILE_SIZE: i64 = 32;

struct TestHarness {
  app: App,
  camera: Entity,
  query_point: Entity,
}

impl TestHarness {
  fn new(save_path: &Path) -> Self {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins.set(TaskPoolPlugin {
      task_pool_options: TaskPoolOptions::with_num_threads(4),
    }));

    app.add_plugins(bevy::transform::TransformPlugin);
    app.add_plugins(bevy::asset::AssetPlugin::default());
    app.add_plugins(bevy::image::ImagePlugin::default());
    app.add_plugins(bevy::scene::ScenePlugin);
    app.add_plugins(bevy::gizmos::GizmoPlugin);

    app.add_plugins(PixelWorldPlugin::new(PersistenceConfig::at(save_path)));
    app.insert_resource(AsyncTaskBehavior::Poll);
    app.insert_resource(CollisionConfig::default().with_radius(2).with_gizmos(false));

    let camera = app
      .world_mut()
      .spawn((
        Transform::default(),
        GlobalTransform::default(),
        StreamingCamera,
      ))
      .id();

    let query_point = app
      .world_mut()
      .spawn((
        Transform::default(),
        GlobalTransform::default(),
        CollisionQueryPoint,
      ))
      .id();

    app
      .world_mut()
      .commands()
      .queue(SpawnPixelWorld::new(MaterialSeeder::new(42)));

    app.update();

    Self {
      app,
      camera,
      query_point,
    }
  }

  fn run_until_seeded(&mut self) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
      self.app.update();
      std::thread::yield_now();
      let mut q = self.app.world_mut().query::<&PixelWorld>();
      if let Ok(world) = q.single(self.app.world()) {
        if world.get_pixel(WorldPos::new(0, 0)).is_some() {
          return;
        }
      }
    }
    panic!("World not seeded within 5 seconds");
  }

  fn run(&mut self, updates: usize) {
    for _ in 0..updates {
      self.app.update();
    }
  }

  fn move_camera(&mut self, position: Vec3) {
    let mut transform = self
      .app
      .world_mut()
      .get_mut::<Transform>(self.camera)
      .unwrap();
    transform.translation = position;
    drop(transform);
    let mut global = self
      .app
      .world_mut()
      .get_mut::<GlobalTransform>(self.camera)
      .unwrap();
    *global = GlobalTransform::from(Transform::from_translation(position));
  }

  fn move_query_point(&mut self, pos: Vec2) {
    let pos3 = pos.extend(0.0);
    let mut transform = self
      .app
      .world_mut()
      .get_mut::<Transform>(self.query_point)
      .unwrap();
    transform.translation = pos3;
    drop(transform);
    let mut global = self
      .app
      .world_mut()
      .get_mut::<GlobalTransform>(self.query_point)
      .unwrap();
    *global = GlobalTransform::from(Transform::from_translation(pos3));
  }

  fn paint_circle(&mut self, center_x: i64, center_y: i64, radius: i64, pixel: Pixel) {
    let rect = WorldRect::centered(center_x, center_y, radius as u32);
    let mut q = self.app.world_mut().query::<&mut PixelWorld>();
    if let Ok(mut world) = q.single_mut(self.app.world_mut()) {
      world.blit(
        rect,
        |frag| {
          let dx = frag.x - center_x;
          let dy = frag.y - center_y;
          if dx * dx + dy * dy <= radius * radius {
            Some(pixel)
          } else {
            None
          }
        },
        Default::default(),
      );
    }
  }

  /// Verifies that the collision cache agrees with actual pixel data.
  ///
  /// For each tile near the query point that has a cached mesh, checks that
  /// `grid_has_collision(extract_tile_grid(...))` matches
  /// `cache.get(tile).map(|m| !m.is_empty())`.
  ///
  /// Returns mismatches as (tile, grid_has_collision, cache_has_collision).
  fn verify_collision_consistency(&mut self, radius: u32) -> Vec<(TilePos, bool, bool)> {
    let query_transform = self
      .app
      .world()
      .get::<Transform>(self.query_point)
      .unwrap()
      .translation
      .truncate();

    let center_tile = TilePos::new(
      (query_transform.x / TILE_SIZE as f32).floor() as i64,
      (query_transform.y / TILE_SIZE as f32).floor() as i64,
    );

    let r = radius as i64;

    // Collect cached tile states first (immutable borrow of world)
    let tiles_to_check: Vec<(TilePos, bool)> = {
      let cache = self.app.world().resource::<CollisionCache>();
      let mut tiles = Vec::new();
      for dy in -r..=r {
        for dx in -r..=r {
          let tile = TilePos::new(center_tile.x + dx, center_tile.y + dy);
          if let Some(mesh) = cache.get(tile) {
            tiles.push((tile, !mesh.is_empty()));
          }
        }
      }
      tiles
    };

    // Use a fresh Materials registry (same defaults as the app's)
    let materials = Materials::default();

    let mut mismatches = Vec::new();
    let mut q = self.app.world_mut().query::<&PixelWorld>();
    if let Ok(world) = q.single(self.app.world()) {
      for &(tile, cache_has_collision) in &tiles_to_check {
        let grid = extract_tile_grid(world, tile, &materials);
        let grid_has = grid_has_collision(&grid);
        if grid_has != cache_has_collision {
          mismatches.push((tile, grid_has, cache_has_collision));
        }
      }
    }

    mismatches
  }
}

/// Stress test: rapidly paint/erase terrain while moving the query point.
///
/// This targets the race condition where an old async collision task completes
/// after a tile has been invalidated and re-dispatched, causing stale geometry
/// to overwrite the newer dispatch's in-flight entry.
#[test]
fn stale_tile_collision_stress() {
  let temp_dir = TempDir::new().unwrap();
  let save_path = temp_dir.path().join("stale_collision.save");

  let mut harness = TestHarness::new(&save_path);
  harness.move_camera(Vec3::ZERO);
  harness.move_query_point(Vec2::ZERO);
  harness.run_until_seeded();

  // Let initial collision meshes generate
  harness.run(10);

  let stone = Pixel::new(material_ids::STONE, ColorIndex(100));
  let void = Pixel::VOID;

  // Stress loop: alternate painting and erasing while slowly moving
  for step in 0..40 {
    // Move query point slowly
    let x = (step as f32 * 8.0) - 160.0;
    harness.move_query_point(Vec2::new(x, 0.0));

    // Alternate between painting stone and erasing
    let cx = x as i64;
    let cy = 0i64;
    let radius = 15i64;

    if step % 2 == 0 {
      harness.paint_circle(cx, cy, radius, stone);
    } else {
      harness.paint_circle(cx, cy, radius, void);
    }

    // Run 1-2 updates to let some tasks dispatch but not all complete
    harness.run(1 + (step % 2));
  }

  // Settle: let all in-flight tasks complete
  harness.run(30);

  // Verify consistency
  let mismatches = harness.verify_collision_consistency(2);

  assert!(
    mismatches.is_empty(),
    "Found {} stale collision cache entries:\n{}",
    mismatches.len(),
    mismatches
      .iter()
      .map(|(tile, grid_has, cache_has)| format!(
        "  tile ({}, {}): grid_has_collision={}, cache_has_collision={}",
        tile.x, tile.y, grid_has, cache_has
      ))
      .collect::<Vec<_>>()
      .join("\n")
  );
}
