# Merge bevy_pixel_world into game crate

**Status: DONE**

Consolidated into `crates/game/src/pixel_world/`. Module reorganization into domain folders (characters/, gameplay/, environment/) also complete.

## Completed

- [x] Move bevy_pixel_world contents to `crates/game/src/pixel_world/`
- [x] Update all internal imports
- [x] Update Cargo.toml workspace members
- [x] Remove separate crate directory
- [x] Domain-oriented module reorganization (characters, gameplay, environment)
