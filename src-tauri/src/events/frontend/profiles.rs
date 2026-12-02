use super::Error;

use crate::shared::{ActionInstance, DEVICES, ProfileEntry, ProfileView};
use crate::store::profile::page::Page;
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

	// Get the full current profile, and tell its actions they are going to disappear
	let current_profile = locks.profile_configs.get_profile(&device_info, current_id)?;
	let current_page = &current_profile.pages[current_profile.current];
	current_page.save()?;

	set_page_visible(current_page, false).await;

	// Send out a message to clear everything from this screen
	let _ = devices::clear_screen(device.clone()).await?;

	// Next, grab the profile we're about to change to and let its actions appear
	let new_profile = locks.profile_configs.get_profile(&device_info, id)?;
	set_page_visible(&new_profile.pages[new_profile.current], true).await;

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
async fn set_visible(instance: &ActionInstance, visible: bool) {
	let result = if visible {
		will_appear::will_appear(instance).await
	} else {
		will_appear::will_disappear(instance, false).await
	};

	if let Err(error) = result {
		warn!("Failed to update visibility for {}: {error}", instance.action.uuid);
	}
}

/// Notifies every action on a page, including multiaction children, all at once.
pub(crate) async fn set_page_visible(page: &Page, visible: bool) {
	let mut notifications = Vec::new();

	for instance in page.actions() {
		if matches!(instance.action.uuid.as_str(), "opendeck.multiaction" | "opendeck.toggleaction") {
			if let Some(children) = &instance.children {
				notifications.extend(children.iter().map(|child| set_visible(child, visible)));
			}
		} else {
			notifications.push(set_visible(instance, visible));
		}
	}

	futures::future::join_all(notifications).await;
}

/// Clears the device and draws the given page.
async fn show_page(device: &str, page: &Page) -> Result<(), Error> {
	devices::clear_screen(device.to_owned()).await?;
	set_page_visible(page, true).await;
	Ok(())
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

	set_page_visible(profile.get_current_page(), false).await;
	profile.set_current_page(target)?;
	let view = ProfileView::from(&*profile);

	show_page(device, profile.get_current_page()).await?;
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

	set_page_visible(profile.get_current_page(), false).await;

	let index = profile.add_page();

	// Give the new page the device's layout, otherwise it has no slots to drop actions into.
	let page = &mut profile.pages[index];
	page.keys.resize((device_info.rows * device_info.columns + device_info.touchpoints) as usize, None);
	page.encoders.resize(device_info.encoders as usize, None);
	page.infobars.resize(device_info.infobars as usize, None);
	page.stale = true;

	profile.current = index;
	profile.save()?;

	let view = ProfileView::from(&*profile);
	show_page(&device, profile.get_current_page()).await?;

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

	set_page_visible(profile.get_current_page(), false).await;
	profile.remove_page(index)?;

	let view = ProfileView::from(&*profile);
	show_page(&device, profile.get_current_page()).await?;

	Ok(view)
}

pub async fn rerender_images(app: &AppHandle) -> Result<(), anyhow::Error> {
	let window = app.get_webview_window("main").unwrap();
	window.emit("rerender_images", ())?;
	Ok(())
}
