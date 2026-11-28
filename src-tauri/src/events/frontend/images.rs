use super::Error;

use std::io::Cursor;
use std::path::Path;

use base64::Engine as _;
use image::{AnimationDecoder, DynamicImage, ImageFormat, RgbaImage, codecs::gif::GifDecoder, imageops::FilterType};
use serde::{Deserialize, Serialize};
use tauri::command;

/// Frames are scaled to fit within this size, matching static images chosen in the instance editor.
const MAX_FRAME_SIZE: u32 = 288;
/// Upper bound on the number of frames decoded from a single image, to bound memory usage.
const MAX_FRAMES: usize = 300;
/// Browsers play GIF frames with very short delays at 100ms, so do the same to match how the animation looks elsewhere.
const MIN_FRAME_DELAY_MS: u32 = 20;
const DEFAULT_FRAME_DELAY_MS: u32 = 100;

#[derive(Serialize, Deserialize)]
pub struct AnimationFrame {
	/// Data URL of the frame.
	image: String,
	/// How long the frame should be displayed for, in milliseconds.
	delay: u32,
}

/// Read the bytes of an image source if it may be an animated GIF.
async fn read_gif_source(source: &str) -> Result<Option<Vec<u8>>, anyhow::Error> {
	let source = source.trim();

	if let Some(rest) = source.strip_prefix("data:") {
		let Some((meta, data)) = rest.split_once(',') else { return Ok(None) };
		let mut parts = meta.split(';');
		if !parts.next().is_some_and(|mime| mime.eq_ignore_ascii_case("image/gif")) || !parts.any(|part| part == "base64") {
			return Ok(None);
		}
		return Ok(Some(base64::engine::general_purpose::STANDARD.decode(data)?));
	}

	let path = Path::new(source);
	if !path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("gif")) {
		return Ok(None);
	}

	// Mirror the webserver's restriction to the config directory to prevent unrestricted access to the filesystem.
	if !crate::store::get_settings().value.developer {
		let prefix = crate::shared::config_dir();
		let prefix = prefix.canonicalize().unwrap_or(prefix);
		if !path.canonicalize().is_ok_and(|path| path.starts_with(&prefix)) {
			return Ok(None);
		}
	}

	match tokio::fs::read(path).await {
		Ok(bytes) => Ok(Some(bytes)),
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
		Err(error) => Err(error.into()),
	}
}

/// Scale a frame to fit within `MAX_FRAME_SIZE` and centre it on a transparent square canvas,
/// so that it is not stretched when drawn onto a key.
fn fit_frame(frame: RgbaImage) -> RgbaImage {
	let mut image = DynamicImage::ImageRgba8(frame);
	if image.width() > MAX_FRAME_SIZE || image.height() > MAX_FRAME_SIZE {
		image = image.resize(MAX_FRAME_SIZE, MAX_FRAME_SIZE, FilterType::Triangle);
	}
	let image = image.into_rgba8();
	if image.width() == image.height() {
		return image;
	}

	let side = image.width().max(image.height());
	let mut square = RgbaImage::new(side, side);
	let x = (side - image.width()) / 2;
	let y = (side - image.height()) / 2;
	image::imageops::overlay(&mut square, &image, x.into(), y.into());
	square
}

/// Decode every frame of a GIF, returning `None` if it is not animated.
fn decode_gif_frames(bytes: Vec<u8>) -> Result<Option<Vec<AnimationFrame>>, anyhow::Error> {
	let decoder = GifDecoder::new(Cursor::new(bytes))?;
	let mut frames = Vec::new();

	for frame in decoder.into_frames().take(MAX_FRAMES) {
		let frame = frame?;

		let (numerator, denominator) = frame.delay().numer_denom_ms();
		let delay = numerator.checked_div(denominator).unwrap_or(0);
		let delay = if delay < MIN_FRAME_DELAY_MS { DEFAULT_FRAME_DELAY_MS } else { delay };

		let mut png = Vec::new();
		fit_frame(frame.into_buffer()).write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
		frames.push(AnimationFrame {
			image: format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&png)),
			delay,
		});
	}

	if frames.len() < 2 {
		return Ok(None);
	}
	Ok(Some(frames))
}

/// Decode the frames of an animated image so that the frontend can render each one onto a key.
/// `source` is an image as stored in an action state: either a data URL or a path to a file.
/// Returns `None` if the image is not animated.
#[command]
pub async fn decode_animated_image(source: String) -> Result<Option<Vec<AnimationFrame>>, Error> {
	let Some(bytes) = read_gif_source(&source).await? else { return Ok(None) };
	let frames = tokio::task::spawn_blocking(move || decode_gif_frames(bytes)).await.map_err(anyhow::Error::from)??;
	Ok(frames)
}

/// Play an animation in a slot. `frames` are fully rendered images of the slot, as would be passed to `update_image`.
#[command]
pub async fn update_animated_image(context: crate::shared::Context, frames: Vec<AnimationFrame>) {
	if Some(&context.profile) != crate::store::profiles::DEVICE_STORES.write().await.get_selected_profile(&context.device).ok().as_ref() {
		return;
	}

	let frames = frames.into_iter().map(|frame| (frame.image, std::time::Duration::from_millis(frame.delay.into()))).collect();
	if let Err(error) = crate::animations::play(context, frames).await {
		log::warn!("Failed to play animated image: {}", error);
	}
}
