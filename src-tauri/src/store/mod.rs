pub mod profiles;
mod simplified_profile;

use crate::shared::is_flatpak;

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

pub trait FromAndIntoDiskValue
where
	Self: Sized,
{
	#[allow(clippy::wrong_self_convention)]
	fn into_value(&self) -> Result<serde_json::Value, serde_json::Error>;
	fn from_value(_: serde_json::Value, _: &Path) -> Result<Self, serde_json::Error>;
}

pub trait NotProfile {}

impl<T> FromAndIntoDiskValue for T
where
	T: Serialize + for<'a> Deserialize<'a> + NotProfile,
{
	fn into_value(&self) -> Result<serde_json::Value, serde_json::Error> {
		serde_json::to_value(self)
	}
	fn from_value(value: serde_json::Value, _: &Path) -> Result<T, serde_json::Error> {
		serde_json::from_value(value)
	}
}

/// Allows for easy persistence of values using JSON files
pub struct Store<T>
where
	T: FromAndIntoDiskValue,
{
	pub value: T,
	path: PathBuf,
}

impl<T> Store<T>
where
	T: FromAndIntoDiskValue,
{
	/// Validate that a file contains valid data for type T
	fn validate_file_contents(path: &Path) -> Result<T, anyhow::Error> {
		let file_contents = fs::read(path)?;
		let value: T = T::from_value(serde_json::from_slice(&file_contents)?, path)?;
		Ok(value)
	}

	/// Create a new Store given an ID and storage directory
	pub fn new(id: &str, config_dir: &Path, default: T) -> Result<Self, anyhow::Error> {
		if !Path::new(id).components().all(|component| matches!(component, Component::Normal(_))) {
			anyhow::bail!("invalid store ID");
		}

		let path = config_dir.join(format!("{}.json", id));
		let temp_path = path.with_extension("json.temp");
		let backup_path = path.with_extension("json.bak");

		if let Ok(value) = Self::validate_file_contents(&path) {
			let _ = fs::remove_file(&temp_path);
			let _ = fs::remove_file(&backup_path);
			Ok(Self { path, value })
		} else if let Ok(value) = Self::validate_file_contents(&temp_path) {
			fs::rename(&temp_path, &path)?;
			Ok(Self { path, value })
		} else if let Ok(value) = Self::validate_file_contents(&backup_path) {
			fs::rename(&backup_path, &path)?;
			Ok(Self { path, value })
		} else {
			Ok(Self { path, value: default })
		}
	}

	/// Create a new Store given an ID and storage directory, without removing the temporary and backup files that may be in use by another instance of Store
	pub fn new_concurrent(id: &str, config_dir: &Path, default: T) -> Self {
		let path = config_dir.join(format!("{}.json", id));
		let temp_path = path.with_extension("json.temp");
		let backup_path = path.with_extension("json.bak");

		if let Ok(value) = Self::validate_file_contents(&path) {
			Self { path, value }
		} else if let Ok(value) = Self::validate_file_contents(&temp_path) {
			Self { path, value }
		} else if let Ok(value) = Self::validate_file_contents(&backup_path) {
			Self { path, value }
		} else {
			Self { path, value: default }
		}
	}

	/// Save the relevant Store as a file
	pub fn save(&self) -> Result<(), anyhow::Error> {
		let target_path = fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
		fs::create_dir_all(target_path.parent().unwrap())?;

		let contents = serde_json::to_string_pretty(&T::into_value(&self.value)?)?;

		let temp_path = target_path.with_extension("json.temp");
		let backup_path = target_path.with_extension("json.bak");

		// Write to temporary file
		let mut temp_file = fs::OpenOptions::new().write(true).truncate(true).create(true).open(&temp_path)?;
		temp_file.lock()?;
		temp_file.write_all(contents.as_bytes())?;
		temp_file.sync_data()?;
		temp_file.unlock()?;
		drop(temp_file);

		// If main file exists, back it up
		if target_path.exists() {
			fs::rename(&target_path, &backup_path)?;
		}

		// Rename temp file to main file
		fs::rename(&temp_path, &target_path)?;

		// Remove backup file if everything succeeded
		if backup_path.exists() {
			let _ = fs::remove_file(&backup_path);
		}

		Ok(())
	}
}

fn deserialize_deck_preview_size<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
	let value = serde_json::Value::deserialize(deserializer)?;
	// Accept the previous compact_deck boolean setting.
	if let serde_json::Value::Bool(compact) = value {
		return Ok(if compact { 50 } else { 100 });
	}
	match value.as_u64() {
		Some(size @ (50 | 75 | 100)) => Ok(size as u8),
		_ => Err(serde::de::Error::custom("deck preview size must be 50, 75, or 100")),
	}
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
	pub version: String,
	pub language: String,
	pub brightness: u8,
	#[serde(alias = "compact_deck", deserialize_with = "deserialize_deck_preview_size")]
	pub deck_preview_size: u8,
	pub sleep_timeout_minutes: u16,
	pub sleep_when_computer_locked: bool,
	pub rotation: u16,
	pub background: bool,
	pub autolaunch: bool,
	pub updatecheck: bool,
	pub statistics: bool,
	pub separatewine: bool,
	pub developer: bool,
	pub disableelgato: bool,
}

impl Default for Settings {
	fn default() -> Self {
		Self {
			version: "0.0.0".to_owned(),
			language: "en".to_owned(),
			brightness: 50,
			deck_preview_size: 100,
			sleep_timeout_minutes: 0,
			sleep_when_computer_locked: false,
			rotation: 0,
			background: !is_flatpak(),
			autolaunch: false,
			updatecheck: option_env!("OPENDECK_DISABLE_UPDATE_CHECK").is_none() && !is_flatpak(),
			// Consent is given by the user on install so it is OK to have the default be `true`
			statistics: true,
			separatewine: false,
			developer: false,
			disableelgato: false,
		}
	}
}

impl NotProfile for Settings {}

pub fn get_settings() -> Store<Settings> {
	Store::new_concurrent("settings", &crate::shared::config_dir(), Settings::default())
}

pub static SETTINGS_MUT: std::sync::LazyLock<tokio::sync::Mutex<Store<Settings>>> =
	std::sync::LazyLock::new(|| tokio::sync::Mutex::new(Store::new_concurrent("settings", &crate::shared::config_dir(), Settings::default())));

#[cfg(test)]
mod tests {
	use super::Settings;

	#[test]
	fn deck_preview_size_defaults_migrates_and_round_trips() {
		assert_eq!(serde_json::from_str::<Settings>("{}").unwrap().deck_preview_size, 100);
		for (legacy, expected) in [(true, 50), (false, 100)] {
			let json = format!(r#"{{"compact_deck":{legacy}}}"#);
			assert_eq!(serde_json::from_str::<Settings>(&json).unwrap().deck_preview_size, expected);
		}
		for size in [50, 75, 100] {
			let json = format!(r#"{{"deck_preview_size":{size}}}"#);
			let settings: Settings = serde_json::from_str(&json).unwrap();
			assert_eq!(settings.deck_preview_size, size);
			let saved = serde_json::to_string(&settings).unwrap();
			assert_eq!(serde_json::from_str::<Settings>(&saved).unwrap().deck_preview_size, size);
		}
		for invalid in ["0", "60", "101", "-1", "null", "\"75\""] {
			let json = format!(r#"{{"deck_preview_size":{invalid}}}"#);
			assert!(serde_json::from_str::<Settings>(&json).is_err());
		}
	}
}
