import { invoke } from "@tauri-apps/api/core";

export type AnimationFrame = {
	/** PNG data URL of the frame. */
	image: string;
	/** How long the frame should be displayed for, in milliseconds. */
	delay: number;
};

const MAX_CACHED = 32;
const cache = new Map<string, Promise<AnimationFrame[] | null>>();

/** Whether an image source may be an animated GIF, so that only likely candidates are sent to the backend to be decoded. */
function mayBeAnimated(source: string | null | undefined): source is string {
	if (!source) return false;
	const trimmed = source.trim();
	if (trimmed.startsWith("data:")) return trimmed.slice(5, 14).toLowerCase() == "image/gif";
	return trimmed.split("?")[0].toLowerCase().endsWith(".gif");
}

/** Get the decoded frames of an animated image, or `null` if the image is not animated. */
export function getAnimationFrames(source: string | null | undefined): Promise<AnimationFrame[] | null> {
	if (!mayBeAnimated(source)) return Promise.resolve(null);

	let frames = cache.get(source);
	if (frames) {
		// Move the entry to the end so that the least recently used entry is evicted first.
		cache.delete(source);
		cache.set(source, frames);
		return frames;
	}

	frames = invoke<AnimationFrame[] | null>("decode_animated_image", { source }).catch((error) => {
		console.error(error);
		return null;
	});
	cache.set(source, frames);
	if (cache.size > MAX_CACHED) cache.delete(cache.keys().next().value!);
	return frames;
}
