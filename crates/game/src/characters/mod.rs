pub mod input;
pub mod player;

use bevy::prelude::*;

pub struct CharactersPlugin;

impl Plugin for CharactersPlugin {
  fn build(&self, app: &mut App) {
    app
      .add_plugins(input::InputPlugin)
      .add_plugins(player::PlayerPlugin);
  }
}
