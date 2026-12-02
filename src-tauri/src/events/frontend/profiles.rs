use super::Error;

use crate::shared::{ActionInstance, DEVICES, ProfileEntry, ProfileView};
use crate::store::profile::profile::VisibleSlot;
use crate::store::profiles::acquire_locks_mut;

use crate::events::outbound::{devices, will_appear};
use crate::store::profile::get_profile_entries;
use log::{debug, warn};
use tauri::{AppHandle, Emitter, Manager, command};
use uuid::Uuid;

#[command]
pub fn get_profiles(device: &str) -> Vec<ProfileEntry> {
	get_profile_entries(device)
}

#[command]
pub async fn get_selected_profile(device: String) -> Result<ProfileView, Error> {
	debug!("Getting Active Profile for: {}", device);
	let Some(device_info) = DEVICES.get(&device).map(|d| d.clone()) else {
		return Err(Error::new(format!("device {device} not found")));
	};

	let mut locks = acquire_locks_mut().await;
	let selected = locks.device_configs.get_selected_profile(&device)?;

	let profile = locks.profile_configs.get_profile(&device_info, selected)?;

	let profile_view = ProfileView::from(profile);
	debug!("{:#?}", profile_view);

	Ok(profile_view)
}

#[command]
pub async fn set_selected_profile(device: String, id: Uuid) -> Result<(), Error> {
	debug!("Setting Active Profile for: {} to {}", device, id);

	let Some(device_info) = DEVICES.get(&device).map(|d| d.clone()) else {
		debug!("Device {} not found", device);
		return Err(Error::new(format!("device {device} not found")));
	};

	// Firstly, we should get the full current profile
	let mut locks = acquire_locks_mut().await;
	let current_id = locks.device_configs.get_selected_profile(&device)?;

	if current_id == id {
		// Do nothing here, nothing is changing, and we shouldn't trigger a will_appear on something
		// without first telling it to disappear.
		return Ok(());
	}

	// Get the full current profile, and tell its actions they are going to disappear.
	// This covers the pinned actions too, as they are part of what is currently on screen.
	let current_profile = locks.profile_configs.get_profile(&device_info, current_id)?;
	let previous_actions = current_profile.active_actions().into_iter().cloned().collect::<Vec<_>>();
	let current_page = &current_profile.pages[current_profile.current];
	current_page.save()?;
	current_profile.pinned.save()?;

	set_actions_visible(previous_actions.iter(), false, false).await;

	// Send out a message to clear everything from this screen
	let _ = devices::clear_screen(device.clone()).await?;

	// Next, grab the profile we're about to change to and let its actions appear. This is an
	// initial load for the new profile, so pinned actions appear when they are in scope.
	let new_profile = locks.profile_configs.get_profile(&device_info, id)?;
	let next_actions = new_profile.active_actions().into_iter().cloned().collect::<Vec<_>>();
	set_actions_visible(next_actions.iter(), true, false).await;

	// Finally, commit the profile change
	let _ = locks.device_configs.set_selected_profile(&device, id)?;

	Ok(())
}

#[command]
pub async fn create_profile(device: String, name: String) -> Result<ProfileEntry, Error> {
	let Some(device_info) = DEVICES.get(&device).map(|d| d.clone()) else {
		return Err(Error::new(format!("device {device} not found")));
	};

	let mut locks = acquire_locks_mut().await;
	let entry = locks.profile_configs.create_profile(&device_info, name).await?;

	Ok(entry)
}

#[command]
pub async fn delete_profile(device: String, profile: Uuid) -> Result<(), Error> {
	let Some(device_info) = DEVICES.get(&device).map(|d| d.clone()) else {
		return Err(Error::new(format!("device {device} not found")));
	};

	let mut locks = acquire_locks_mut().await;
	let current_id = locks.device_configs.get_selected_profile(&device)?;

	if profile == current_id {
		return Err(Error::new("Cannot delete active profile".to_string()));
	}

	// Nuke it
	locks.profile_configs.delete_profile(&device_info, profile)?;
	Ok(())
}

#[command]
pub async fn rename_profile(device: String, id: Uuid, name: String) -> Result<(), Error> {
	let Some(device_info) = DEVICES.get(&device).map(|d| d.clone()) else {
		return Err(Error::new(format!("device {device} not found")));
	};

	let mut locks = acquire_locks_mut().await;
	locks.profile_configs.rename_profile(&device_info, id, &name)?;

	Ok(())
}

/// Sends willAppear/willDisappear for one action, logging rather than failing the whole switch.
async fn set_visible(instance: &ActionInstance, visible: bool, clear_on_device: bool) {
	let result = if visible {
		will_appear::will_appear(instance).await
	} else {
		will_appear::will_disappear(instance, clear_on_device).await
	};

	if let Err(error) = result {
		warn!("Failed to update visibility for {}: {error}", instance.action.uuid);
	}
}

/// Sends a visibility event for every action given. Multiaction and toggleaction are containers,
/// so their children receive the event instead of the parent.
pub(crate) async fn set_actions_visible<'a>(instances: impl IntoIterator<Item = &'a ActionInstance>, visible: bool, clear_on_device: bool) {
	let mut notifications = Vec::new();

	for instance in instances {
		if matches!(instance.action.uuid.as_str(), "opendeck.multiaction" | "opendeck.toggleaction") {
			if let Some(children) = &instance.children {
				notifications.extend(children.iter().map(|child| set_visible(child, visible, clear_on_device)));
			}
		} else {
			notifications.push(set_visible(instance, visible, clear_on_device));
		}
	}

	futures::future::join_all(notifications).await;
}

/// Applies a page switch by comparing the two pages slot by slot, so pinned actions that remain
/// in scope are left running rather than being restarted.
async fn transition_slots(old: Vec<VisibleSlot>, new: Vec<VisibleSlot>) {
	// Pages can have different slot counts and controller widths (for example after a device
	// layout change), so compare the controller and position rather than a flat index.
	let length = old.len().max(new.len());
	for index in 0..length {
		let old = old.get(index);
		let new = new.get(index);

		let same_slot = old
			.zip(new)
			.is_some_and(|(old, new)| old.controller == new.controller && old.position == new.position);

		if same_slot {
			let old = old.and_then(|slot| slot.instance.as_ref());
			let new = new.and_then(|slot| slot.instance.as_ref());

			// The same action (normally a pinned action showing through both pages) stays in scope.
			if old.map(|instance| instance.id) == new.map(|instance| instance.id) {
				continue;
			}

			if let Some(instance) = old {
				// Clear the slot if nothing is taking it over; a replacement redraws it anyway.
				set_actions_visible(std::iter::once(instance), false, new.is_none()).await;
			}

			if let Some(instance) = new {
				set_actions_visible(std::iter::once(instance), true, false).await;
			}
		} else {
			// The controller layout changed, so these are unrelated physical slots: clear the
			// old one and show the new one.
			if let Some(instance) = old.and_then(|slot| slot.instance.as_ref()) {
				set_actions_visible(std::iter::once(instance), false, true).await;
			}

			if let Some(instance) = new.and_then(|slot| slot.instance.as_ref()) {
				set_actions_visible(std::iter::once(instance), true, false).await;
			}
		}
	}
}

fn notify_page_changed(device: &str, profile: ProfileView) {
	let Some(app) = crate::APP_HANDLE.get() else { return };
	let Some(window) = app.get_webview_window("main") else { return };
	let _ = window.emit("switch_page", serde_json::json!({ "device": device, "profile": profile }));
}

enum PageTarget {
	Index(usize),
	Step(isize),
}

async fn switch_page_inner(device: &str, target: PageTarget) -> Result<ProfileView, Error> {
	let Some(device_info) = DEVICES.get(device).map(|d| d.clone()) else {
		return Err(Error::new(format!("device {device} not found")));
	};

	let mut locks = acquire_locks_mut().await;
	let selected = locks.device_configs.get_selected_profile(device)?;
	let profile = locks.profile_configs.get_profile_mut(&device_info, selected)?;

	let count = profile.pages.len();
	let target = match target {
		PageTarget::Index(index) => index.min(count - 1),
		PageTarget::Step(delta) => (profile.current as isize + delta).rem_euclid(count as isize) as usize,
	};

	if target == profile.current {
		return Ok(ProfileView::from(&*profile));
	}

	// Snapshot the slots before switching so the diff knows which actions were in scope.
	let old = profile.visible_slots(profile.current);
	profile.set_current_page(target)?;
	let new = profile.visible_slots(profile.current);
	let view = ProfileView::from(&*profile);

	transition_slots(old, new).await;
	Ok(view)
}

#[command]
pub async fn switch_page(device: String, index: usize) -> Result<ProfileView, Error> {
	switch_page_inner(&device, PageTarget::Index(index)).await
}

/// Moves to the next (or previous) page of the current profile, wrapping around.
pub async fn step_page(device: &str, delta: isize) -> Result<(), Error> {
	let view = switch_page_inner(device, PageTarget::Step(delta)).await?;
	notify_page_changed(device, view);
	Ok(())
}

#[command]
pub async fn add_page(device: String) -> Result<ProfileView, Error> {
	let Some(device_info) = DEVICES.get(&device).map(|d| d.clone()) else {
		return Err(Error::new(format!("device {device} not found")));
	};

	let mut locks = acquire_locks_mut().await;
	let selected = locks.device_configs.get_selected_profile(&device)?;
	let profile = locks.profile_configs.get_profile_mut(&device_info, selected)?;

	let old = profile.visible_slots(profile.current);
	let index = profile.add_page();

	// Give the new page the device's layout, otherwise it has no slots to drop actions into.
	let page = &mut profile.pages[index];
	page.keys.resize((device_info.rows * device_info.columns + device_info.touchpoints) as usize, None);
	page.encoders.resize(device_info.encoders as usize, None);
	page.infobars.resize(device_info.infobars as usize, None);
	page.stale = true;

	profile.set_current_page(index)?;
	profile.save()?;

	let new = profile.visible_slots(profile.current);
	let view = ProfileView::from(&*profile);

	transition_slots(old, new).await;

	Ok(view)
}

#[command]
pub async fn remove_page(device: String, index: usize) -> Result<ProfileView, Error> {
	let Some(device_info) = DEVICES.get(&device).map(|d| d.clone()) else {
		return Err(Error::new(format!("device {device} not found")));
	};

	let mut locks = acquire_locks_mut().await;
	let selected = locks.device_configs.get_selected_profile(&device)?;
	let profile = locks.profile_configs.get_profile_mut(&device_info, selected)?;

	if profile.pages.len() <= 1 {
		return Err(Error::new("A profile must have at least one page".to_owned()));
	}
	if index >= profile.pages.len() {
		return Err(Error::new("Page index out of bounds".to_owned()));
	}

	let old = profile.visible_slots(profile.current);
	profile.remove_page(index)?;

	let new = profile.visible_slots(profile.current);
	let view = ProfileView::from(&*profile);

	transition_slots(old, new).await;

	Ok(view)
}

pub async fn rerender_images(app: &AppHandle) -> Result<(), anyhow::Error> {
	let window = app.get_webview_window("main").unwrap();
	window.emit("rerender_images", ())?;
	Ok(())
}
