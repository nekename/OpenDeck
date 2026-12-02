use super::Error;

use crate::shared::{Action, ActionContext, ActionInstance, ActionState, Context, DEVICES, config_dir};
use crate::store::profiles::{DEVICE_CONFIGS, LocksMut, acquire_locks, acquire_locks_mut, get_instance_cloned, get_instance_mut, get_slot, get_slot_mut, save_active_page};

use crate::events::frontend::profiles::set_actions_visible;
use crate::events::outbound::devices;
use tauri::{AppHandle, Emitter, Manager, command};
use tokio::fs::remove_dir_all;
use uuid::Uuid;

#[command]
pub async fn create_instance(app: AppHandle, mut action: Action, context: Context) -> Result<Option<ActionInstance>, Error> {
	if !action.controllers.contains(&context.controller) {
		return Ok(None);
	}

	if context.controller == "Encoder" {
		let _ = crate::shared::initialise_encoder_layout(&mut action, None);
	}

	let mut locks = acquire_locks_mut().await;
	let device = DEVICES.get(&context.device).map(|d| d.clone()).ok_or_else(|| Error::new(format!("device {} not found", context.device)))?;
	let profile = locks.profile_configs.get_profile_mut(&device, context.profile)?;

	// Dropping an action onto a slot that is currently showing a pinned action replaces that
	// pinned action: it is told to disappear and drops out of scope until the page action is gone.
	let pinned_underneath = if context.pinned {
		None
	} else {
		profile.page_slot(true, &context.controller, context.position as usize).and_then(|slot| slot.as_ref()).cloned()
	};
	let page_empty = profile.page_slot(false, &context.controller, context.position as usize).is_none_or(|slot| slot.is_none());

	let Some(slot) = profile.page_slot_mut(context.pinned, &context.controller, context.position as usize) else {
		return Err(Error::new(format!("index out of bounds: {}", context.position)));
	};

	let mut toggle_parent = None;
	let (instance, slot_clone) = if let Some(parent) = slot {
		let Some(children) = &mut parent.children else { return Ok(None) };
		let index = match children.last() {
			None => 1,
			Some(instance) => instance.context.index + 1,
		};

		let instance = ActionInstance {
			id: Uuid::new_v4(),
			action: action.clone(),
			context: ActionContext::from_context(context.clone(), index),
			states: action.states.clone(),
			current_state: 0,
			settings: serde_json::Value::Object(serde_json::Map::new()),
			children: None,
		};
		children.push(instance.clone());

		if parent.action.uuid == "opendeck.toggleaction" && parent.states.len() < children.len() {
			parent.states.push(ActionState {
				image: "opendeck/toggle-action.png".to_owned(),
				..Default::default()
			});
			toggle_parent = Some(parent.context.clone());
		}

		(instance, Some(parent.clone()))
	} else {
		let instance = ActionInstance {
			id: Uuid::new_v4(),
			action: action.clone(),
			context: ActionContext::from_context(context.clone(), 0),
			states: action.states.clone(),
			current_state: 0,
			settings: serde_json::Value::Object(serde_json::Map::new()),
			children: if matches!(action.uuid.as_str(), "opendeck.multiaction" | "opendeck.toggleaction") {
				Some(vec![])
			} else {
				None
			},
		};

		*slot = Some(instance.clone());
		let slot_clone = Some(instance.clone());
		(instance, slot_clone)
	};

	if let Some(parent) = toggle_parent {
		let _ = update_state(&app, parent, &mut locks).await;
	}

	save_active_page(&context.device, &mut locks).await?;
	drop(locks);

	// The page action now covers the pinned action that used to show in this slot.
	if page_empty && let Some(old) = pinned_underneath {
		set_actions_visible(std::iter::once(&old), false, false).await;
	}

	// A pinned action stays out of scope while the current page covers its slot.
	if !context.pinned || page_empty {
		let _ = crate::events::outbound::will_appear::will_appear(&instance).await;
	}

	Ok(slot_clone)
}

fn instance_images_dir(context: &ActionContext) -> std::path::PathBuf {
	config_dir()
		.join("images")
		.join(&context.device)
		.join(&context.profile.to_string())
		.join(format!("{}.{}.{}", context.controller, context.position, context.index))
}

#[command]
pub async fn move_instance(source: Context, destination: Context, retain: bool) -> Result<Option<ActionInstance>, Error> {
	if source.controller != destination.controller {
		return Ok(None);
	}

	{
		let locks = crate::store::profiles::acquire_locks().await;
		let dst = crate::store::profiles::get_slot(&destination, &locks).await?;
		if dst.is_some() {
			return Ok(None);
		}
	}

	let mut locks = acquire_locks_mut().await;
	let src = get_slot_mut(&source, &mut locks).await?;

	let Some(mut new) = src.clone() else {
		return Ok(None);
	};
	new.context = ActionContext::from_context(destination.clone(), 0);
	if let Some(children) = &mut new.children {
		for (index, instance) in children.iter_mut().enumerate() {
			instance.context = ActionContext::from_context(destination.clone(), index as u16 + 1);
			for (i, state) in instance.states.iter_mut().enumerate() {
				if !instance.action.states[i].image.is_empty() {
					state.image = instance.action.states[i].image.clone();
				} else {
					state.image = instance.action.icon.clone();
				}
			}
		}
	}

	let old_dir = instance_images_dir(&src.as_ref().unwrap().context);
	let new_dir = instance_images_dir(&new.context);
	let _ = tokio::fs::create_dir_all(&new_dir).await;
	if let Ok(files) = old_dir.read_dir() {
		for file in files.flatten() {
			let _ = tokio::fs::copy(file.path(), new_dir.join(file.file_name())).await;
		}
	}
	for state in new.states.iter_mut() {
		let path = std::path::Path::new(&state.image);
		if path.starts_with(&old_dir) {
			state.image = new_dir.join(path.strip_prefix(&old_dir).unwrap()).to_string_lossy().into_owned();
		}

		if let Some(image_override) = state.image_override.as_mut() {
			let override_path = std::path::Path::new(image_override);
			if override_path.starts_with(&old_dir) {
				*image_override = new_dir.join(override_path.strip_prefix(&old_dir).unwrap()).to_string_lossy().into_owned();
			}
		}
	}

	let dst = get_slot_mut(&destination, &mut locks).await?;
	*dst = Some(new.clone());

	if !retain {
		let src = get_slot_mut(&source, &mut locks).await?;
		if let Some(old) = src {
			let _ = crate::events::outbound::will_appear::will_disappear(old, true).await;
			let _ = remove_dir_all(instance_images_dir(&old.context)).await;
		}
		*src = None;
	}

	let _ = crate::events::outbound::will_appear::will_appear(&new).await;

	save_active_page(&destination.device, &mut locks).await?;

	Ok(Some(new))
}

#[command]
pub async fn remove_instance(context: ActionContext, pinned: bool) -> Result<(), Error> {
	let mut locks = acquire_locks_mut().await;
	let device = DEVICES.get(&context.device).map(|d| d.clone()).ok_or_else(|| Error::new(format!("device {} not found", context.device)))?;
	let profile = locks.profile_configs.get_profile_mut(&device, context.profile)?;

	let holds = |instance: &ActionInstance| {
		instance.context == context || instance.children.as_ref().is_some_and(|children| children.iter().any(|child| child.context == context))
	};

	let page_action = profile.page_slot(false, &context.controller, context.position as usize).and_then(|slot| slot.as_ref());
	let page_holds = page_action.is_some_and(|instance| holds(instance));

	// The caller knows when it is editing the pinned page; otherwise an instance that isn't on
	// the current page must be coming from the pinned page showing through.
	let layer_pinned = if pinned {
		true
	} else if page_holds {
		false
	} else if page_action.is_some() {
		// The current page occupies this slot with a different action, so there is nothing of
		// this context to remove from the layer the caller is looking at.
		return Ok(());
	} else {
		true
	};

	let mut toggle_context = None;

	let Some(slot) = profile.page_slot_mut(layer_pinned, &context.controller, context.position as usize) else {
		return Ok(());
	};
	let Some(instance) = slot else {
		return Ok(());
	};

	if instance.context == context {
		let _ = crate::events::outbound::will_appear::will_disappear(instance, true).await;
		if let Some(children) = &instance.children {
			for child in children {
				let _ = crate::events::outbound::will_appear::will_disappear(child, true).await;
				let _ = remove_dir_all(instance_images_dir(&child.context)).await;
			}
		}
		let _ = remove_dir_all(instance_images_dir(&instance.context)).await;
		*slot = None;
	} else {
		let Some(children) = instance.children.as_mut() else { return Ok(()) };
		for (index, child) in children.iter().enumerate() {
			if child.context == context {
				let _ = crate::events::outbound::will_appear::will_disappear(child, true).await;
				let _ = remove_dir_all(instance_images_dir(&child.context)).await;
				children.remove(index);

				if instance.action.uuid == "opendeck.multiaction"
					&& let Some(settings) = instance.settings.as_object_mut()
					&& let Some(delays) = settings.get_mut("delays").and_then(|v| v.as_array_mut())
				{
					if index == 0 {
						if !delays.is_empty() {
							delays.remove(0);
						}
					} else if index - 1 < delays.len() {
						delays.remove(index - 1);
					}
				}

				break;
			}
		}
		if instance.action.uuid == "opendeck.toggleaction" {
			if instance.current_state as usize >= children.len() {
				instance.current_state = if children.is_empty() { 0 } else { children.len() as u16 - 1 };
			}
			if !children.is_empty() {
				instance.states.pop();
				toggle_context = Some(instance.context.clone());
			}
		}
	}

	// Removing the page action that covered a pinned action brings the pinned action back.
	let revealed = if !layer_pinned
		&& profile
			.page_slot(false, &context.controller, context.position as usize)
			.is_none_or(|slot| slot.is_none())
	{
		profile
			.page_slot(true, &context.controller, context.position as usize)
			.and_then(|slot| slot.as_ref())
			.cloned()
	} else {
		None
	};

	save_active_page(&context.device, &mut locks).await?;

	if let Some(context) = toggle_context {
		let _ = update_state(crate::APP_HANDLE.get().unwrap(), context, &mut locks).await;
	}

	drop(locks);

	if let Some(pinned) = revealed {
		set_actions_visible(std::iter::once(&pinned), true, false).await;
	}

	Ok(())
}

#[derive(Clone, serde::Serialize)]
struct UpdateStateEvent {
	context: ActionContext,
	contents: Option<ActionInstance>,
	pinned: bool,
}

pub async fn update_state(app: &AppHandle, context: ActionContext, locks: &mut LocksMut<'_>) -> Result<(), anyhow::Error> {
	let window = app.get_webview_window("main").unwrap();
	let found = get_instance_cloned(&context, locks).await?;
	window.emit(
		"update_state",
		UpdateStateEvent {
			contents: found.as_ref().map(|(instance, _)| instance.clone()),
			pinned: found.as_ref().is_some_and(|(_, pinned)| *pinned),
			context,
		},
	)?;
	Ok(())
}

fn find_instance_mut<'a>(slot: &'a mut Option<ActionInstance>, context: &ActionContext) -> Option<&'a mut ActionInstance> {
	let instance = slot.as_mut()?;
	if instance.context == *context {
		return Some(instance);
	}

	instance.children.as_mut()?.iter_mut().find(|child| child.context == *context)
}

#[command]
pub async fn set_state(context: ActionContext, index: u16, state: ActionState, pinned: bool) -> Result<(), Error> {
	let mut locks = acquire_locks_mut().await;
	let mut layer: Context = (&context).into();
	layer.pinned = pinned;

	let slot = get_slot_mut(&layer, &mut locks).await?;
	let Some(reference) = find_instance_mut(slot, &context) else {
		return Ok(());
	};
	reference.states[index as usize] = state;
	let clone = reference.clone();
	save_active_page(&context.device, &mut locks).await?;
	crate::events::outbound::states::title_parameters_did_change(&clone, index).await?;
	Ok(())
}

#[command]
pub async fn set_child_delay(parent_context: ActionContext, index: usize, delay_ms: u64, pinned: bool) -> Result<serde_json::Value, Error> {
	let mut locks = acquire_locks_mut().await;
	let mut context: Context = (&parent_context).into();
	context.pinned = pinned;

	let Some(parent) = get_slot_mut(&context, &mut locks).await? else {
		return Ok(serde_json::Value::Null);
	};
	if parent.context != parent_context {
		return Ok(serde_json::Value::Null);
	}

	let delays = parent.settings.get_mut("delays").and_then(|v| v.as_array_mut());
	if let Some(arr) = delays {
		if arr.len() <= index {
			arr.resize(index + 1, serde_json::json!(100));
		}
		arr[index] = serde_json::json!(delay_ms);
	} else {
		if !parent.settings.is_object() {
			parent.settings = serde_json::Value::Object(serde_json::Map::new());
		}
		let map = parent.settings.as_object_mut().unwrap();
		let mut arr = vec![serde_json::json!(100); index + 1];
		arr[index] = serde_json::json!(delay_ms);
		map.insert("delays".to_string(), serde_json::Value::Array(arr));
	}
	let parent_settings = parent.settings.clone();

	save_active_page(&parent_context.device, &mut locks).await?;
	Ok(parent_settings)
}

#[command]
pub async fn update_image(context: Context, image: Option<String>) {
	let current = DEVICE_CONFIGS.write().await.get_selected_profile(&context.device).ok();
	if Some(context.profile) != current {
		return;
	}

	if let Err(error) = devices::update_image(context, image).await {
		log::warn!("Failed to update device image: {}", error);
	}
}

#[command]
pub async fn trigger_virtual_press(context: Context) -> Result<(), Error> {
	let event = || crate::events::inbound::PayloadEvent {
		payload: crate::events::inbound::devices::PressPayload {
			device: context.device.clone(),
			position: context.position,
		},
	};
	match context.controller.as_str() {
		"Keypad" => {
			crate::events::inbound::devices::key_down(event()).await?;
			tokio::time::sleep(std::time::Duration::from_millis(100)).await;
			crate::events::inbound::devices::key_up(event()).await?;
		}
		"Encoder" => {
			crate::events::inbound::devices::encoder_down(event()).await?;
			tokio::time::sleep(std::time::Duration::from_millis(100)).await;
			crate::events::inbound::devices::encoder_up(event()).await?;
		}
		_ => {}
	}

	Ok(())
}

#[derive(Clone, serde::Serialize)]
struct KeyMovedEvent {
	context: Context,
	pressed: bool,
}

pub async fn key_moved(app: &AppHandle, context: Context, pressed: bool) -> Result<(), anyhow::Error> {
	let window = app.get_webview_window("main").unwrap();
	window.emit("key_moved", KeyMovedEvent { context, pressed })?;
	Ok(())
}
