# Pixel Camera Alignment

Camera has stepping artifacts and is not smooth during motion. Visible judder/jitter when the player moves.

## Symptoms

- Camera snaps to pixel grid but subpixel smoothing doesn't fully eliminate visible stepping
- Movement feels chunky rather than fluid
- Artifacts visible at chunk/tile boundaries during motion

## Investigation Areas

- [ ] Verify `subpixel_smoothing` is enabled in `PixelCameraConfig`
- [ ] Check timing: `camera_follow` runs in `PostUpdate` before `PixelCameraSet` — confirm ordering is correct with Bevy 0.17 schedule
- [ ] Check interpolation pipeline: `VisualPosition` lerp uses `overstep_fraction()` — verify this produces correct values at current tick rate
- [ ] Check blit shader UV offset: `subpixel_offset` applied in `blit.wgsl` — confirm no rounding/truncation
- [ ] Check if margin pixels are sufficient (currently 1-2px) — edge cases at viewport boundary
- [ ] Check `pixel_camera_snap()` rounding: `round()` vs `floor()` can cause 1px oscillation
- [ ] Profile frame timing — irregular frame deltas can cause visible stuttering even with correct interpolation

## Key Files

- `pixel_world/pixel_camera/systems.rs` — snap logic, subpixel offset calculation
- `pixel_world/pixel_camera/shaders/blit.wgsl` — UV offset application
- `pixel_world/pixel_camera/config.rs` — smoothing config
- `characters/player/interpolation.rs` — physics-to-visual interpolation
- `gameplay/core/camera.rs` — camera follow system
