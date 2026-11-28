//! Playback of animated key images.
//!
//! The frontend renders every frame of an animation once and hands them all over, and frames are then
//! written to the device on a timer here. This avoids re-rendering and re-encoding each frame, and keeps
//! animations playing regardless of whether the frontend window is visible.

use crate::device_sleep::is_device_sleeping;
use crate::shared::Context;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use tokio::task::AbortHandle;
use tokio::time::Instant;

/// Animations are keyed by device, controller and position, as only one image can be shown in a slot at a time.
type SlotKey = (String, String, u8);

struct Playback {
	/// Incremented every time playback in the slot starts or stops, so that an animation which finishes
	/// preparing after it was superseded does not start playing.
	generation: u64,
	task: Option<AbortHandle>,
}

static PLAYBACKS: LazyLock<Mutex<HashMap<SlotKey, Playback>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn slot_key(context: &Context) -> SlotKey {
	(context.device.clone(), context.controller.clone(), context.position)
}

/// Stop any animation in a slot, returning the new generation of the slot.
fn supersede(key: SlotKey) -> u64 {
	let mut playbacks = PLAYBACKS.lock().unwrap();
	let playback = playbacks.entry(key).or_insert(Playback { generation: 0, task: None });
	if let Some(task) = playback.task.take() {
		task.abort();
	}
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
		// Keep the entry so that its generation still supersedes animations that are being prepared.
		playback.generation += 1;
		true
	});
}

/// Frames in whichever form is cheapest to write repeatedly to the device.
enum Frames {
	/// Already converted to the native format of a key on a directly supported Elgato device.
	ElgatoKey(Vec<Vec<u8>>),
	/// Data URLs, written in the same way as static images.
	DataUrls(Vec<String>),
}

/// Play an animation in a slot, replacing whatever is currently shown there.
/// `frames` are data URLs of fully rendered frames, each with how long to display it for.
pub async fn play(context: Context, frames: Vec<(String, Duration)>) -> Result<(), anyhow::Error> {
	let key = slot_key(&context);
	let generation = supersede(key.clone());
	if frames.is_empty() {
		return Ok(());
	}

	let (images, delays): (Vec<String>, Vec<Duration>) = frames.into_iter().unzip();
	let frames = match crate::elgato::prepare_key_images(&context, &images).await {
		Some(prepared) => Frames::ElgatoKey(prepared?),
		None => Frames::DataUrls(images),
	};

	let mut playbacks = PLAYBACKS.lock().unwrap();
	let Some(playback) = playbacks.get_mut(&key) else { return Ok(()) };
	if playback.generation != generation {
		return Ok(());
	}

	let task = tokio::spawn(async move {
		let mut next = Instant::now();
		loop {
			for (index, delay) in delays.iter().enumerate() {
				if !is_device_sleeping(&context.device) {
					let written = match &frames {
						Frames::ElgatoKey(frames) => crate::elgato::write_key_image(&context.device, context.position, &frames[index]).await,
						Frames::DataUrls(frames) => crate::events::outbound::devices::write_image(context.clone(), Some(frames[index].clone())).await.map(|_| true),
					};
					match written {
						Ok(true) => {}
						// The device was disconnected.
						Ok(false) => return,
						Err(error) => {
							log::warn!("Failed to write animation frame: {error}");
							return;
						}
					}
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

	Ok(())
}
