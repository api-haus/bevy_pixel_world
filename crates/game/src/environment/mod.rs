pub mod ambiance;
pub mod time_of_day;

use bevy::prelude::*;

pub struct EnvironmentPlugin;

impl Plugin for EnvironmentPlugin {
  fn build(&self, app: &mut App) {
    app
      .add_plugins(time_of_day::TimeOfDayPlugin)
      .add_plugins(ambiance::Ambiance2DPlugin);
  }
}
