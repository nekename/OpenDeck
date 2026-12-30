//! Display-only actions for the infobar. Their appearance is configured by the user, so there are no device events to handle.

use openaction::*;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
pub struct InfobarSettings {}

pub struct TextAction;
#[async_trait]
impl Action for TextAction {
	const UUID: &'static str = "com.amansprojects.starterpack.text";
	type Settings = InfobarSettings;
}

#[derive(Deserialize)]
struct SetImageMessage {
	image: Option<String>,
}

pub struct ImageAction;
#[async_trait]
impl Action for ImageAction {
	const UUID: &'static str = "com.amansprojects.starterpack.image";
	type Settings = InfobarSettings;

	async fn send_to_plugin(
		&self,
		instance: &Instance,
		_settings: &Self::Settings,
		payload: &serde_json::Value,
	) -> OpenActionResult<()> {
		let message: SetImageMessage = serde_json::from_value(payload.clone())?;
		instance.set_image(message.image, None).await
	}
}
