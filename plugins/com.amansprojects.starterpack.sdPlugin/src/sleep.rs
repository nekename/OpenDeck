use openaction::*;

use serde::{Deserialize, Serialize};

const ALL_DEVICES: &str = "all";

#[derive(Serialize)]
struct SleepDeviceEvent {
	event: &'static str,
	device: Option<String>,
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
pub struct SleepSettings {
	device: Option<String>,
}

pub struct SleepAction;
#[async_trait]
impl Action for SleepAction {
	const UUID: &'static str = "com.amansprojects.starterpack.sleep";
	type Settings = SleepSettings;

	async fn key_up(&self, instance: &Instance, settings: &Self::Settings) -> OpenActionResult<()> {
		let device = match settings.device.as_deref() {
			Some(ALL_DEVICES) => None,
			Some(device) => Some(device.to_owned()),
			None => Some(instance.device_id.clone()),
		};
		send_arbitrary_json(SleepDeviceEvent {
			event: "sleepDevice",
			device,
		})
		.await
	}

	async fn property_inspector_did_appear(
		&self,
		instance: &Instance,
		_settings: &Self::Settings,
	) -> OpenActionResult<()> {
		instance
			.send_to_property_inspector(serde_json::json!({
				"event": "updateDevices",
				"devices": get_connected_devices().await.keys().collect::<Vec<_>>(),
			}))
			.await
	}
}

pub(crate) async fn update_devices() -> OpenActionResult<()> {
	let message = serde_json::json!({
		"event": "updateDevices",
		"devices": get_connected_devices().await.keys().collect::<Vec<_>>(),
	});
	for instance in visible_instances(SleepAction::UUID).await {
		instance.send_to_property_inspector(message.clone()).await?;
	}
	Ok(())
}
