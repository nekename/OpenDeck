use std::collections::HashMap;
use std::env::var;
use std::path::Path;
use std::sync::LazyLock;

use serde::{Deserialize, Deserializer, Serialize, de::Visitor};
use serde_inline_default::serde_inline_default;

use anyhow::{Result, bail};
use dashmap::DashMap;
use streamdeck_strip_render::{get_incremental_renderer, strip_renderer::StripRenderer};
use tauri::Manager;
use tokio::sync::RwLock;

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

pub const DEVICE_LAYOUT_VERSION: u8 = 1;

#[serde_inline_default]
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLayout {
	pub canvas: DeviceLayoutCanvas,
	#[serde_inline_default(Vec::new())]
	pub surfaces: Vec<DeviceLayoutSurface>,
	pub controls: Vec<DeviceLayoutControl>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLayoutCanvas {
	pub width: u16,
	pub height: u16,
	#[serde(default)]
	pub unit: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLayoutSurface {
	pub id: String,
	#[serde(default)]
	pub kind: Option<DeviceLayoutSurfaceKind>,
	pub x: u16,
	pub y: u16,
	pub width: u16,
	pub height: u16,
	#[serde(default)]
	pub pixel_width: Option<u16>,
	#[serde(default)]
	pub pixel_height: Option<u16>,
}

impl DeviceLayoutSurface {
	fn is_valid_in(&self, canvas: &DeviceLayoutCanvas) -> bool {
		!self.id.is_empty()
			&& self.width > 0
			&& self.height > 0
			&& u32::from(self.x) + u32::from(self.width) <= u32::from(canvas.width)
			&& u32::from(self.y) + u32::from(self.height) <= u32::from(canvas.height)
	}
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum DeviceLayoutSurfaceKind {
	#[serde(rename = "display")]
	Display,
	#[serde(rename = "touchstrip", alias = "touchpanel")]
	TouchStrip,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "shape", rename_all = "camelCase")]
pub enum DeviceLayoutControl {
	#[serde(rename_all = "camelCase")]
	Rect {
		controller: String,
		position: u8,
		x: u16,
		y: u16,
		width: u16,
		height: u16,
		#[serde(default)]
		pixel_width: Option<u16>,
		#[serde(default)]
		pixel_height: Option<u16>,
		#[serde(default)]
		surface: Option<String>,
	},
	#[serde(rename_all = "camelCase")]
	Circle {
		controller: String,
		position: u8,
		cx: u16,
		cy: u16,
		r: u16,
		#[serde(default)]
		pixel_width: Option<u16>,
		#[serde(default)]
		pixel_height: Option<u16>,
		#[serde(default)]
		surface: Option<String>,
	},
}

impl DeviceLayoutControl {
	fn controller_and_position(&self) -> (&str, u8) {
		match self {
			Self::Rect { controller, position, .. } | Self::Circle { controller, position, .. } => (controller.as_str(), *position),
		}
	}

	fn surface_mut(&mut self) -> &mut Option<String> {
		match self {
			Self::Rect { surface, .. } | Self::Circle { surface, .. } => surface,
		}
	}

	fn is_valid_for(&self, device: &DeviceInfo, canvas: &DeviceLayoutCanvas) -> bool {
		let fits_canvas = match self {
			Self::Rect { x, y, width, height, .. } => {
				*width > 0 && *height > 0 && u32::from(*x) + u32::from(*width) <= u32::from(canvas.width) && u32::from(*y) + u32::from(*height) <= u32::from(canvas.height)
			}
			Self::Circle { cx, cy, r, .. } => {
				*r > 0 && *cx >= *r && *cy >= *r && u32::from(*cx) + u32::from(*r) <= u32::from(canvas.width) && u32::from(*cy) + u32::from(*r) <= u32::from(canvas.height)
			}
		};
		if !fits_canvas {
			return false;
		}
		let (controller, position) = self.controller_and_position();
		let pos = position as usize;
		match controller {
			"Keypad" => pos < (device.rows as usize) * (device.columns as usize) + (device.touchpoints as usize),
			"Encoder" => pos < device.encoders as usize,
			"Infobar" => pos < device.infobars as usize,
			_ => false,
		}
	}
}

fn validate_device_layout(mut layout: DeviceLayout, device: &DeviceInfo) -> Option<DeviceLayout> {
	if layout.canvas.width == 0 || layout.canvas.height == 0 {
		return None;
	}
	let canvas = layout.canvas.clone();
	let mut valid_surfaces = std::collections::HashSet::new();
	layout.surfaces.retain(|surface| surface.is_valid_in(&canvas) && valid_surfaces.insert(surface.id.clone()));

	let mut seen_controls = std::collections::HashSet::new();
	layout.controls.retain_mut(|control| {
		if !control.is_valid_for(device, &canvas) {
			return false;
		}
		let (controller, position) = control.controller_and_position();
		let key = (controller.to_owned(), position);
		if !seen_controls.insert(key.clone()) {
			return false;
		}
		let surface = control.surface_mut();
		if let Some(surface_id) = surface.as_deref()
			&& !valid_surfaces.contains(surface_id)
		{
			log::warn!("Clearing unresolved surface reference {:?} on {} {} for device {}", surface_id, key.0, key.1, device.id);
			*surface = None;
		}
		true
	});

	(!layout.controls.is_empty()).then_some(layout)
}

/// Rich device registration payload. Flattened `DeviceInfo` preserves full
/// wire compatibility with existing plugins that send only top-level fields.
/// `layout_version` and `layout` are kept as untyped JSON values so payloads
/// using a future or malformed layout schema still register cleanly and fall
/// back to the legacy renderer instead of failing deserialisation.
#[serde_inline_default]
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRegistration {
	#[serde(flatten)]
	pub device: DeviceInfo,
	#[serde_inline_default(None)]
	pub layout_version: Option<serde_json::Value>,
	#[serde_inline_default(None)]
	pub layout: Option<serde_json::Value>,
}

/// Device metadata stored internally and emitted to the frontend.
#[serde_inline_default]
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDescriptor {
	#[serde(flatten)]
	pub device: DeviceInfo,
	#[serde_inline_default(None)]
	#[serde(skip_serializing_if = "Option::is_none")]
	pub layout_version: Option<u8>,
	#[serde_inline_default(None)]
	#[serde(skip_serializing_if = "Option::is_none")]
	pub layout: Option<DeviceLayout>,
}

impl From<DeviceRegistration> for DeviceDescriptor {
	fn from(value: DeviceRegistration) -> Self {
		let layout = match (value.layout_version.as_ref(), value.layout) {
			(Some(version), Some(raw_layout)) if version.as_u64() == Some(u64::from(DEVICE_LAYOUT_VERSION)) => match serde_json::from_value::<DeviceLayout>(raw_layout) {
				Ok(layout) => validate_device_layout(layout, &value.device),
				Err(error) => {
					log::warn!("Ignoring malformed v{} device layout for {}: {}", DEVICE_LAYOUT_VERSION, value.device.id, error);
					None
				}
			},
			(Some(version), Some(_)) => {
				log::warn!(
					"Ignoring unsupported device layoutVersion {} for {} (supported: {}); falling back to legacy layout",
					version,
					value.device.id,
					DEVICE_LAYOUT_VERSION
				);
				None
			}
			_ => None,
		};
		Self {
			device: value.device,
			layout_version: layout.as_ref().map(|_| DEVICE_LAYOUT_VERSION),
			layout,
		}
	}
}

impl std::ops::Deref for DeviceDescriptor {
	type Target = DeviceInfo;

	fn deref(&self) -> &Self::Target {
		&self.device
	}
}

pub static DEVICES: LazyLock<DashMap<String, DeviceDescriptor>> = LazyLock::new(DashMap::new);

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
	futures::executor::block_on(tokio::task::unconstrained(crate::plugins::deactivate_plugins()));

	app.restart()
}

/// Convert an icon specified in a plugin manifest to its full path.
pub fn convert_icon(path: String) -> String {
	if Path::new(&(path.clone() + ".svg")).exists() {
		path + ".svg"
	} else if Path::new(&(path.clone() + "@2x.png")).exists() {
		path + "@2x.png"
	} else if Path::new(&(path.clone() + ".png")).exists() {
		path + ".png"
	} else {
		path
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
	pub profile: String,
	pub controller: String,
	pub position: u8,
}

/// Information about the slot and index an instance is located in.
#[derive(Clone, PartialEq, Eq, Hash, serde_with::SerializeDisplay, serde_with::DeserializeFromStr)]
pub struct ActionContext {
	pub device: String,
	pub profile: String,
	pub controller: String,
	pub position: u8,
	pub index: u16,
}

impl std::fmt::Display for ActionContext {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{}.{}.{}.{}.{}", self.device, self.profile, self.controller, self.position, self.index)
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
		let profile = segments[1].to_owned();
		let controller = segments[2].to_owned();
		let position = u8::from_str(segments[3])?;
		let index = u16::from_str(segments[4])?;
		Ok(Self {
			device,
			profile,
			controller,
			position,
			index,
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
	pub action: Action,
	pub context: ActionContext,
	pub states: Vec<ActionState>,
	pub current_state: u16,
	pub settings: serde_json::Value,
	pub children: Option<Vec<ActionInstance>>,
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
			],
		},
	);
	RwLock::new(hashmap)
});

#[cfg(test)]
mod layout_tests {
	use super::*;

	#[test]
	fn deserialises_legacy_registration_without_layout() {
		let json = r#"{
			"id": "dev-test",
			"name": "Example Deck",
			"rows": 2,
			"columns": 5,
			"encoders": 4,
			"type": 7
		}"#;
		let registration: DeviceRegistration = serde_json::from_str(json).unwrap();
		let descriptor = DeviceDescriptor::from(registration);
		assert_eq!(descriptor.id, "dev-test");
		assert_eq!(descriptor.rows, 2);
		assert_eq!(descriptor.columns, 5);
		assert!(descriptor.layout.is_none());
		assert!(descriptor.layout_version.is_none());
	}

	#[test]
	fn deserialises_layout_v1_with_touchstrip_and_touchpanel_alias() {
		let json = r#"{
			"id": "dev-test",
			"name": "Example Deck",
			"rows": 2,
			"columns": 5,
			"encoders": 4,
			"type": 7,
			"layoutVersion": 1,
			"layout": {
				"canvas": { "width": 800, "height": 480, "unit": "px" },
				"surfaces": [
					{ "id": "keys", "kind": "display", "x": 0, "y": 0, "width": 800, "height": 320 },
					{ "id": "strip", "kind": "touchpanel", "x": 0, "y": 344, "width": 800, "height": 130, "pixelWidth": 800, "pixelHeight": 130 }
				],
				"controls": [
					{ "controller": "Keypad", "position": 0, "shape": "rect", "x": 32, "y": 24, "width": 112, "height": 112, "pixelWidth": 112, "pixelHeight": 112, "surface": "keys" },
					{ "controller": "Encoder", "position": 0, "shape": "rect", "x": 0, "y": 344, "width": 200, "height": 130, "surface": "strip" }
				]
			}
		}"#;
		let registration: DeviceRegistration = serde_json::from_str(json).unwrap();
		let descriptor = DeviceDescriptor::from(registration);
		assert_eq!(descriptor.layout_version, Some(DEVICE_LAYOUT_VERSION));
		let layout = descriptor.layout.expect("layout should be kept for v1");
		assert_eq!(layout.canvas.width, 800);
		assert_eq!(layout.surfaces[1].kind, Some(DeviceLayoutSurfaceKind::TouchStrip));
		assert_eq!(layout.controls.len(), 2);
	}

	#[test]
	fn ignores_unsupported_layout_version_and_zero_canvas() {
		let unsupported = r#"{
			"id": "dev-test",
			"name": "Test",
			"rows": 2,
			"columns": 5,
			"encoders": 0,
			"type": 0,
			"layoutVersion": 99,
			"layout": { "canvas": { "width": 800, "height": 480 }, "controls": [] }
		}"#;
		let desc = DeviceDescriptor::from(serde_json::from_str::<DeviceRegistration>(unsupported).unwrap());
		assert!(desc.layout.is_none());

		let zero_canvas = r#"{
			"id": "dev-test",
			"name": "Test",
			"rows": 2,
			"columns": 5,
			"encoders": 0,
			"type": 0,
			"layoutVersion": 1,
			"layout": { "canvas": { "width": 0, "height": 480 }, "controls": [] }
		}"#;
		let desc = DeviceDescriptor::from(serde_json::from_str::<DeviceRegistration>(zero_canvas).unwrap());
		assert!(desc.layout.is_none());

		let empty_controls = r#"{
			"id": "dev-test",
			"name": "Test",
			"rows": 2,
			"columns": 5,
			"encoders": 0,
			"type": 0,
			"layoutVersion": 1,
			"layout": { "canvas": { "width": 800, "height": 480 }, "controls": [] }
		}"#;
		let desc = DeviceDescriptor::from(serde_json::from_str::<DeviceRegistration>(empty_controls).unwrap());
		assert!(desc.layout.is_none());
	}

	#[test]
	fn deduplicates_and_filters_out_of_bounds_or_zero_size_controls() {
		let json = r#"{
			"id": "dev-modular",
			"name": "Modular Test",
			"rows": 1,
			"columns": 2,
			"encoders": 1,
			"touchpoints": 1,
			"infobars": 0,
			"type": 7,
			"layoutVersion": 1,
			"layout": {
				"canvas": { "width": 400, "height": 200, "unit": "px" },
				"surfaces": [
					{ "id": "zero", "kind": "touchstrip", "x": 0, "y": 0, "width": 0, "height": 40 },
					{ "id": "strip", "kind": "touchstrip", "x": 0, "y": 100, "width": 400, "height": 80 }
				],
				"controls": [
					{ "controller": "Keypad", "position": 0, "shape": "rect", "x": 10, "y": 10, "width": 80, "height": 80 },
					{ "controller": "Keypad", "position": 0, "shape": "rect", "x": 100, "y": 10, "width": 80, "height": 80 },
					{ "controller": "Keypad", "position": 2, "shape": "circle", "cx": 200, "cy": 50, "r": 20 },
					{ "controller": "Keypad", "position": 3, "shape": "rect", "x": 250, "y": 10, "width": 80, "height": 80 },
					{ "controller": "Encoder", "position": 0, "shape": "circle", "cx": 50, "cy": 150, "r": 0 },
					{ "controller": "Encoder", "position": 0, "shape": "circle", "cx": 50, "cy": 150, "r": 25 },
					{ "controller": "Infobar", "position": 0, "shape": "rect", "x": 100, "y": 120, "width": 200, "height": 40 }
				]
			}
		}"#;
		let desc = DeviceDescriptor::from(serde_json::from_str::<DeviceRegistration>(json).unwrap());
		let layout = desc.layout.expect("valid controls should remain");
		assert_eq!(layout.surfaces.len(), 1);
		assert_eq!(layout.surfaces[0].id, "strip");
		assert_eq!(layout.controls.len(), 3);
		assert_eq!(layout.controls[0].controller_and_position(), ("Keypad", 0));
		assert_eq!(layout.controls[1].controller_and_position(), ("Keypad", 2));
		assert_eq!(layout.controls[2].controller_and_position(), ("Encoder", 0));
	}

	#[test]
	fn ignores_future_layout_version_with_incompatible_schema_and_malformed_v1() {
		let future_schema = r#"{
			"id": "dev-future",
			"name": "Future Deck",
			"rows": 2,
			"columns": 5,
			"encoders": 2,
			"type": 7,
			"layoutVersion": 2,
			"layout": {
				"canvas": { "width": "800mm", "height": "480mm" },
				"layers": [
					{ "shape": "polygon", "points": [[0, 0], [100, 0], [50, 100]] }
				]
			}
		}"#;
		let desc = DeviceDescriptor::from(serde_json::from_str::<DeviceRegistration>(future_schema).unwrap());
		assert_eq!(desc.id, "dev-future");
		assert_eq!(desc.rows, 2);
		assert_eq!(desc.columns, 5);
		assert!(desc.layout.is_none());
		assert!(desc.layout_version.is_none());

		let string_version = r#"{
			"id": "dev-string-ver",
			"name": "Future Deck",
			"rows": 2,
			"columns": 5,
			"encoders": 0,
			"type": 0,
			"layoutVersion": "2.0",
			"layout": { "unexpected": true }
		}"#;
		let desc = DeviceDescriptor::from(serde_json::from_str::<DeviceRegistration>(string_version).unwrap());
		assert_eq!(desc.id, "dev-string-ver");
		assert!(desc.layout.is_none());
		assert!(desc.layout_version.is_none());

		let malformed_v1 = r#"{
			"id": "dev-malformed",
			"name": "Malformed Deck",
			"rows": 2,
			"columns": 5,
			"encoders": 0,
			"type": 0,
			"layoutVersion": 1,
			"layout": {
				"canvas": { "width": 800, "height": 480 },
				"controls": [
					{ "controller": "Keypad", "position": 0, "shape": "triangle", "x": 0, "y": 0 }
				]
			}
		}"#;
		let desc = DeviceDescriptor::from(serde_json::from_str::<DeviceRegistration>(malformed_v1).unwrap());
		assert_eq!(desc.id, "dev-malformed");
		assert!(desc.layout.is_none());
		assert!(desc.layout_version.is_none());
	}

	#[test]
	fn validates_canvas_bounds_and_surface_references() {
		let json = r#"{
			"id": "dev-bounds",
			"name": "Bounds Test",
			"rows": 2,
			"columns": 3,
			"encoders": 2,
			"touchpoints": 0,
			"infobars": 0,
			"type": 7,
			"layoutVersion": 1,
			"layout": {
				"canvas": { "width": 400, "height": 200, "unit": "px" },
				"surfaces": [
					{ "id": "", "kind": "display", "x": 0, "y": 0, "width": 100, "height": 100 },
					{ "id": "overflow", "kind": "display", "x": 350, "y": 0, "width": 100, "height": 100 },
					{ "id": "keys", "kind": "display", "x": 0, "y": 0, "width": 400, "height": 120 },
					{ "id": "keys", "kind": "touchstrip", "x": 0, "y": 120, "width": 400, "height": 80 }
				],
				"controls": [
					{ "controller": "Keypad", "position": 0, "shape": "rect", "x": 0, "y": 0, "width": 100, "height": 100, "surface": "keys" },
					{ "controller": "Keypad", "position": 1, "shape": "rect", "x": 350, "y": 0, "width": 100, "height": 100, "surface": "keys" },
					{ "controller": "Keypad", "position": 2, "shape": "rect", "x": 110, "y": 10, "width": 80, "height": 80, "surface": "missing" },
					{ "controller": "Keypad", "position": 3, "shape": "rect", "x": 200, "y": 10, "width": 80, "height": 80, "surface": "overflow" },
					{ "controller": "Encoder", "position": 0, "shape": "circle", "cx": 15, "cy": 150, "r": 20 },
					{ "controller": "Encoder", "position": 1, "shape": "circle", "cx": 385, "cy": 150, "r": 20 },
					{ "controller": "Keypad", "position": 4, "shape": "circle", "cx": 360, "cy": 160, "r": 40 }
				]
			}
		}"#;
		let desc = DeviceDescriptor::from(serde_json::from_str::<DeviceRegistration>(json).unwrap());
		let layout = desc.layout.expect("valid in-canvas controls should remain");

		// Only the first valid "keys" surface should remain (empty, overflowing, and duplicate IDs dropped).
		assert_eq!(layout.surfaces.len(), 1);
		assert_eq!(layout.surfaces[0].id, "keys");
		assert_eq!(layout.surfaces[0].kind, Some(DeviceLayoutSurfaceKind::Display));

		// Kept: Keypad 0 (valid + valid surface), Keypad 2 & 3 (valid + dangling surface cleared), Keypad 4 (circle exactly touching edge).
		// Dropped: Keypad 1 (rect x+w=450 > 400), Encoder 0 (circle cx=15 < r=20), Encoder 1 (circle cx+r=405 > 400).
		assert_eq!(layout.controls.len(), 4);
		assert_eq!(layout.controls[0].controller_and_position(), ("Keypad", 0));
		assert_eq!(layout.controls[1].controller_and_position(), ("Keypad", 2));
		assert_eq!(layout.controls[2].controller_and_position(), ("Keypad", 3));
		assert_eq!(layout.controls[3].controller_and_position(), ("Keypad", 4));

		fn surface_of(c: &DeviceLayoutControl) -> Option<&str> {
			match c {
				DeviceLayoutControl::Rect { surface, .. } | DeviceLayoutControl::Circle { surface, .. } => surface.as_deref(),
			}
		}
		assert_eq!(surface_of(&layout.controls[0]), Some("keys"));
		assert_eq!(surface_of(&layout.controls[1]), None);
		assert_eq!(surface_of(&layout.controls[2]), None);
		assert_eq!(surface_of(&layout.controls[3]), None);
	}

	#[test]
	fn inbound_register_device_handles_v1_future_version_and_legacy_serialization() {
		use crate::events::inbound::InboundEventType;

		let v1_event = r#"{
			"event": "registerDevice",
			"payload": {
				"id": "dev-ws-v1",
				"name": "WS V1",
				"rows": 1,
				"columns": 2,
				"encoders": 0,
				"type": 0,
				"layoutVersion": 1,
				"layout": {
					"canvas": { "width": 200, "height": 100 },
					"controls": [
						{ "controller": "Keypad", "position": 0, "shape": "rect", "x": 0, "y": 0, "width": 100, "height": 100 }
					]
				}
			}
		}"#;
		let InboundEventType::RegisterDevice(v1) = serde_json::from_str::<InboundEventType>(v1_event).unwrap() else {
			panic!("expected RegisterDevice");
		};
		let desc = DeviceDescriptor::from(v1.payload);
		assert_eq!(desc.layout_version, Some(DEVICE_LAYOUT_VERSION));
		assert!(desc.layout.is_some());

		let v2_event = r#"{
			"event": "registerDevice",
			"payload": {
				"id": "dev-ws-v2",
				"name": "WS V2",
				"rows": 2,
				"columns": 5,
				"encoders": 0,
				"type": 0,
				"layoutVersion": 2,
				"layout": {
					"canvas": { "width": "800mm", "height": "480mm" },
					"controls": [{ "shape": "polygon", "points": [[0, 0], [10, 0], [10, 10]] }]
				}
			}
		}"#;
		let InboundEventType::RegisterDevice(v2) = serde_json::from_str::<InboundEventType>(v2_event).unwrap() else {
			panic!("expected RegisterDevice");
		};
		let desc = DeviceDescriptor::from(v2.payload);
		assert_eq!(desc.id, "dev-ws-v2");
		assert!(desc.layout.is_none());
		assert!(desc.layout_version.is_none());

		let serialised = serde_json::to_value(&desc).unwrap();
		assert!(serialised.get("layoutVersion").is_none());
		assert!(serialised.get("layout").is_none());
	}
}
