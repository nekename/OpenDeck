pub mod applications;
pub mod deep_link;
pub mod devices;
pub mod encoder;
pub mod keypad;
pub mod misc;
pub mod property_inspector;
pub mod settings;
pub mod states;
pub mod will_appear;

use serde::Serialize;

#[derive(Serialize)]
struct Coordinates {
	row: u8,
	column: u8,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct GenericInstancePayload {
	settings: serde_json::Value,
	coordinates: Coordinates,
	controller: String,
	state: u16,
	isInMultiAction: bool,
}

fn coordinates_for_position(position: u8, columns: u8) -> Coordinates {
	if columns == 0 {
		Coordinates { row: 0, column: position }
	} else {
		Coordinates {
			row: position / columns,
			column: position % columns,
		}
	}
}

impl GenericInstancePayload {
	fn new(instance: &crate::shared::ActionInstance) -> Self {
		let coordinates = match &instance.context.controller[..] {
			"Encoder" => Coordinates {
				row: 0,
				column: instance.context.position,
			},
			_ => {
				let columns = crate::shared::DEVICES.get(&instance.context.device).map(|d| d.columns).unwrap_or(0);
				coordinates_for_position(instance.context.position, columns)
			}
		};

		Self {
			settings: instance.settings.clone(),
			coordinates,
			controller: instance.context.controller.clone(),
			state: instance.current_state,
			isInMultiAction: instance.context.index != 0,
		}
	}
}

async fn send_to_plugin(plugin: &str, data: &impl Serialize) -> Result<(), anyhow::Error> {
	let message = tokio_tungstenite::tungstenite::Message::Text(serde_json::to_string(data)?.into());
	let sockets = super::PLUGIN_SOCKETS.lock().await;

	if let Some(socket) = sockets.get(plugin) {
		socket.send(message)?;
	} else {
		let mut queues = super::PLUGIN_QUEUES.write().await;
		if queues.contains_key(plugin) {
			queues.get_mut(plugin).unwrap().push(message);
		} else {
			queues.insert(plugin.to_owned(), vec![message]);
		}
	}

	Ok(())
}

async fn send_to_all_plugins(data: &impl Serialize) -> Result<(), anyhow::Error> {
	let mut entries = tokio::fs::read_dir(crate::shared::config_dir().join("plugins")).await?;
	while let Ok(Some(entry)) = entries.next_entry().await {
		if let (Ok(Some(_)), Some(uuid)) = (crate::plugins::resolve_plugin_entry(&entry.path()), entry.file_name().to_str()) {
			let _ = send_to_plugin(uuid, data).await;
		}
	}
	Ok(())
}

#[allow(clippy::map_entry)]
async fn send_to_property_inspector(context: &crate::shared::ActionContext, data: &impl Serialize) -> Result<(), anyhow::Error> {
	let message = tokio_tungstenite::tungstenite::Message::Text(serde_json::to_string(data)?.into());
	let sockets = super::PROPERTY_INSPECTOR_SOCKETS.lock().await;

	if let Some(socket) = sockets.get(&context.to_string()) {
		socket.send(message)?;
	} else {
		let mut queues = super::PROPERTY_INSPECTOR_QUEUES.write().await;
		if queues.contains_key(&context.to_string()) {
			queues.get_mut(&context.to_string()).unwrap().push(message);
		} else {
			queues.insert(context.to_string(), vec![message]);
		}
	}

	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn coordinates_handle_zero_columns_without_panicking() {
		let zero_col = coordinates_for_position(3, 0);
		assert_eq!(zero_col.row, 0);
		assert_eq!(zero_col.column, 3);

		let grid = coordinates_for_position(7, 5);
		assert_eq!(grid.row, 1);
		assert_eq!(grid.column, 2);
	}
}
