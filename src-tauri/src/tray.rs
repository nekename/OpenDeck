use crate::shared::{DEVICES, PRODUCT_NAME};
use crate::store::profiles::{DEVICE_STORES, get_device_profiles};

use tauri::{
	AppHandle, Emitter, Manager, Wry,
	menu::{CheckMenuItemBuilder, IconMenuItemBuilder, Menu, MenuBuilder, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder},
};

pub const TRAY_ID: &str = "opendeck";

/// Separates the parts of a profile menu item ID: `profile<SEP><device><SEP><profile>`.
const SEP: char = '\u{1f}';
const PROFILE_PREFIX: &str = "profile";

/// Serialises refreshes so a later refresh always reads state after an earlier one, and the newest state wins.
static REFRESH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct DeviceProfiles {
	id: String,
	name: String,
	profiles: Vec<String>,
	selected: String,
}

async fn collect_device_profiles() -> Vec<DeviceProfiles> {
	let mut devices: Vec<(String, String)> = DEVICES.iter().map(|d| (d.id.clone(), d.name.clone())).collect();
	devices.sort();

	let mut device_stores = DEVICE_STORES.write().await;
	let mut result = vec![];
	for (id, name) in devices {
		let Ok(mut profiles) = get_device_profiles(&id) else { continue };
		profiles.sort();
		profiles.dedup();
		let selected = device_stores.get_selected_profile(&id).unwrap_or_default();
		result.push(DeviceProfiles { id, name, profiles, selected });
	}
	result
}

fn build_menu(app: &AppHandle, devices: &[DeviceProfiles]) -> tauri::Result<Menu<Wry>> {
	let label = IconMenuItemBuilder::with_id("label", PRODUCT_NAME)
		.icon(app.default_window_icon().unwrap().clone())
		.enabled(false)
		.build(app)?;
	let show = MenuItemBuilder::with_id("show", "Show").build(app)?;
	let hide = MenuItemBuilder::with_id("hide", "Hide").build(app)?;
	let restart = MenuItemBuilder::with_id("restart", "Restart").build(app)?;
	let quit = MenuItemBuilder::with_id("quit", "Quit").build(app)?;

	let mut menu = MenuBuilder::new(app).item(&label).separator();

	if !devices.is_empty() {
		for device in devices {
			let title = if devices.len() == 1 { "Profiles".to_owned() } else { format!("Profiles: {}", device.name) };
			let mut submenu = SubmenuBuilder::new(app, title);
			for profile in &device.profiles {
				let item = CheckMenuItemBuilder::with_id(format!("{PROFILE_PREFIX}{SEP}{}{SEP}{profile}", device.id), profile)
					.checked(*profile == device.selected)
					.build(app)?;
				submenu = submenu.item(&item);
			}
			menu = menu.item(&submenu.build()?);
		}
		menu = menu.item(&PredefinedMenuItem::separator(app)?);
	}

	menu.items(&[&show, &hide]).separator().items(&[&restart, &quit]).build()
}

/// Builds the initial tray menu, before any device has registered.
pub fn initial_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
	build_menu(app, &[])
}

/// Rebuilds the tray menu so the profiles submenu reflects current devices, profiles and selection.
/// Runs on a separate task so callers holding profile locks are not blocked.
pub fn refresh() {
	let Some(app) = crate::APP_HANDLE.get() else { return };
	let app = app.clone();
	tauri::async_runtime::spawn(async move {
		let _guard = REFRESH_LOCK.lock().await;
		let devices = collect_device_profiles().await;
		let Some(tray) = app.tray_by_id(TRAY_ID) else { return };
		match build_menu(&app, &devices) {
			Ok(menu) => {
				if let Err(error) = tray.set_menu(Some(menu)) {
					log::error!("Failed to set tray menu: {error}");
				}
			}
			Err(error) => log::error!("Failed to build tray menu: {error}"),
		}
	});
}

/// Handles a click on a profile item. Returns false if the ID is not a profile item.
pub fn handle_menu_event(app: &AppHandle, id: &str) -> bool {
	let mut parts = id.splitn(3, SEP);
	if parts.next() != Some(PROFILE_PREFIX) {
		return false;
	}
	let (Some(device), Some(profile)) = (parts.next(), parts.next()) else { return true };

	// Route through the frontend, like application-based switching, so the UI stays in sync.
	if let Some(window) = app.get_webview_window("main") {
		let _ = window.emit("switch_profile", serde_json::json!({ "device": device, "profile": profile }));
	}
	true
}
