use crate::shared::{ActionInstance, Encoder, config_dir};
use crate::store::profiles::{acquire_locks_mut, get_slot_mut};

use std::path::{Path, PathBuf};

use anyhow::Context;
use image::imageops::overlay;
use image::{DynamicImage, Rgba, RgbaImage};
use log::{trace, warn};
use serde_json::{Map, Value};
use streamdeck_strip_render::layout::{LayoutItem, PixmapSource};
use streamdeck_strip_render::strip_renderer::StripRenderer;

pub async fn generate_encoder_image(context: &crate::shared::Context, fallback: &[u8]) -> Result<DynamicImage, anyhow::Error> {
	let mut locks = acquire_locks_mut().await;
	let slot = get_slot_mut(context, &mut locks).await?;

	// We need to borrow the encoder instance to render the image, so we'll take it, then give it back when we're done.
	let img = if let Some(instance) = slot {
		if let Some(mut encoder) = instance.action.encoder.take() {
			let result = get_encoder_image(&mut encoder, instance).context("Failed to render encoder image");
			instance.action.encoder = Some(encoder);
			Some(result?)
		} else {
			None
		}
	} else {
		None
	};
	drop(locks);

	match img {
		Some(img) => Ok(img),
		None => {
			// If we get here, this is either an Encoder action that doesn't have an Encoder config in the manifest, or we were
			// unable to locate the instance for this action. This realistically shouldn't happen, but if it does, we'll fall back
			// to rendering what was provided to this function call.
			trace!("No encoder instance / config found for action; using fallback image");

			let mut fallback_canvas = RgbaImage::from_pixel(200, 100, Rgba([0, 0, 0, 255]));
			let fallback_img = image::load_from_memory(fallback)
				.context("Failed to decode fallback image")?
				.resize(72, 72, image::imageops::FilterType::Nearest);

			overlay(&mut fallback_canvas, &fallback_img.to_rgba8(), 64, 14);

			Ok(DynamicImage::ImageRgba8(fallback_canvas))
		}
	}
}

fn get_encoder_image(encoder: &mut Encoder, instance: &ActionInstance) -> Result<DynamicImage, anyhow::Error> {
	let Some(renderer) = prepare_encoder_renderer(encoder, instance)? else {
		// Something's gone horribly wrong here; we should have a layout. Render a blank image.
		return Ok(DynamicImage::new_rgb8(200, 100));
	};
	Ok(DynamicImage::ImageRgba8(renderer.get_image()))
}

/// A copy of an encoder's renderer with the current state of its instance applied, so that its icon can be animated
/// without holding the profile locks, along with the image source currently shown as its icon.
pub struct EncoderSnapshot {
	pub renderer: StripRenderer,
	pub icon_source: String,
}

/// Take a snapshot of the renderer for an encoder slot, or `None` if the slot has no encoder layout or its icon is not animated.
pub async fn snapshot_encoder_renderer(context: &crate::shared::Context) -> Result<Option<EncoderSnapshot>, anyhow::Error> {
	let mut locks = acquire_locks_mut().await;
	let Some(instance) = get_slot_mut(context, &mut locks).await? else { return Ok(None) };
	let Some(mut encoder) = instance.action.encoder.take() else { return Ok(None) };

	let result = prepare_encoder_renderer(&mut encoder, instance).map(|renderer| {
		renderer.and_then(|renderer| {
			let state = &instance.states[instance.current_state as usize];
			let icon_source = match &state.image_override {
				Some(image_override) => Some(image_override.clone()),
				// The state image is only shown if the plugin has not set a different icon through feedback.
				None => match renderer.layout().item("icon") {
					Some(LayoutItem::Pixmap(icon)) => match &icon.value {
						// Paths to files in the plugin's folder are canonicalised when they are given to the layout.
						PixmapSource::File(path) if path == state.image.trim() || Path::new(state.image.trim()).canonicalize().is_ok_and(|image| image == Path::new(path)) => Some(state.image.clone()),
						PixmapSource::Bytes(_) if state.image.trim().starts_with("data:") => Some(state.image.clone()),
						_ => None,
					},
					_ => None,
				},
			};
			// Only copy the renderer if the icon may be animated, since this happens whenever the encoder is redrawn.
			icon_source.filter(|source| crate::events::frontend::images::may_be_gif(source)).map(|icon_source| EncoderSnapshot {
				renderer: renderer.clone(),
				icon_source,
			})
		})
	});
	instance.action.encoder = Some(encoder);
	result
}

/// Apply the current state of an instance to its encoder's renderer.
fn prepare_encoder_renderer<'a>(encoder: &'a mut Encoder, instance: &ActionInstance) -> Result<Option<&'a mut StripRenderer>, anyhow::Error> {
	let Some(ref mut renderer) = encoder.layout_parsed else {
		return Ok(None);
	};

	let path = config_dir().join("plugins").join(&instance.action.plugin);
	let path_canonical = path.canonicalize()?;

	let state_idx = instance.current_state as usize;

	// Override the title if it's set in the state.
	let override_title = {
		let t = instance.states[state_idx]
			.text_override
			.clone()
			.filter(|s| !s.is_empty())
			.unwrap_or_else(|| instance.states[state_idx].text.clone());
		(!t.is_empty()).then_some(t)
	};

	// Similar to the title, except for the rendered icon.
	let state_image = &instance.states[state_idx].image.trim();
	let override_icon = instance.states[state_idx].image_override.clone();

	// We need to do small item corrections here.
	let mut feedback = Map::new();
	let layout = renderer.layout();

	// If the layout doesn't have a title, fall back to the action title.
	if let Some(title) = layout.item("title")
		&& let LayoutItem::Text(title) = title
		&& title.value.as_deref().is_none_or(str::is_empty)
	{
		feedback.insert("title".to_string(), Value::String(instance.action.name.clone()));
	}

	// If the layout doesn't have an icon, fall back to the state image.
	if let Some(icon) = layout.item("icon")
		&& let LayoutItem::Pixmap(icon) = icon
		&& icon.value == PixmapSource::None
	{
		feedback.insert("icon".to_string(), Value::String(state_image.to_string()));
	}

	// Expand and sandbox every pixmap item's relative file path.
	for item in &layout.items {
		let LayoutItem::Pixmap(p) = item else { continue };
		let PixmapSource::File(v) = &p.value else { continue };
		if v.is_empty() {
			continue;
		}

		let resolved = {
			// We need to make sure this path isn't already canonical.
			let candidate = if Path::new(v).is_absolute() { PathBuf::from(v) } else { path.join(v) };
			match candidate.canonicalize() {
				Ok(resolved) if resolved.starts_with(&path_canonical) => resolved.to_string_lossy().into_owned(),
				Ok(resolved) => {
					warn!("Attempted to load image outside of base path: {resolved:?}");
					String::new()
				}
				Err(_) => {
					warn!("Unable to canonicalize path: {candidate:?}");
					String::new()
				}
			}
		};

		feedback.insert(item.key().to_string(), Value::String(resolved));
	}

	// Send changes to the renderer; note that the overrides are NOOP if they haven't changed.
	renderer.set_icon_override(override_icon);
	renderer.set_title_override(override_title);
	renderer.set_feedback(Value::Object(feedback))?;
	Ok(Some(renderer))
}
