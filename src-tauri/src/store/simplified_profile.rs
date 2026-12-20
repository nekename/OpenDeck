//! Duplicates of many structs to facilitate saving profiles to disk in a format that can be transferred between devices or systems.

use crate::shared::{Action, ActionContext, ActionInstance, ActionState, Profile};

use std::{
	fs,
	path::{Path, PathBuf},
};

use path_slash::{PathBufExt, PathExt};
use serde::{Deserialize, Serialize};

#[derive(serde_with::SerializeDisplay, serde_with::DeserializeFromStr)]
pub struct DiskActionContext {
	pub controller: String,
	pub position: u8,
	pub index: u16,
}

impl std::fmt::Display for DiskActionContext {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{}.{}.{}", self.controller, self.position, self.index)
	}
}

impl std::str::FromStr for DiskActionContext {
	type Err = std::num::ParseIntError;
	fn from_str(s: &str) -> Result<Self, Self::Err> {
		let segments: Vec<&str> = s.split('.').collect();
		let mut offset: usize = 0;
		if segments.len() == 5 {
			offset = 2;
		}
		let controller = segments[offset].to_owned();
		let position = u8::from_str(segments[1 + offset])?;
		let index = u16::from_str(segments[2 + offset])?;
		Ok(Self { controller, position, index })
	}
}

impl From<ActionContext> for DiskActionContext {
	fn from(value: ActionContext) -> Self {
		Self {
			controller: value.controller,
			position: value.position,
			index: value.index,
		}
	}
}

impl DiskActionContext {
	fn into_action_context(self, device: String, profile: String) -> ActionContext {
		ActionContext {
			device,
			profile,
			controller: self.controller,
			position: self.position,
			index: self.index,
		}
	}
}

/// Get the file extension for a data URL from its MIME subtype, e.g. `png` for `data:image/png;base64,...` and `svg` for `data:image/svg+xml,...`.
fn data_url_extension(url: &str) -> Option<&str> {
	let (_, subtype) = url.strip_prefix("data:")?.split_once(',')?.0.split_once('/')?;
	subtype.split([';', '+']).next().filter(|extension| !extension.is_empty())
}

/// Ensure standalone `<svg>` markup carries an `xmlns` attribute so browsers accept it in `<img>` elements.
fn ensure_svg_xmlns(data: Vec<u8>) -> Vec<u8> {
	let Ok(text) = std::str::from_utf8(&data) else {
		return data;
	};
	let lower = text.to_ascii_lowercase();
	let Some(start) = lower.find("<svg") else {
		return data;
	};
	let after_tag = start + 4;
	if !matches!(lower.as_bytes().get(after_tag), Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')) {
		return data;
	}
	let Some(tag_end_rel) = lower[after_tag..].find('>') else {
		return data;
	};
	let tag = &lower[start..after_tag + tag_end_rel];
	if tag.contains("xmlns=") {
		return data;
	}
	let mut out = String::with_capacity(text.len() + 35);
	out.push_str(&text[..after_tag]);
	out.push_str(r#" xmlns="http://www.w3.org/2000/svg""#);
	out.push_str(&text[after_tag..]);
	out.into_bytes()
}

/// Decode a `data:` URL payload (base64 or percent-encoded) into raw file bytes.
fn decode_data_url_payload(url: &str, extension: &str) -> Option<Vec<u8>> {
	let (meta, payload) = url.split_once(',')?;
	let data = if meta.ends_with(";base64") {
		use base64::Engine;
		base64::engine::general_purpose::STANDARD.decode(payload).ok()?
	} else {
		urlencoding::decode_binary(payload.as_bytes()).into_owned()
	};
	if extension.eq_ignore_ascii_case("svg") { Some(ensure_svg_xmlns(data)) } else { Some(data) }
}

#[derive(Serialize, Deserialize)]
pub struct DiskActionInstance {
	pub action: Action,
	pub context: DiskActionContext,
	pub states: Vec<ActionState>,
	pub current_state: u16,
	pub settings: serde_json::Value,
	pub children: Option<Vec<DiskActionInstance>>,
}

impl From<ActionInstance> for DiskActionInstance {
	fn from(mut value: ActionInstance) -> Self {
		let disk_context: DiskActionContext = value.context.clone().into();
		let config_dir = crate::shared::config_dir();
		let image_dir = config_dir.join("images").join(&value.context.device).join(&value.context.profile).join(disk_context.to_string());

		let normalise_path = |value: &str| -> String {
			let path = Path::new(value);
			if path.starts_with(&image_dir) {
				path.strip_prefix(&image_dir).unwrap().to_slash_lossy().into_owned()
			} else if path.starts_with(&config_dir) {
				path.strip_prefix(&config_dir).unwrap().to_slash_lossy().into_owned()
			} else {
				path.to_slash_lossy().into_owned()
			}
		};

		let normalise_image = |index: usize, image: &mut String, suffix: &str| {
			if image.trim() == "data:" {
				*image = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIW2NgYGD4DwABBAEAwS2OUAAAAABJRU5ErkJggg==".to_owned();
			}

			if let Some(extension) = data_url_extension(image) {
				let Some(data) = decode_data_url_payload(image, extension) else {
					return;
				};

				let filename = format!("{}{}.{}", index, suffix, extension);
				if fs::create_dir_all(&image_dir).is_err() || fs::write(image_dir.join(&filename), data).is_err() {
					return;
				};
				*image = filename;
			}

			*image = normalise_path(image);
		};

		for (index, state) in value.states.iter_mut().enumerate() {
			if state.text_override.as_ref().map(|s| s.is_empty()).unwrap_or(false) {
				state.text_override = None;
			}

			if let Some(ref mut image) = state.image_override {
				normalise_image(index, image, "-user");
			}
			normalise_image(index, &mut state.image, "");
		}
		for state in value.action.states.iter_mut() {
			state.image = normalise_path(&state.image);
		}
		value.action.icon = normalise_path(&value.action.icon);
		value.action.property_inspector = normalise_path(&value.action.property_inspector);

		Self {
			context: disk_context,
			action: value.action,
			states: value.states,
			current_state: value.current_state,
			settings: value.settings,
			children: value.children.map(|c| c.into_iter().map(|v| v.into()).collect()),
		}
	}
}

impl DiskActionInstance {
	fn into_action_instance(self, path: &Path) -> ActionInstance {
		let config_dir = crate::shared::config_dir();
		let mut iter = path.strip_prefix(&config_dir).unwrap().iter();
		let device = iter.nth(1).unwrap().to_string_lossy().into_owned();
		let mut profile = iter.map(|x| x.to_string_lossy()).collect::<Vec<_>>().join("/");
		profile = profile[..profile.len() - 5].to_owned();

		let reconstruct_path = |value: &str| -> String {
			if !(value.is_empty() || value.starts_with("data:") || value.starts_with("opendeck/")) {
				config_dir.join(PathBuf::from_slash(value)).to_string_lossy().into_owned()
			} else {
				value.to_owned()
			}
		};

		let reconstruct_image = |image: &mut String| {
			if let Some(true) = image.chars().next().map(|v| v.is_numeric()) {
				*image = config_dir
					.join("images")
					.join(&device)
					.join(&profile)
					.join(self.context.to_string())
					.join(&image)
					.to_string_lossy()
					.into_owned();
			} else {
				*image = reconstruct_path(image);
			}
		};

		let mut states = self.states.clone();
		for state in states.iter_mut() {
			if let Some(ref mut image) = state.image_override {
				reconstruct_image(image);
			}
			reconstruct_image(&mut state.image);
		}
		let mut action = self.action.clone();
		for state in action.states.iter_mut() {
			state.image = reconstruct_path(&state.image);
		}
		action.icon = reconstruct_path(&action.icon);
		action.property_inspector = reconstruct_path(&action.property_inspector);

		ActionInstance {
			context: self.context.into_action_context(device, profile),
			action,
			states,
			current_state: self.current_state,
			settings: self.settings,
			children: self.children.map(|c| c.into_iter().map(|v| v.into_action_instance(path)).collect()),
		}
	}
}

#[derive(Serialize, Deserialize)]
pub struct DiskProfile {
	pub keys: Vec<Option<DiskActionInstance>>,
	pub sliders: Vec<Option<DiskActionInstance>>,
	#[serde(default)]
	pub infobars: Vec<Option<DiskActionInstance>>,
}

impl From<&Profile> for DiskProfile {
	fn from(value: &Profile) -> Self {
		Self {
			keys: value.keys.clone().into_iter().map(|x| x.map(|v| v.into())).collect(),
			sliders: value.sliders.clone().into_iter().map(|x| x.map(|v| v.into())).collect(),
			infobars: value.infobars.clone().into_iter().map(|x| x.map(|v| v.into())).collect(),
		}
	}
}

impl DiskProfile {
	fn into_profile(self, path: &Path) -> Profile {
		let config_dir = crate::shared::config_dir();
		let mut iter = path.strip_prefix(config_dir).unwrap().iter();
		let _ = iter.nth(1);
		let mut id = iter.map(|x| x.to_string_lossy()).collect::<Vec<_>>().join("/");
		id = id[..id.len() - 5].to_owned();
		Profile {
			id,
			keys: self.keys.into_iter().map(|x| x.map(|v| v.into_action_instance(path))).collect(),
			sliders: self.sliders.into_iter().map(|x| x.map(|v| v.into_action_instance(path))).collect(),
			infobars: self.infobars.into_iter().map(|x| x.map(|v| v.into_action_instance(path))).collect(),

			stale: false,
		}
	}
}

impl super::FromAndIntoDiskValue for Profile {
	fn into_value(&self) -> Result<serde_json::Value, serde_json::Error> {
		let disk: DiskProfile = self.into();
		serde_json::to_value(disk)
	}
	fn from_value(value: serde_json::Value, path: &Path) -> Result<Profile, serde_json::Error> {
		let disk: DiskProfile = serde_json::from_value(value)?;
		Ok(disk.into_profile(path))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn decodes_percent_encoded_svg_and_injects_missing_xmlns() {
		let url = "data:image/svg+xml;charset=utf8,%3Csvg%20width%3D%2225%22%20height%3D%2225%22%3E%3Cpath%20d%3D%22M0%2C0%22%2F%3E%3C%2Fsvg%3E";
		let ext = data_url_extension(url).unwrap();
		assert_eq!(ext, "svg");
		let decoded = String::from_utf8(decode_data_url_payload(url, ext).unwrap()).unwrap();
		assert_eq!(decoded, r#"<svg xmlns="http://www.w3.org/2000/svg" width="25" height="25"><path d="M0,0"/></svg>"#);
	}

	#[test]
	fn preserves_raw_svg_with_existing_xmlns_and_percent_units() {
		let url = r#"data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="100%" height="100%"></svg>"#;
		let decoded = String::from_utf8(decode_data_url_payload(url, "svg").unwrap()).unwrap();
		assert_eq!(decoded, r#"<svg xmlns="http://www.w3.org/2000/svg" width="100%" height="100%"></svg>"#);
	}

	#[test]
	fn decodes_base64_png_unchanged() {
		let url = "data:image/png;base64,iVBORw0KGgo=";
		let bytes = decode_data_url_payload(url, "png").unwrap();
		assert_eq!(bytes, vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
	}
}
