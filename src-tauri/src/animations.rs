//! Playback of animated images.
//!
//! For keys and infobars, the frontend renders every frame of an animation once and hands them all over.
//! Encoders are rendered from their layout, so their frames are rendered here from a snapshot of the layout,
//! redrawing only the icon for each frame. Frames are then written to the device on a timer, which keeps
//! animations playing regardless of whether the frontend window is visible.

use crate::device_sleep::is_device_sleeping;
use crate::elgato::PreparedImages;
use crate::events::frontend::images::{AnimationFrame, decoded_frames};
use crate::shared::Context;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use streamdeck_strip_render::strip_renderer::StripRenderer;
use tokio::task::AbortHandle;
use tokio::time::Instant;

/// Animations are keyed by device, controller and position, as only one image can be shown in a slot at a time.
type SlotKey = (String, String, u8);

struct Playback {
	/// Incremented every time playback in the slot starts or stops, so that an animation which finishes
	/// preparing after it was superseded does not start playing.
	generation: u64,
	task: Option<AbortHandle>,
	/// For encoders, the source of the animated icon and the snapshot of the layout it is drawn onto,
	/// which is replaced when anything else about the encoder changes, without restarting the animation.
	encoder: Option<(String, Arc<Mutex<StripRenderer>>)>,
}

static PLAYBACKS: LazyLock<Mutex<HashMap<SlotKey, Playback>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn slot_key(context: &Context) -> SlotKey {
	(context.device.clone(), context.controller.clone(), context.position)
}

/// Stop any animation in a slot, returning the new generation of the slot.
fn supersede(key: SlotKey) -> u64 {
	let mut playbacks = PLAYBACKS.lock().unwrap();
	let playback = playbacks.entry(key).or_insert(Playback {
		generation: 0,
		task: None,
		encoder: None,
	});
	if let Some(task) = playback.task.take() {
		task.abort();
	}
	playback.encoder = None;
	playback.generation += 1;
	playback.generation
}

/// Stop any animation playing in a slot.
pub fn stop(context: &Context) {
	supersede(slot_key(context));
}

/// Stop all animations playing on a device.
pub fn stop_device(device: &str) {
	PLAYBACKS.lock().unwrap().retain(|(id, _, _), playback| {
		if id != device {
			return true;
		}
		if let Some(task) = playback.task.take() {
			task.abort();
		}
		playback.encoder = None;
		// Keep the entry so that its generation still supersedes animations that are being prepared.
		playback.generation += 1;
		true
	});
}

/// Frames in whichever form is cheapest to write repeatedly to the device.
enum Frames {
	Prepared(PreparedImages),
	/// Data URLs, written in the same way as static images.
	DataUrls(Vec<String>),
	/// Animated icon frames, drawn onto a snapshot of an encoder's layout.
	Encoder(Arc<Vec<AnimationFrame>>, Arc<Mutex<StripRenderer>>),
}

/// Write one frame, returning `false` if playback should stop, e.g. because the device was disconnected.
async fn write_frame(context: &Context, frames: &Frames, index: usize) -> bool {
	let written = match frames {
		Frames::Prepared(PreparedImages::Key(frames)) => crate::elgato::write_key_image(&context.device, context.position, &frames[index]).await,
		Frames::Prepared(PreparedImages::Infobar(frames)) => crate::elgato::write_infobar_image(&context.device, &frames[index]).await,
		Frames::Prepared(PreparedImages::Unanimated) => Ok(false),
		Frames::DataUrls(frames) => crate::events::outbound::devices::write_image(context.clone(), Some(frames[index].clone())).await.map(|_| true),
		Frames::Encoder(icons, renderer) => {
			let image = {
				let mut renderer = renderer.lock().unwrap();
				renderer.set_icon_override(Some(icons[index].image.clone()));
				image::DynamicImage::ImageRgba8(renderer.get_image())
			};
			crate::events::outbound::devices::write_encoder_image(context, image).await
		}
	};
	match written {
		Ok(written) => written,
		Err(error) => {
			log::warn!("Failed to write animation frame: {error}");
			false
		}
	}
}

/// Start playing frames in a slot, unless the slot has been updated since `generation`.
fn start(key: SlotKey, generation: u64, context: Context, frames: Frames, delays: Vec<Duration>, encoder: Option<(String, Arc<Mutex<StripRenderer>>)>) {
	let mut playbacks = PLAYBACKS.lock().unwrap();
	let Some(playback) = playbacks.get_mut(&key) else { return };
	if playback.generation != generation {
		return;
	}

	let task = tokio::spawn(async move {
		let mut next = Instant::now();
		loop {
			for (index, delay) in delays.iter().enumerate() {
				if !is_device_sleeping(&context.device) && !write_frame(&context, &frames, index).await {
					return;
				}

				next += *delay;
				// If playback fell behind, e.g. because the computer was suspended, continue from now rather than rushing to catch up.
				let now = Instant::now();
				if next < now {
					next = now;
				}
				tokio::time::sleep_until(next).await;
			}
		}
	});
	playback.task = Some(task.abort_handle());
	playback.encoder = encoder;
}

/// Whether a slot is a touchpoint, which only displays a single colour and so is not animated.
fn is_touchpoint(context: &Context) -> bool {
	context.controller == "Keypad"
		&& crate::shared::DEVICES
			.get(&context.device)
			.is_some_and(|device| u16::from(context.position) >= u16::from(device.rows) * u16::from(device.columns))
}

/// Play an animation in a key or infobar slot, replacing whatever is currently shown there.
/// `frames` are data URLs of fully rendered frames, each with how long to display it for.
pub async fn play(context: Context, frames: Vec<(String, Duration)>) -> Result<(), anyhow::Error> {
	let key = slot_key(&context);
	let generation = supersede(key.clone());
	if frames.is_empty() {
		return Ok(());
	}
	if is_touchpoint(&context) {
		// Show the first frame as a static image instead.
		return crate::events::outbound::devices::write_image(context, frames.into_iter().next().map(|(image, _)| image)).await;
	}

	let (images, delays): (Vec<String>, Vec<Duration>) = frames.into_iter().unzip();
	let frames = match crate::elgato::prepare_images(&context, &images).await {
		Some(Ok(PreparedImages::Unanimated)) => {
			// Show the first frame as a static image instead.
			return crate::events::outbound::devices::write_image(context, images.into_iter().next()).await;
		}
		Some(prepared) => Frames::Prepared(prepared?),
		None => Frames::DataUrls(images),
	};

	start(key, generation, context, frames, delays, None);
	Ok(())
}

/// Animate the icon of an encoder if it is animated, returning `false` if it is not.
/// If the same icon is already animating, only the snapshot of the layout is updated, so that e.g. feedback from the plugin
/// is shown without restarting the animation.
pub async fn play_encoder(context: &Context) -> Result<bool, anyhow::Error> {
	let Some(snapshot) = crate::encoder_layouts::snapshot_encoder_renderer(context).await? else {
		return Ok(false);
	};
	let source = snapshot.icon_source;
	let Some(icons) = decoded_frames(&source).await? else { return Ok(false) };

	let key = slot_key(context);
	{
		let playbacks = PLAYBACKS.lock().unwrap();
		if let Some(Playback {
			task: Some(task),
			encoder: Some((playing, renderer)),
			..
		}) = playbacks.get(&key)
			&& *playing == source
			&& !task.is_finished()
		{
			*renderer.lock().unwrap() = snapshot.renderer;
			return Ok(true);
		}
	}

	let generation = supersede(key.clone());
	let renderer = Arc::new(Mutex::new(snapshot.renderer));
	let delays = icons.iter().map(|frame| Duration::from_millis(frame.delay.into())).collect();
	let frames = Frames::Encoder(icons, renderer.clone());
	start(key, generation, context.clone(), frames, delays, Some((source, renderer)));
	Ok(true)
}
