# Stale Tile Collision

Tile colliders get stuck and don't update even when the player character is nearby. Invisible walls or phantom floors persist after terrain changes.

## Symptoms

- Player collides with terrain that no longer exists (e.g. after digging or CA simulation)
- Colliders remain from a previous state of the chunk
- Moving away and back doesn't fix it — colliders stay stale

## Investigation Areas

- [ ] Check `invalidate_dirty_tiles` — is it actually running and finding dirty tiles?
- [ ] Check `tile_collision_dirty` flag setting — are all mutation paths marking tiles dirty? (CA sim, pixel body blit/clear, brush operations)
- [ ] Check `CollisionCache` generation counter — stale generation should trigger re-dispatch but verify `sync_physics_colliders` compares correctly
- [ ] Check `dispatch_collision_tasks` proximity check — does it skip tiles that are dirty but already have a cached (stale) mesh?
- [ ] Check async task completion — are tasks getting dropped or stuck in `in_flight` state?
- [ ] Check `PhysicsColliderRegistry` — does `sync_physics_colliders` actually despawn stale colliders or just skip them?
- [ ] Check if `wake_bodies_near_tiles` fires for the player's KinematicCharacterController (it may only wake dynamic bodies)

## Key Files

- `pixel_world/collision/systems.rs` — dispatch, invalidation, grid extraction, task polling
- `pixel_world/collision/cache.rs` — mesh cache, generation counters, in-flight tracking
- `pixel_world/collision/physics/mod.rs` — collider registry, spawn/despawn/sync
- `pixel_world/primitives/chunk.rs` — per-tile collision dirty flags
- `pixel_world/scheduling/blitter.rs` — marks tiles dirty on pixel writes
