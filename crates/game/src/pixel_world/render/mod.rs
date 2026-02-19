mod material;
mod pipeline;

pub use material::ChunkMaterial;
pub use pipeline::{
  create_chunk_quad, create_color_table_texture, create_pixel_texture, create_texture, materialize,
  spawn_static_chunk, upload_color_table, upload_pixels, upload_surface,
};

/// RGBA pixel with 8 bits per channel, using sRGB color space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Rgba {
  pub red: u8,
  pub green: u8,
  pub blue: u8,
  pub alpha: u8,
}

impl Rgba {
  #[inline]
  pub const fn new(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
    Self {
      red,
      green,
      blue,
      alpha,
    }
  }
}

/// Creates an opaque RGB color (alpha = 255).
#[inline]
pub const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
  Rgba::new(r, g, b, 255)
}

use bevy::prelude::*;

use crate::pixel_world::material::Materials;

/// Simple color table built from Materials at startup.
///
/// Each material's 8 colors are placed at consecutive indices:
/// material 0 → indices 0-7, material 1 → indices 8-15, etc.
/// Supports up to 32 materials (256 / 8 = 32).
#[derive(Resource)]
pub struct MaterialColorTable {
  pub colors: [Rgba; 256],
}

impl MaterialColorTable {
  /// Builds a color table from the Materials registry.
  pub fn from_materials(materials: &Materials) -> Self {
    let mut colors = [Rgba::new(0, 0, 0, 255); 256];

    let count = materials.len().min(32);
    for material_id in 0..count {
      let material = materials.get(crate::pixel_world::coords::MaterialId(material_id as u8));
      let base = material_id * 8;

      for (color_idx, color) in material.palette.iter().enumerate() {
        let palette_idx = base + color_idx;
        if palette_idx < 256 {
          colors[palette_idx] = *color;
        }
      }
    }

    Self { colors }
  }

  /// Gets the color at an index.
  #[inline]
  pub fn color(&self, index: u8) -> Rgba {
    self.colors[index as usize]
  }
}
