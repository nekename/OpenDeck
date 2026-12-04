use std::collections::HashMap;
use std::env::var;
use std::fmt;
use std::fmt::Debug;
use std::path::Path;
use std::sync::LazyLock;

use serde::{Deserialize, Deserializer, Serialize, de::Visitor};
use serde_inline_default::serde_inline_default;

use crate::store::profile::page::Page;
use crate::store::profile::profile::PaginatedProfile;
use anyhow::{Result, bail};
use dashmap::DashMap;
use log::debug;
use streamdeck_strip_render::{get_incremental_renderer, strip_renderer::StripRenderer};
use tauri::Manager;
use tokio::sync::RwLock;
use uuid::Uuid;

pub const PRODUCT_NAME: &str = include_str!("../../product_name.txt").trim_ascii();

pub fn copy_dir(src: impl AsRef<Path>, dst: impl AsRef<Path>) -> Result<(), std::io::Error> {
	use std::fs;
	fs::create_dir_all(&dst)?;
	for entry in fs::read_dir(src)?.flatten() {
		if entry.file_type()?.is_dir() {
			copy_dir(entry.path(), dst.as_ref().join(entry.file_name()))?;
		} else {
			fs::copy(entry.path(), dst.as_ref().join(entry.file_name()))?;
		}
	}
	Ok(())
}

/// Metadata of a device.
#[serde_inline_default]
#[derive(Clone, Deserialize, Serialize)]
pub struct DeviceInfo {
	pub id: String,
	#[serde_inline_default(String::new())]
	pub plugin: String,
	pub name: String,
	pub rows: u8,
	pub columns: u8,
	pub encoders: u8,
	#[serde_inline_default(0)]
	pub touchpoints: u8,
	#[serde_inline_default(0)]
	pub infobars: u8,
	pub r#type: u8,
}

pub static DEVICES: LazyLock<DashMap<String, DeviceInfo>> = LazyLock::new(DashMap::new);

/// Get the application configuration directory.
pub fn config_dir() -> std::path::PathBuf {
	let app_handle = crate::APP_HANDLE.get().unwrap();
	app_handle.path().app_config_dir().unwrap()
}

/// Get the application log directory.
pub fn log_dir() -> std::path::PathBuf {
	let app_handle = crate::APP_HANDLE.get().unwrap();
	app_handle.path().app_log_dir().unwrap()
}

/// Get whether or not the application is running inside the Flatpak sandbox.
pub fn is_flatpak() -> bool {
	var("FLATPAK_ID").is_ok() || var("container").map(|x| x.to_lowercase().trim() == "flatpak").unwrap_or(false)
}

/// Restart the application.
pub fn restart(app: &tauri::AppHandle) -> ! {
	#[cfg(windows)]
	futures::executor::block_on(crate::plugins::deactivate_plugins());

	app.restart()
}

/// Convert an icon specified in a plugin manifest to its full path.
pub fn convert_icon(path: String) -> String {
	if Path::new(&(path.clone() + ".svg")).exists() {
		path + ".svg"
	} else if Path::new(&(path.clone() + "@2x.png")).exists() {
		path + "@2x.png"
	} else {
		path + ".png"
	}
}

#[derive(Clone, Copy, Serialize)]
pub struct FontSize(pub u16);
impl<'de> Deserialize<'de> for FontSize {
	fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
	where
		D: Deserializer<'de>,
	{
		struct MyVisitor;

		impl Visitor<'_> for MyVisitor {
			type Value = FontSize;

			fn expecting(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
				fmt.write_str("integer or string")
			}

			fn visit_u64<E>(self, val: u64) -> Result<Self::Value, E>
			where
				E: serde::de::Error,
			{
				Ok(FontSize(val as u16))
			}

			fn visit_str<E>(self, val: &str) -> Result<Self::Value, E>
			where
				E: serde::de::Error,
			{
				match val.parse::<u64>() {
					Ok(val) => self.visit_u64(val),
					Err(_) => Err(E::custom("failed to parse integer")),
				}
			}
		}

		deserializer.deserialize_any(MyVisitor)
	}
}

/// A state of an action.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ActionState {
	#[serde(alias = "Image")]
	pub image: String,
	// Note: this is not a real manifest property; it is only used internally.
	#[serde(alias = "ImageOverride")]
	pub image_override: Option<String>,
	// Note: this is not a real manifest property; it is only used internally.
	#[serde(alias = "ImageScale")]
	pub image_scale: u8,
	// Note: this is not a real manifest property; it is only used internally.
	#[serde(alias = "BackgroundColour")]
	pub background_colour: String,
	#[serde(alias = "Name")]
	pub name: String,
	#[serde(alias = "Title")]
	pub text: String,
	// Note: this is not a real manifest property; it is only used internally.
	#[serde(alias = "TitleOverride")]
	pub text_override: Option<String>,
	#[serde(alias = "ShowTitle")]
	pub show: bool,
	#[serde(alias = "TitleColor")]
	pub colour: String,
	// Note: this is not a real manifest property; it is only used internally.
	#[serde(alias = "TitleStroke")]
	pub stroke_colour: String,
	#[serde(alias = "TitleAlignment")]
	pub alignment: String,
	#[serde(alias = "FontFamily")]
	pub family: String,
	#[serde(alias = "FontStyle")]
	pub style: String,
	#[serde(alias = "FontSize")]
	pub size: FontSize,
	// Note: this is not a real manifest property; it is only used internally.
	#[serde(alias = "StrokeSize")]
	pub stroke_size: FontSize,
	#[serde(alias = "FontUnderline")]
	pub underline: bool,
}

impl Default for ActionState {
	fn default() -> Self {
		Self {
			image: "actionDefaultImage".to_owned(),
			image_override: None,
			image_scale: 100,
			background_colour: "#000000".to_owned(),
			name: String::new(),
			text: String::new(),
			text_override: None,
			show: true,
			colour: "#FFFFFF".to_owned(),
			stroke_colour: "#000000".to_owned(),
			alignment: "middle".to_owned(),
			family: "Liberation Sans".to_owned(),
			style: "Regular".to_owned(),
			size: FontSize(16),
			stroke_size: FontSize(3),
			underline: false,
		}
	}
}

#[serde_inline_default]
#[derive(Clone, Serialize, Deserialize)]
pub struct Category {
	pub icon: Option<String>,
	pub actions: Vec<Action>,
}

/// An action, deserialised from the plugin manifest.
#[serde_inline_default]
#[derive(Clone, Serialize, Deserialize)]
pub struct Action {
	#[serde(alias = "Name")]
	pub name: String,

	#[serde(alias = "UUID")]
	pub uuid: String,

	#[serde_inline_default(String::new())]
	pub plugin: String,

	#[serde_inline_default(String::new())]
	#[serde(alias = "Tooltip")]
	pub tooltip: String,

	#[serde_inline_default(String::new())]
	#[serde(alias = "Icon")]
	pub icon: String,

	#[serde_inline_default(false)]
	#[serde(alias = "DisableAutomaticStates")]
	pub disable_automatic_states: bool,

	#[serde_inline_default(true)]
	#[serde(alias = "VisibleInActionsList")]
	pub visible_in_action_list: bool,

	#[serde_inline_default(true)]
	#[serde(alias = "SupportedInMultiActions")]
	pub supported_in_multi_actions: bool,

	#[serde_inline_default(String::new())]
	#[serde(alias = "PropertyInspectorPath")]
	pub property_inspector: String,

	#[serde_inline_default(vec!["Keypad".to_owned()])]
	#[serde(alias = "Controllers")]
	pub controllers: Vec<String>,

	#[serde(default, alias = "Encoder")]
	pub encoder: Option<Encoder>,

	#[serde(alias = "States")]
	pub states: Vec<ActionState>,
}

/// An encoder, deserialised from the plugin manifest.
#[serde_inline_default]
#[derive(Clone, Serialize, Deserialize)]
pub struct Encoder {
	#[serde_inline_default(String::new())]
	#[serde(alias = "Icon")]
	pub icon: String,

	#[serde_inline_default(String::new())]
	#[serde(alias = "StackColor")]
	pub stack_color: String,

	#[serde(default, alias = "TriggerDescription")]
	pub trigger_description: TriggerDescription,

	#[serde_inline_default(String::new())]
	pub background: String,

	#[serde_inline_default(String::from("$X1"))]
	pub layout: String,

	// Note: this is not a real manifest property; it is only used internally.
	#[serde(skip)]
	pub layout_parsed: Option<StripRenderer>,
}

pub fn initialise_encoder_layout(action: &mut Action, layout: Option<String>) -> Result<(), anyhow::Error> {
	let Some(encoder) = action.encoder.as_mut() else { return Ok(()) };

	let load_layout = match layout.unwrap_or_else(|| encoder.layout.clone()) {
		s if s.is_empty() => "$X1".to_string(),
		s => s,
	};

	let layout = if load_layout.starts_with('$') {
		load_layout.clone()
	} else {
		let plugin_dir = config_dir().join("plugins").join(&action.plugin);
		let layout_file = plugin_dir.join(&load_layout);

		let Ok(plugin_dir) = plugin_dir.canonicalize() else {
			bail!("Failed to canonicalize plugin directory: {}", plugin_dir.display());
		};

		match layout_file.canonicalize() {
			Ok(resolved) if resolved.starts_with(&plugin_dir) => resolved.to_string_lossy().into_owned(),
			Ok(_) => {
				encoder.layout_parsed = None;
				bail!("Encoder layout path escapes plugin directory: {}", load_layout);
			}
			Err(error) => {
				encoder.layout_parsed = None;
				bail!("Failed to canonicalize encoder layout path {}: {}", load_layout, error);
			}
		}
	};

	match load_encoder_layout(&layout) {
		Ok(parsed) => encoder.layout_parsed = Some(get_incremental_renderer(parsed, None)?),
		Err(error) => {
			encoder.layout_parsed = None;
			bail!("Failed to load encoder layout {}: {}", load_layout, error)
		}
	}
	Ok(())
}

fn load_encoder_layout(layout: &str) -> Result<serde_json::Value> {
	match layout {
		"$A0" => Ok(serde_json::from_str(include_str!("../../static/encoder_layouts/A0.json"))?),
		"$A1" => Ok(serde_json::from_str(include_str!("../../static/encoder_layouts/A1.json"))?),
		"$B1" => Ok(serde_json::from_str(include_str!("../../static/encoder_layouts/B1.json"))?),
		"$B2" => Ok(serde_json::from_str(include_str!("../../static/encoder_layouts/B2.json"))?),
		"$C1" => Ok(serde_json::from_str(include_str!("../../static/encoder_layouts/C1.json"))?),
		"$X1" => Ok(serde_json::from_str(include_str!("../../static/encoder_layouts/X1.json"))?),

		path_str => {
			if path_str.is_empty() {
				bail!("Encoder layout path is blank, ignoring");
			}

			// This doesn't match an existing built-in layout
			if path_str.starts_with('$') {
				bail!("Invalid encoder layout type: {}", path_str);
			}

			let path = Path::new(path_str);
			if !path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("json")) {
				bail!("Invalid encoder layout type: {}", path_str);
			}

			let content = std::fs::read_to_string(path)?;
			Ok(serde_json::from_str(&content)?)
		}
	}
}

/// Descriptions of touchstrip interaction response behaviours, to be shown to the user in the PI
#[serde_inline_default]
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct TriggerDescription {
	#[serde_inline_default(String::new())]
	#[serde(alias = "LongTouch")]
	pub long_touch: String,

	#[serde_inline_default(String::new())]
	#[serde(alias = "Push")]
	pub push: String,

	#[serde_inline_default(String::new())]
	#[serde(alias = "Rotate")]
	pub rotate: String,

	#[serde_inline_default(String::new())]
	#[serde(alias = "Touch")]
	pub touch: String,
}

/// Location metadata of a slot.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Context {
	pub device: String,
	pub profile: Uuid,
	pub controller: String,
	pub position: u8,

	/// Address the profile's pinned page rather than the current page. Pinned instances also carry
	/// this layer in their action context so they cannot be confused with a page action in the
	/// same slot.
	#[serde(default)]
	pub pinned: bool,
}

/// Information about the slot and index an instance is located in.
#[derive(Clone, PartialEq, Eq, Hash, serde_with::SerializeDisplay, serde_with::DeserializeFromStr)]
pub struct ActionContext {
	pub device: String,
	pub profile: Uuid,
	pub controller: String,
	pub position: u8,
	pub index: u16,

	/// Whether this instance lives on the pinned page. Pinned contexts have a distinct
	/// identity so plugins and the property inspector cannot address a page action by mistake.
	pub pinned: bool,
}

impl std::fmt::Display for ActionContext {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(
			f,
			"{}.{}.{}.{}.{}{}",
			self.device,
			self.profile,
			self.controller,
			self.position,
			self.index,
			if self.pinned { ".p" } else { "" }
		)
	}
}

impl std::str::FromStr for ActionContext {
	type Err = anyhow::Error;
	fn from_str(s: &str) -> Result<Self, Self::Err> {
		let segments: Vec<&str> = s.split('.').collect();
		if segments.len() < 5 {
			return Err(anyhow::anyhow!("not enough segments"));
		}
		let device = segments[0].to_owned();
		let profile = Uuid::from_str(&segments[1].to_owned())?;
		let controller = segments[2].to_owned();
		let position = u8::from_str(segments[3])?;
		let index = u16::from_str(segments[4])?;
		let pinned = segments.get(5).is_some_and(|segment| *segment == "p");
		Ok(Self {
			device,
			profile,
			controller,
			position,
			index,
			pinned,
		})
	}
}

impl ActionContext {
	pub fn from_context(context: Context, index: u16) -> Self {
		Self {
			device: context.device,
			profile: context.profile,
			controller: context.controller,
			position: context.position,
			index,
			pinned: context.pinned,
		}
	}
}

impl From<ActionContext> for Context {
	fn from(value: ActionContext) -> Self {
		Self {
			device: value.device,
			profile: value.profile,
			controller: value.controller,
			position: value.position,
			pinned: value.pinned,
		}
	}
}

impl From<&ActionContext> for Context {
	fn from(value: &ActionContext) -> Self {
		Self::from(value.clone())
	}
}

/// An instance of an action.
#[derive(Clone, Serialize, Deserialize)]
pub struct ActionInstance {
	pub id: Uuid,
	pub action: Action,
	pub context: ActionContext,
	pub states: Vec<ActionState>,
	pub current_state: u16,
	pub settings: serde_json::Value,
	pub children: Option<Vec<ActionInstance>>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ProfileEntry {
	pub id: Uuid,
	pub name: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Profile {
	pub id: String,
	pub keys: Vec<Option<ActionInstance>>,
	pub sliders: Vec<Option<ActionInstance>>,
	#[serde(default)]
	pub infobars: Vec<Option<ActionInstance>>,

	#[serde(skip)]
	pub stale: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProfileView {
	pub device: String,
	pub id: Uuid,
	pub name: String,

	pub page_count: usize,
	pub current_page_number: usize,

	pub pinned: PageView,
	pub current_page: PageView,
}

impl From<&PaginatedProfile> for ProfileView {
	fn from(profile: &PaginatedProfile) -> Self {
		Self {
			device: profile.device.clone(),
			id: profile.id,
			name: profile.name.clone(),
			page_count: profile.pages.len(),
			current_page_number: profile.current,
			pinned: PageView::from(&profile.pinned),
			current_page: PageView::from(&profile.pages[profile.current]),
		}
	}
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PageView {
	pub keys: Vec<Option<ActionInstance>>,
	pub encoders: Vec<Option<ActionInstance>>,
	pub infobars: Vec<Option<ActionInstance>>,
}

impl From<&Page> for PageView {
	fn from(page: &Page) -> Self {
		Self {
			keys: page.keys.clone(),
			encoders: page.encoders.clone(),
			infobars: page.infobars.clone(),
		}
	}
}

impl Debug for PageView {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("PageView")
			.field("keys", &self.keys.len())
			.field("encoders", &self.encoders.len())
			.field("infobars", &self.infobars.len())
			.finish()
	}
}

/// A map of category names to a list of actions in that category.
pub static CATEGORIES: LazyLock<RwLock<HashMap<String, Category>>> = LazyLock::new(|| {
	let mut hashmap = HashMap::new();
	hashmap.insert(
		PRODUCT_NAME.to_owned(),
		Category {
			icon: None,
			actions: vec![
				serde_json::from_value(serde_json::json!(
					{
						"name": "Multi Action",
						"icon": "opendeck/multi-action.png",
						"plugin": "opendeck",
						"uuid": "opendeck.multiaction",
						"tooltip": "Execute multiple actions",
						"controllers": [ "Keypad" ],
						"states": [ { "image": "opendeck/multi-action.png" } ],
						"supported_in_multi_actions": false
					}
				))
				.unwrap(),
				serde_json::from_value(serde_json::json!(
					{
						"name": "Toggle Action",
						"icon": "opendeck/toggle-action.png",
						"plugin": "opendeck",
						"uuid": "opendeck.toggleaction",
						"tooltip": "Cycle through multiple actions",
						"controllers": [ "Keypad" ],
						"states": [ { "image": "opendeck/toggle-action.png" } ],
						"supported_in_multi_actions": false
					}
				))
				.unwrap(),
				serde_json::from_value(serde_json::json!(
					{
						"name": "Next Page",
						"icon": "opendeck/next-page.png",
						"plugin": "opendeck",
						"uuid": "opendeck.pagenext",
						"tooltip": "Switch to the next page of the current profile",
						"controllers": [ "Keypad" ],
						"states": [ { "image": "opendeck/next-page.png" } ],
						"supported_in_multi_actions": false
					}
				))
				.unwrap(),
				serde_json::from_value(serde_json::json!(
					{
						"name": "Previous Page",
						"icon": "opendeck/previous-page.png",
						"plugin": "opendeck",
						"uuid": "opendeck.pageprevious",
						"tooltip": "Switch to the previous page of the current profile",
						"controllers": [ "Keypad" ],
						"states": [ { "image": "opendeck/previous-page.png" } ],
						"supported_in_multi_actions": false
					}
				))
				.unwrap(),
			],
		},
	);
	RwLock::new(hashmap)
});
