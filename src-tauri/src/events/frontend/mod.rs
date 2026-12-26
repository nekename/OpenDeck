pub mod instances;
pub mod plugins;
pub mod profiles;
pub mod property_inspector;
pub mod settings;

use crate::shared::{CATEGORIES, Category, DEVICES, DeviceInfo};

use std::collections::HashMap;

use font_loader::system_fonts;
use tauri::{Emitter, Manager, command};

#[derive(Debug, serde_with::SerializeDisplay, serde::Deserialize)]
pub struct Error {
	pub description: String,
}

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{}", self.description)
	}
}
impl std::error::Error for Error {}

impl Error {
	fn new(description: String) -> Self {
		log::error!("{}", description);
		Self { description }
	}
}

impl From<serde_json::Error> for Error {
	fn from(error: serde_json::Error) -> Self {
		Self::new(error.to_string())
	}
}

impl From<std::io::Error> for Error {
	fn from(error: std::io::Error) -> Self {
		Self::new(error.to_string())
	}
}

impl From<anyhow::Error> for Error {
	fn from(error: anyhow::Error) -> Self {
		Self::new(error.to_string())
	}
}

#[command]
pub async fn restart(app: tauri::AppHandle) {
	crate::shared::restart(&app);
}

#[command]
pub async fn get_devices() -> dashmap::DashMap<String, DeviceInfo> {
	DEVICES.clone()
}

/// Read an image file and return it as a data URL, as the frontend only receives the path of a file dropped on Linux.
#[command]
pub async fn read_image_file(path: String) -> Result<String, Error> {
	use base64::Engine;

	let file_path = std::path::Path::new(&path);
	let mime = match file_path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase().as_str() {
		"png" => "image/png",
		"jpg" | "jpeg" | "jpe" => "image/jpeg",
		"webp" => "image/webp",
		"gif" => "image/gif",
		"bmp" => "image/bmp",
		"svg" => "image/svg+xml",
		"ico" => "image/x-icon",
		"avif" => "image/avif",
		"tif" | "tiff" => "image/tiff",
		_ => return Err(Error::new("not an image file".to_owned())),
	};

	let bytes = tokio::fs::read(file_path).await?;
	if bytes.len() > 20 * 1024 * 1024 {
		return Err(Error::new("file too large".to_owned()));
	}

	let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
	Ok(format!("data:{mime};base64,{encoded}"))
}

pub async fn update_devices() {
	let app = crate::APP_HANDLE.get().unwrap();
	let _ = app.get_webview_window("main").unwrap().emit("devices", DEVICES.clone());
	crate::tray::refresh();
}

#[command]
pub async fn get_port_base() -> u16 {
	*crate::plugins::PORT_BASE
}

#[command]
pub async fn get_categories() -> HashMap<String, Category> {
	CATEGORIES.read().await.clone()
}

#[command]
pub async fn get_localisations(locale: &str) -> Result<HashMap<String, serde_json::Value>, Error> {
	let mut localisations: HashMap<String, serde_json::Value> = HashMap::new();

	let mut entries = match tokio::fs::read_dir(&crate::shared::config_dir().join("plugins")).await {
		Ok(entries) => entries,
		Err(error) => return Err(anyhow::Error::from(error).into()),
	};

	while let Ok(Some(entry)) = entries.next_entry().await {
		if let Ok(Some(path)) = crate::plugins::resolve_plugin_entry(&entry.path()) {
			let Ok(locale) = tokio::fs::read(path.join(format!("{locale}.json"))).await else { continue };
			let Ok(locale): Result<serde_json::Value, _> = serde_json::from_slice(&locale) else {
				continue;
			};
			localisations.insert(path.file_name().unwrap().to_str().unwrap().to_owned(), locale);
		}
	}

	Ok(localisations)
}

#[command]
pub async fn get_applications() -> Vec<String> {
	crate::application_watcher::APPLICATIONS.read().await.clone()
}

#[command]
pub fn set_application_manager_open(open: bool) {
	crate::application_watcher::APPLICATION_MANAGER_OPEN.store(open, std::sync::atomic::Ordering::Relaxed);
}

#[command]
pub async fn get_application_profiles() -> crate::application_watcher::ApplicationProfiles {
	crate::application_watcher::APPLICATION_PROFILES.read().await.value.clone()
}

#[command]
pub async fn set_application_profiles(value: crate::application_watcher::ApplicationProfiles) -> Result<(), Error> {
	let mut store = crate::application_watcher::APPLICATION_PROFILES.write().await;
	store.value = value;
	Ok(store.save()?)
}

#[command]
pub fn get_fonts() -> Vec<String> {
	system_fonts::query_all()
}
