use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, image::Image};

/// Whether the taskbar or panel is dark, which decides the automatic monochrome tray icon.
static DARK_PANEL: AtomicBool = AtomicBool::new(true);

/// Returns the tray icon for the given style and whether it should be treated as a template image on macOS.
pub fn icon(app: &AppHandle, style: &str) -> (Image<'static>, bool) {
	let style = match style {
		"auto" if DARK_PANEL.load(Ordering::Relaxed) => "light",
		"auto" => "dark",
		style => style,
	};

	match style {
		"light" => (tauri::include_image!("icons/tray-light.png"), true),
		"dark" => (tauri::include_image!("icons/tray-dark.png"), true),
		_ => (app.default_window_icon().unwrap().clone().to_owned(), false),
	}
}

pub fn set_icon(app: &AppHandle, style: &str) -> Result<(), tauri::Error> {
	let Some(tray) = app.tray_by_id("opendeck") else { return Ok(()) };
	let (icon, template) = icon(app, style);
	tray.set_icon(Some(icon))?;
	tray.set_icon_as_template(template)
}

/// Records whether the taskbar or panel is dark, updating the tray icon if it changed and the automatic style is selected.
#[cfg(any(target_os = "linux", windows))]
async fn update_dark_panel(dark: bool) {
	if DARK_PANEL.swap(dark, Ordering::Relaxed) != dark
		&& crate::store::SETTINGS_MUT.lock().await.value.trayicon == "auto"
		&& let Err(error) = set_icon(crate::APP_HANDLE.get().unwrap(), "auto")
	{
		log::error!("Failed to update tray icon: {error}");
	}
}

/// Converts a colour scheme reported by the XDG desktop portal into whether the panel is dark.
/// The deprecated `Read` method wraps the value in an additional variant.
#[cfg(target_os = "linux")]
fn is_dark_scheme(value: &zbus::zvariant::Value) -> Option<bool> {
	match value {
		zbus::zvariant::Value::Value(inner) => is_dark_scheme(inner),
		// 0 is no preference, 1 is prefer dark and 2 is prefer light
		zbus::zvariant::Value::U32(scheme) => Some(*scheme == 1),
		_ => None,
	}
}

#[cfg(target_os = "linux")]
async fn read_dark_scheme(proxy: &zbus::Proxy<'_>) -> Option<bool> {
	// `ReadOne` requires version 2 of the settings portal, so fall back to `Read` on older versions
	for method in ["ReadOne", "Read"] {
		let reply: zbus::Result<zbus::zvariant::OwnedValue> = proxy.call(method, &("org.freedesktop.appearance", "color-scheme")).await;
		if let Ok(value) = reply {
			return is_dark_scheme(&value);
		}
	}
	None
}

/// Follows the colour scheme reported by the XDG desktop portal, assuming that the panel follows it.
#[cfg(target_os = "linux")]
async fn watch_portal() -> zbus::Result<()> {
	use futures::StreamExt;

	// GNOME Shell's top bar is dark regardless of the colour scheme
	if std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.split(':').any(|desktop| desktop == "GNOME")) {
		update_dark_panel(true).await;
		return Ok(());
	}

	let connection = zbus::Connection::session().await?;
	let proxy = zbus::Proxy::new(&connection, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings").await?;
	// Subscribe before the initial read so that no change in between is missed
	let mut changes = proxy.receive_signal("SettingChanged").await?;
	if let Some(dark) = read_dark_scheme(&proxy).await {
		update_dark_panel(dark).await;
	}

	while let Some(message) = changes.next().await {
		let Ok((namespace, key, value)) = message.body().deserialize::<(String, String, zbus::zvariant::OwnedValue)>() else {
			continue;
		};
		if namespace == "org.freedesktop.appearance"
			&& key == "color-scheme"
			&& let Some(dark) = is_dark_scheme(&value)
		{
			update_dark_panel(dark).await;
		}
	}
	Ok(())
}

#[cfg(windows)]
fn panel_is_dark() -> Option<bool> {
	use winreg::{RegKey, enums::HKEY_CURRENT_USER};
	let personalize = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
	// The value is absent on versions of Windows without a light taskbar
	Some(personalize.and_then(|key| key.get_value::<u32, _>("SystemUsesLightTheme")).map_or(true, |value| value == 0))
}

/// Watches the taskbar or panel theme, updating the tray icon if the automatic style is selected.
/// On Linux, the XDG desktop portal notifies of colour scheme changes; on Windows, the registry is polled.
/// On macOS, monochrome icons are template images that the system recolours, so no detection is needed.
pub fn init_panel_watcher() {
	#[cfg(target_os = "linux")]
	tokio::spawn(async {
		if let Err(error) = watch_portal().await {
			log::warn!("Failed to watch the colour scheme to detect the panel theme: {error}");
		}
	});

	#[cfg(windows)]
	tokio::spawn(async {
		loop {
			if let Some(dark) = panel_is_dark() {
				update_dark_panel(dark).await;
			}
			tokio::time::sleep(std::time::Duration::from_secs(2)).await;
		}
	});
}
