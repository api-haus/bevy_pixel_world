pub mod config;
pub mod core;
#[cfg(feature = "editor")]
pub mod editor;
pub mod platform;
pub mod visual_debug;
pub mod world;

use std::path::PathBuf;

use bevy::prelude::*;

pub struct GameplayPlugin {
  pub materials_config_path: PathBuf,
}

impl GameplayPlugin {
  pub fn new(materials_config_path: impl Into<PathBuf>) -> Self {
    Self {
      materials_config_path: materials_config_path.into(),
    }
  }
}

impl Plugin for GameplayPlugin {
  fn build(&self, app: &mut App) {
    app
      .add_plugins(config::ConfigPlugin)
      .add_plugins(core::CorePlugin)
      .add_plugins(world::WorldPlugin::new(&self.materials_config_path));

    #[cfg(feature = "editor")]
    app.add_plugins(editor::EditorPlugin);

    app.add_plugins(visual_debug::VisualDebugPlugin);
  }
}
