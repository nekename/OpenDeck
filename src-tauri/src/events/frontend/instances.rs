use super::Error;

use crate::shared::{Action, ActionContext, ActionInstance, ActionState, Context, DEVICES, config_dir};
use crate::store::profiles::{DEVICE_CONFIGS, LocksMut, acquire_locks_mut, get_instance_cloned, save_active_page};

use crate::events::frontend::profiles::set_actions_visible;
use crate::events::outbound::devices;
use std::path::{Path, PathBuf};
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
	let device = DEVICES
		.get(&context.device)
		.map(|d| d.clone())
		.ok_or_else(|| Error::new(format!("device {} not found", context.device)))?;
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

fn instance_images_dir_at(root: &Path, context: &ActionContext) -> PathBuf {
	root.join(&context.device)
		.join(&context.profile.to_string())
		.join(format!("{}.{}.{}{}", context.controller, context.position, context.index, if context.pinned { ".p" } else { "" }))
}

fn instance_images_dir(context: &ActionContext) -> PathBuf {
	instance_images_dir_at(&config_dir().join("images"), context)
}

/// The image directories belonging to an instance: its own, plus one per multiaction child.
/// Child contexts keep their original index when a sibling is removed, so use that index rather
/// than the child's position in the list.
fn image_dirs_at(instance: &ActionInstance, from: &ActionContext, to: &ActionContext, root: &Path) -> Vec<(PathBuf, PathBuf)> {
	let mut pairs = vec![(instance_images_dir_at(root, from), instance_images_dir_at(root, to))];

	if let Some(children) = &instance.children {
		for child in children {
			let mut from = from.clone();
			from.index = child.context.index;
			let mut to = to.clone();
			to.index = child.context.index;
			pairs.push((instance_images_dir_at(root, &from), instance_images_dir_at(root, &to)));
		}
	}

	pairs
}

fn image_dirs(instance: &ActionInstance, from: &ActionContext, to: &ActionContext) -> Vec<(PathBuf, PathBuf)> {
	image_dirs_at(instance, from, to, &config_dir().join("images"))
}

fn rewrite_image_paths(instance: &mut ActionInstance, from: &Path, to: &Path) {
	for state in &mut instance.states {
		let path = Path::new(&state.image);
		if path.starts_with(from) {
			state.image = to.join(path.strip_prefix(from).unwrap()).to_string_lossy().into_owned();
		}

		if let Some(image_override) = state.image_override.as_mut() {
			let path = Path::new(image_override);
			if path.starts_with(from) {
				*image_override = to.join(path.strip_prefix(from).unwrap()).to_string_lossy().into_owned();
			}
		}
	}
}

fn rewrite_all_image_paths_at(instance: &mut ActionInstance, from: &ActionContext, to: &ActionContext, root: &Path) {
	rewrite_image_paths(instance, &instance_images_dir_at(root, from), &instance_images_dir_at(root, to));

	if let Some(children) = &mut instance.children {
		for child in children {
			let mut from = from.clone();
			from.index = child.context.index;
			let mut to = to.clone();
			to.index = child.context.index;
			rewrite_image_paths(child, &instance_images_dir_at(root, &from), &instance_images_dir_at(root, &to));
		}
	}
}

fn rewrite_all_image_paths(instance: &mut ActionInstance, from: &ActionContext, to: &ActionContext) {
	rewrite_all_image_paths_at(instance, from, to, &config_dir().join("images"));
}

/// Copies an instance's images (and its children's images) to their new slot, then repoints
/// the saved paths at the copies.
async fn copy_images(instance: &mut ActionInstance, from: &ActionContext, to: &ActionContext) {
	let pairs = image_dirs(instance, from, to);

	for (old, new) in &pairs {
		let _ = tokio::fs::create_dir_all(new).await;
		if let Ok(files) = old.read_dir() {
			for file in files.flatten() {
				let _ = tokio::fs::copy(file.path(), new.join(file.file_name())).await;
			}
		}
	}

	rewrite_all_image_paths(instance, from, to);
}

/// Swaps two instances' images. Each side's files are parked while the other side moves into
/// their place, so neither overwrites images that are still needed.
async fn swap_images(a: &mut ActionInstance, a_from: &ActionContext, a_to: &ActionContext, b: &mut ActionInstance, b_from: &ActionContext, b_to: &ActionContext) {
	let temp = config_dir().join("images").join(format!("swap-{}", Uuid::new_v4()));
	let a_pairs = image_dirs(a, a_from, a_to);
	let b_pairs = image_dirs(b, b_from, b_to);

	let _ = tokio::fs::create_dir_all(&temp).await;

	for (index, (from, _)) in a_pairs.iter().enumerate() {
		let _ = tokio::fs::rename(from, temp.join(format!("a-{index}"))).await;
	}
	for (from, to) in &b_pairs {
		if let Some(parent) = to.parent() {
			let _ = tokio::fs::create_dir_all(parent).await;
		}
		let _ = tokio::fs::rename(from, to).await;
	}
	for (index, (_, to)) in a_pairs.iter().enumerate() {
		if let Some(parent) = to.parent() {
			let _ = tokio::fs::create_dir_all(parent).await;
		}
		let _ = tokio::fs::rename(temp.join(format!("a-{index}")), to).await;
	}

	let _ = remove_dir_all(&temp).await;

	rewrite_all_image_paths(a, a_from, a_to);
	rewrite_all_image_paths(b, b_from, b_to);
}

fn retarget(instance: &mut ActionInstance, context: &Context) {
	instance.context = ActionContext::from_context(context.clone(), 0);

	if let Some(children) = &mut instance.children {
		for (index, child) in children.iter_mut().enumerate() {
			child.context = ActionContext::from_context(context.clone(), index as u16 + 1);
		}
	}
}

/// Moves an action between the page and pinned layers. Pinning keeps the physical slot; unpinning
/// prefers the old slot and otherwise relocates to an empty slot so the page action is preserved.
async fn move_between_layers(source: Context, mut destination: Context, retain: bool, swap: bool) -> Result<Option<ActionInstance>, Error> {
	if retain || swap {
		return Ok(None);
	}

	if source.device != destination.device || source.profile != destination.profile || source.controller != destination.controller || source.pinned == destination.pinned {
		return Ok(None);
	}

	if !source.pinned && source.position != destination.position {
		return Ok(None);
	}

	let mut locks = acquire_locks_mut().await;
	let device = DEVICES
		.get(&source.device)
		.map(|d| d.clone())
		.ok_or_else(|| Error::new(format!("device {} not found", source.device)))?;
	let profile = locks.profile_configs.get_profile_mut(&device, source.profile)?;

	let Some(source_slot) = profile.page_slot(source.pinned, &source.controller, source.position as usize) else {
		return Err(Error::new("That action is no longer in this slot".to_owned()));
	};
	let Some(moving) = source_slot.as_ref().cloned() else {
		return Err(Error::new("That action is no longer in this slot".to_owned()));
	};

	if !source.pinned {
		let Some(destination_slot) = profile.page_slot(true, &destination.controller, destination.position as usize) else {
			return Err(Error::new("The pinned layer does not have that slot".to_owned()));
		};
		if destination_slot.is_some() {
			return Err(Error::new("The pinned layer already has an action in that slot".to_owned()));
		}
	} else {
		let position = profile
			.empty_page_slot(&destination.controller, source.position as usize)
			.ok_or_else(|| Error::new(format!("No empty {} slot on the current page", destination.controller)))?;
		destination.position = position as u8;
	}

	// Relocating unpin can put the page action over a different pinned action. That pinned
	// action must leave scope, just as it would when a page action is dropped onto its slot.
	let pinned_at_destination = if destination.pinned || destination.position == source.position {
		None
	} else {
		profile.page_slot(true, &destination.controller, destination.position as usize).and_then(|slot| slot.as_ref()).cloned()
	};

	let source_context = ActionContext::from_context(source.clone(), 0);
	let destination_context = ActionContext::from_context(destination.clone(), 0);
	let old_source = moving.clone();
	let mut moving = moving;

	copy_images(&mut moving, &source_context, &destination_context).await;
	retarget(&mut moving, &destination);

	if let Some(slot) = profile.page_slot_mut(destination.pinned, &destination.controller, destination.position as usize) {
		*slot = Some(moving.clone());
	}
	if let Some(slot) = profile.page_slot_mut(source.pinned, &source.controller, source.position as usize) {
		*slot = None;
	}

	save_active_page(&source.device, &mut locks).await?;
	drop(locks);

	for (old, _) in image_dirs(&moving, &source_context, &destination_context) {
		let _ = remove_dir_all(old).await;
	}

	// The action usually stays in the same physical slot and only its plugin context
	// changes; an unpin can relocate to a different slot. Either way, a pinned action under
	// the new page action has to leave scope.
	set_actions_visible(std::iter::once(&old_source), false, false).await;
	if let Some(pinned) = pinned_at_destination {
		set_actions_visible(std::iter::once(&pinned), false, false).await;
	}
	set_actions_visible(std::iter::once(&moving), true, false).await;

	Ok(Some(moving))
}

#[command]
pub async fn move_instance(source: Context, destination: Context, retain: bool, swap: bool) -> Result<Option<ActionInstance>, Error> {
	if source.pinned != destination.pinned {
		return move_between_layers(source, destination, retain, swap).await;
	}

	if source.controller != destination.controller || source.device != destination.device || source.profile != destination.profile {
		return Ok(None);
	}

	if source.position == destination.position {
		return Ok(None);
	}

	let mut locks = acquire_locks_mut().await;
	let device = DEVICES
		.get(&source.device)
		.map(|d| d.clone())
		.ok_or_else(|| Error::new(format!("device {} not found", source.device)))?;
	let profile = locks.profile_configs.get_profile_mut(&device, source.profile)?;

	let Some(moving) = profile.page_slot(source.pinned, &source.controller, source.position as usize).and_then(|slot| slot.clone()) else {
		return Ok(None);
	};

	let existing = profile
		.page_slot(destination.pinned, &destination.controller, destination.position as usize)
		.and_then(|slot| slot.clone());

	if existing.is_some() && !swap {
		return Ok(None);
	}

	// A page action dropped onto a pinned slot covers the pinned action underneath it.
	let pinned_at_destination = if destination.pinned {
		None
	} else {
		profile.page_slot(true, &destination.controller, destination.position as usize).and_then(|slot| slot.as_ref()).cloned()
	};

	// Emptying a page slot lets the pinned action underneath it show again.
	let pinned_at_source = if source.pinned || retain {
		None
	} else {
		profile.page_slot(true, &source.controller, source.position as usize).and_then(|slot| slot.as_ref()).cloned()
	};

	let source_context = ActionContext::from_context(source.clone(), 0);
	let destination_context = ActionContext::from_context(destination.clone(), 0);

	// Physical slots are always visible; a pinned slot is only in scope when the page leaves
	// it empty. This matters when editing pinned actions while a page still covers them.
	let source_visible = !source.pinned || profile.page_slot(false, &source.controller, source.position as usize).is_none_or(|slot| slot.is_none());
	let destination_visible = !destination.pinned || profile.page_slot(false, &destination.controller, destination.position as usize).is_none_or(|slot| slot.is_none());

	if let Some(mut target) = existing {
		// Swap the two actions: each keeps its own images and state, but takes the other's slot.
		let old_source = moving.clone();
		let old_target = target.clone();
		let mut moving = moving;

		swap_images(&mut moving, &source_context, &destination_context, &mut target, &destination_context, &source_context).await;
		retarget(&mut moving, &destination);
		retarget(&mut target, &source);

		if let Some(slot) = profile.page_slot_mut(destination.pinned, &destination.controller, destination.position as usize) {
			*slot = Some(moving.clone());
		}
		if let Some(slot) = profile.page_slot_mut(source.pinned, &source.controller, source.position as usize) {
			*slot = Some(target.clone());
		}

		save_active_page(&source.device, &mut locks).await?;
		drop(locks);

		if source_visible {
			set_actions_visible(std::iter::once(&old_source), false, false).await;
		}
		if destination_visible {
			set_actions_visible(std::iter::once(&old_target), false, false).await;
		}
		if destination_visible {
			set_actions_visible(std::iter::once(&moving), true, false).await;
		}
		if source_visible {
			set_actions_visible(std::iter::once(&target), true, false).await;
		}

		return Ok(Some(moving));
	}

	let old_source = moving.clone();
	let mut moving = moving;
	copy_images(&mut moving, &source_context, &destination_context).await;
	retarget(&mut moving, &destination);

	if let Some(slot) = profile.page_slot_mut(destination.pinned, &destination.controller, destination.position as usize) {
		*slot = Some(moving.clone());
	}
	if !retain && let Some(slot) = profile.page_slot_mut(source.pinned, &source.controller, source.position as usize) {
		*slot = None;
	}

	save_active_page(&source.device, &mut locks).await?;
	drop(locks);

	// Clear anything the source slot was showing, then move the action's files over.
	if !retain && source_visible {
		set_actions_visible(std::iter::once(&old_source), false, true).await;
	}

	if !retain {
		for (old, _) in image_dirs(&moving, &source_context, &destination_context) {
			let _ = remove_dir_all(old).await;
		}
	}

	if let Some(old) = pinned_at_destination {
		set_actions_visible(std::iter::once(&old), false, false).await;
	}

	if !retain && let Some(pinned) = pinned_at_source {
		set_actions_visible(std::iter::once(&pinned), true, false).await;
	}

	if destination_visible {
		set_actions_visible(std::iter::once(&moving), true, false).await;
	}

	Ok(Some(moving))
}

/// A child removal only clears the physical key when it was the last child. Otherwise the
/// remaining siblings still need the key to stay drawn.
fn child_removal_clears_device(clear_on_device: bool, child_count: usize) -> bool {
	clear_on_device && child_count == 1
}

#[command]
pub async fn remove_instance(context: ActionContext, pinned: bool) -> Result<(), Error> {
	let mut locks = acquire_locks_mut().await;
	let device = DEVICES
		.get(&context.device)
		.map(|d| d.clone())
		.ok_or_else(|| Error::new(format!("device {} not found", context.device)))?;
	let profile = locks.profile_configs.get_profile_mut(&device, context.profile)?;

	let holds = |instance: &ActionInstance| instance.context == context || instance.children.as_ref().is_some_and(|children| children.iter().any(|child| child.context == context));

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

	// Removing a hidden pinned action must not clear the page action that covers its
	// physical slot. Only clear the device when the removed action's layer is visible.
	let clear_on_device = if layer_pinned {
		profile.page_slot(false, &context.controller, context.position as usize).is_none_or(|slot| slot.is_none())
	} else {
		true
	};

	let Some(slot) = profile.page_slot_mut(layer_pinned, &context.controller, context.position as usize) else {
		return Ok(());
	};
	let Some(instance) = slot else {
		return Ok(());
	};

	if instance.context == context {
		let _ = crate::events::outbound::will_appear::will_disappear(instance, clear_on_device).await;
		if let Some(children) = &instance.children {
			for child in children {
				let _ = crate::events::outbound::will_appear::will_disappear(child, clear_on_device).await;
				let _ = remove_dir_all(instance_images_dir(&child.context)).await;
			}
		}
		let _ = remove_dir_all(instance_images_dir(&instance.context)).await;
		*slot = None;
	} else {
		let Some(children) = instance.children.as_mut() else { return Ok(()) };
		for (index, child) in children.iter().enumerate() {
			if child.context == context {
				// The parent still occupies this physical slot while siblings remain, so removing
				// one child must not clear the slot image. The last child has nothing left to
				// redraw the key with.
				let _ = crate::events::outbound::will_appear::will_disappear(child, child_removal_clears_device(clear_on_device, children.len())).await;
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
	let revealed = if !layer_pinned && profile.page_slot(false, &context.controller, context.position as usize).is_none_or(|slot| slot.is_none()) {
		profile.page_slot(true, &context.controller, context.position as usize).and_then(|slot| slot.as_ref()).cloned()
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
	let device = DEVICES
		.get(&context.device)
		.map(|d| d.clone())
		.ok_or_else(|| Error::new(format!("device {} not found", context.device)))?;
	let profile = locks.profile_configs.get_profile_mut(&device, context.profile)?;

	let Some(slot) = profile.page_slot_mut(pinned, &context.controller, context.position as usize) else {
		return Ok(());
	};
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
	let device = DEVICES
		.get(&parent_context.device)
		.map(|d| d.clone())
		.ok_or_else(|| Error::new(format!("device {} not found", parent_context.device)))?;
	let profile = locks.profile_configs.get_profile_mut(&device, parent_context.profile)?;

	let Some(parent) = profile.page_slot_mut(pinned, &parent_context.controller, parent_context.position as usize) else {
		return Ok(serde_json::Value::Null);
	};
	let Some(parent) = parent else {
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

#[cfg(test)]
mod tests {
	use super::*;
	use crate::shared::{Action, ActionState};

	fn test_action() -> Action {
		Action {
			name: "Test action".to_owned(),
			uuid: "test.action".to_owned(),
			plugin: String::new(),
			tooltip: String::new(),
			icon: String::new(),
			disable_automatic_states: false,
			visible_in_action_list: true,
			supported_in_multi_actions: true,
			property_inspector: String::new(),
			controllers: vec!["Keypad".to_owned()],
			encoder: None,
			states: vec![ActionState::default()],
		}
	}

	fn test_instance(context: ActionContext, image: String) -> ActionInstance {
		ActionInstance {
			id: Uuid::new_v4(),
			action: test_action(),
			context,
			states: vec![ActionState { image, ..Default::default() }],
			current_state: 0,
			settings: serde_json::json!({}),
			children: None,
		}
	}

	fn test_context(profile: Uuid, pinned: bool, position: u8, index: u16) -> ActionContext {
		ActionContext {
			device: "test-device".to_owned(),
			profile,
			controller: "Keypad".to_owned(),
			position,
			index,
			pinned,
		}
	}

	#[test]
	fn image_dirs_follow_child_context_indexes() {
		let profile = Uuid::new_v4();
		let from = test_context(profile, false, 0, 0);
		let to = test_context(profile, true, 0, 0);
		let child_one = test_instance(test_context(profile, false, 0, 1), String::new());
		let child_three = test_instance(test_context(profile, false, 0, 3), String::new());
		let parent = ActionInstance {
			children: Some(vec![child_one, child_three]),
			..test_instance(from.clone(), String::new())
		};

		let root = PathBuf::from("test-images");
		let pairs = image_dirs_at(&parent, &from, &to, &root);
		let source_names: Vec<_> = pairs.iter().map(|(source, _)| source.file_name().unwrap().to_string_lossy().into_owned()).collect();
		let destination_names: Vec<_> = pairs.iter().map(|(_, destination)| destination.file_name().unwrap().to_string_lossy().into_owned()).collect();

		assert_eq!(source_names, ["Keypad.0.0", "Keypad.0.1", "Keypad.0.3"]);
		assert_eq!(destination_names, ["Keypad.0.0.p", "Keypad.0.1.p", "Keypad.0.3.p"]);
	}

	#[test]
	fn image_paths_follow_child_context_indexes_after_a_child_is_removed() {
		let profile = Uuid::new_v4();
		let from = test_context(profile, false, 0, 0);
		let to = test_context(profile, true, 0, 0);
		let child_one = test_context(profile, false, 0, 1);
		let child_three = test_context(profile, false, 0, 3);

		let root = PathBuf::from("test-images");
		let child_one_image = instance_images_dir_at(&root, &child_one).join("one.png");
		let child_three_image = instance_images_dir_at(&root, &child_three).join("three.png");
		let mut parent = ActionInstance {
			children: Some(vec![
				test_instance(child_one.clone(), child_one_image.to_string_lossy().into_owned()),
				test_instance(child_three.clone(), child_three_image.to_string_lossy().into_owned()),
			]),
			..test_instance(from.clone(), instance_images_dir_at(&root, &from).join("parent.png").to_string_lossy().into_owned())
		};

		rewrite_all_image_paths_at(&mut parent, &from, &to, &root);

		let children = parent.children.as_ref().unwrap();
		assert_eq!(
			PathBuf::from(&children[0].states[0].image),
			instance_images_dir_at(&root, &test_context(profile, true, 0, 1)).join("one.png")
		);
		assert_eq!(
			PathBuf::from(&children[1].states[0].image),
			instance_images_dir_at(&root, &test_context(profile, true, 0, 3)).join("three.png")
		);
	}

	#[test]
	fn removing_a_child_clears_only_when_it_is_the_last_one() {
		assert!(child_removal_clears_device(true, 1));
		assert!(!child_removal_clears_device(true, 2));
		assert!(!child_removal_clears_device(false, 1));
	}
}
