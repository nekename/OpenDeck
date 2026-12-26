import type { ActionState } from "./ActionState.ts";
import type { Context } from "./Context.ts";

import { getWebserverUrl } from "./ports.ts";

import { invoke } from "@tauri-apps/api/core";

const PNG_SIGNATURE = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10]);
const PNG_CRC_TABLE = (() => {
	const table = new Uint32Array(256);
	for (let n = 0; n < 256; n++) {
		let c = n;
		for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
		table[n] = c >>> 0;
	}
	return table;
})();

function pngCrc32(bytes: Uint8Array): number {
	let crc = 0xffffffff;
	for (let i = 0; i < bytes.length; i++) crc = PNG_CRC_TABLE[(crc ^ bytes[i]) & 0xff] ^ (crc >>> 8);
	return (crc ^ 0xffffffff) >>> 0;
}

function pngChunk(type: string, data: Uint8Array): Uint8Array {
	const typeBytes = new TextEncoder().encode(type);
	const chunk = new Uint8Array(12 + data.length);
	const view = new DataView(chunk.buffer);
	view.setUint32(0, data.length, false);
	chunk.set(typeBytes, 4);
	chunk.set(data, 8);
	view.setUint32(8 + data.length, pngCrc32(chunk.subarray(4, 8 + data.length)), false);
	return chunk;
}

function concatBytes(parts: Uint8Array[]): Uint8Array {
	const out = new Uint8Array(parts.reduce((total, part) => total + part.length, 0));
	let offset = 0;
	for (const part of parts) {
		out.set(part, offset);
		offset += part.length;
	}
	return out;
}

/**
 * Encode a canvas as a PNG data URL using only getImageData + JS zlib/PNG framing.
 * On macOS 27, WKWebView can return "data:," from canvas.toDataURL() and null from
 * canvas.toBlob() even though the canvas is visible and getImageData() works.
 */
function encodeCanvasPng(canvas: HTMLCanvasElement): string {
	const context = canvas.getContext("2d");
	const width = canvas.width;
	const height = canvas.height;
	if (!context || width <= 0 || height <= 0) return "data:,";

	const rgba = context.getImageData(0, 0, width, height).data;
	const rowLength = 1 + width * 4;
	const raw = new Uint8Array(rowLength * height);
	for (let y = 0; y < height; y++) {
		raw[y * rowLength] = 0;
		raw.set(rgba.subarray(y * width * 4, (y + 1) * width * 4), y * rowLength + 1);
	}

	// zlib stream with stored (uncompressed) deflate blocks.
	const parts: Uint8Array[] = [new Uint8Array([0x78, 0x01])];
	for (let offset = 0; offset < raw.length; offset += 65535) {
		const length = Math.min(65535, raw.length - offset);
		const block = new Uint8Array(5 + length);
		block[0] = offset + length >= raw.length ? 1 : 0;
		block[1] = length & 0xff;
		block[2] = (length >>> 8) & 0xff;
		block[3] = ~length & 0xff;
		block[4] = (~length >>> 8) & 0xff;
		block.set(raw.subarray(offset, offset + length), 5);
		parts.push(block);
	}
	let adlerA = 1;
	let adlerB = 0;
	for (let i = 0; i < raw.length; i++) {
		adlerA = (adlerA + raw[i]) % 65521;
		adlerB = (adlerB + adlerA) % 65521;
	}
	parts.push(new Uint8Array([(adlerB >>> 8) & 0xff, adlerB & 0xff, (adlerA >>> 8) & 0xff, adlerA & 0xff]));

	const ihdr = new Uint8Array(13);
	const ihdrView = new DataView(ihdr.buffer);
	ihdrView.setUint32(0, width, false);
	ihdrView.setUint32(4, height, false);
	ihdr[8] = 8; // bit depth
	ihdr[9] = 6; // colour type RGBA
	ihdr[10] = 0;
	ihdr[11] = 0;
	ihdr[12] = 0;

	const png = concatBytes([PNG_SIGNATURE, pngChunk("IHDR", ihdr), pngChunk("IDAT", concatBytes(parts)), pngChunk("IEND", new Uint8Array(0))]);
	let binary = "";
	for (let offset = 0; offset < png.length; offset += 0x8000) {
		const slice = png.subarray(offset, Math.min(offset + 0x8000, png.length));
		for (let i = 0; i < slice.length; i++) binary += String.fromCharCode(slice[i]);
	}
	return "data:image/png;base64," + btoa(binary);
}

function hasValidDataUrlPayload(dataUrl: string): boolean {
	if (!dataUrl || !dataUrl.startsWith("data:")) return false;
	const commaIndex = dataUrl.indexOf(",");
	if (commaIndex === -1) return false;
	return dataUrl.slice(commaIndex + 1).trim().length > 0;
}

export function canvasToDataURL(canvas: HTMLCanvasElement, type: string = "image/png"): string {
	let result = "";
	try {
		result = canvas.toDataURL(type);
	} catch {
		/* fall through to the manual encoder */
	}
	if (!hasValidDataUrlPayload(result)) result = encodeCanvasPng(canvas);
	return result;
}

export function getImage(image: string | undefined, fallback: string | undefined): string {
	if (!image) return fallback ? getImage(fallback, undefined) : "/alert.png";
	if (image.startsWith("opendeck/")) return image.replace("opendeck", "");
	if (!image.startsWith("data:")) return getWebserverUrl(image);
	const svgxmlre = /^data:image\/svg\+xml(?!.*?;base64.*?)(?:;[\w=-]*)*,(.+)/;
	const base64re = /^data:image\/(apng|avif|gif|jpeg|png|svg\+xml|webp|bmp|x-icon|tiff);base64,([A-Za-z0-9+/]+={0,2})?/;
	if (svgxmlre.test(image)) {
		let svg = (svgxmlre.exec(image) as RegExpExecArray)[1].replace(/\;$/, "");
		try {
			svg = decodeURIComponent(svg);
		} catch {
			// The SVG isn't percent-encoded and contains literal percent signs.
		}
		if (!svg.includes("http://www.w3.org/2000/svg")) svg = svg.replace("<svg", '<svg xmlns="http://www.w3.org/2000/svg"');
		image = "data:image/svg+xml," + encodeURIComponent(svg);
	}
	if (base64re.test(image)) {
		const exec = base64re.exec(image)!;
		if (!exec[2]) return fallback ? getImage(fallback, undefined) : "/alert.png";
		else image = exec[0];
	}
	return image;
}

export class CanvasLock {
	currentLock = Promise.resolve();
	async lock() {
		let unlockNext: () => void;
		const willLock = new Promise<void>((resolve) => (unlockNext = resolve));
		const previousLock = this.currentLock;
		this.currentLock = willLock;
		await previousLock;
		return unlockNext!;
	}
}

export async function renderImage(
	canvas: HTMLCanvasElement | null,
	slotContext: Context | null,
	state: ActionState,
	fallback: string | undefined,
	showOk: boolean,
	showAlert: boolean,
	processImage: boolean,
	active: boolean,
	pressed: boolean,
	rotation?: number,
) {
	// Create canvas
	let scale = 1;
	if (!canvas) {
		canvas = document.createElement("canvas");
		canvas.width = 144;
		canvas.height = 144;
	} else {
		// Use height for scale to handle rectangular infobar canvases
		scale = canvas.height / 144;
	}

	const context = canvas.getContext("2d");
	if (!context) return;

	context.save();
	if (rotation) {
		context.translate(canvas.width / 2, canvas.height / 2);
		context.rotate((rotation * Math.PI) / 180);
		context.translate(-canvas.width / 2, -canvas.height / 2);
	}

	try {
		// Load image
		const image = document.createElement("img");
		image.crossOrigin = "anonymous";
		const imageSource = state.image_override ?? state.image;
		image.src = processImage ? getImage(imageSource, fallback) : imageSource;
		if (image.src == undefined) return;
		await new Promise((resolve, reject) => {
			image.onload = resolve;
			image.onerror = reject;
		});

		context.clearRect(0, 0, canvas.width, canvas.height);

		// Draw background color
		if (!state.background_colour.startsWith("#000000")) {
			context.fillStyle = state.background_colour;
			context.fillRect(0, 0, canvas.width, canvas.height);
		}

		// Draw image
		context.imageSmoothingQuality = "high";
		const imageScale = Math.max(10, state.image_scale || 100) / 100;
		const xScaled = canvas.width * imageScale;
		const yScaled = canvas.height * imageScale;
		const xOffset = (canvas.width - xScaled) / 2;
		const yOffset = (canvas.height - yScaled) / 2;
		context.drawImage(image, xOffset, yOffset, xScaled, yScaled);
	} catch (error: any) {
		if (!(error instanceof Event)) console.error(error);
		context.clearRect(0, 0, canvas.width, canvas.height);
		showAlert = true;
	}

	// Draw text
	if (state.show) {
		const textSource = state.text_override || state.text;
		const size = state.size * 2 * scale;
		context.textAlign = "center";
		context.font =
			(state.style.includes("Bold") ? "bold " : "") + (state.style.includes("Italic") ? "italic " : "") + `${size}px "${state.family}", sans-serif`;
		context.fillStyle = state.colour;
		context.strokeStyle = state.stroke_colour;
		context.lineWidth = state.stroke_size * scale;
		context.textBaseline = "top";
		const x = canvas.width / 2;
		let y = canvas.height / 2 - size * textSource.split("\n").length * 0.5;
		switch (state.alignment) {
			case "top":
				y = context.lineWidth;
				break;
			case "bottom":
				y = canvas.height - size * textSource.split("\n").length - context.lineWidth;
				break;
		}
		for (const [index, line] of Object.entries(textSource.split("\n"))) {
			context.strokeText(line, x, y + size * parseInt(index));
			context.fillText(line, x, y + size * parseInt(index));
			if (state.underline) {
				const width = context.measureText(line).width;
				// Set to black for the outline, since it uses the same fill style info as the text colour.
				context.fillStyle = "black";
				context.fillRect(x - width / 2 - 3, y + size * parseInt(index) + size, width + 6, 9);
				// Reset to the user's choice of text colour.
				context.fillStyle = state.colour;
				context.fillRect(x - width / 2, y + size * parseInt(index) + size + 4, width, 3);
			}
		}
	}

	if (showOk) {
		const okImage = document.createElement("img");
		okImage.crossOrigin = "anonymous";
		okImage.src = "/ok.png";
		await new Promise((resolve) => {
			okImage.onload = resolve;
		});
		context.drawImage(okImage, 0, 0, canvas.width, canvas.height);
	}

	if (showAlert) {
		const alertImage = document.createElement("img");
		alertImage.crossOrigin = "anonymous";
		alertImage.src = "/alert.png";
		await new Promise((resolve) => {
			alertImage.onload = resolve;
		});
		context.drawImage(alertImage, 0, 0, canvas.width, canvas.height);
	}

	// Make the image smaller while the button is pressed.
	if (pressed) {
		const smallCanvas = document.createElement("canvas");
		smallCanvas.width = canvas.width;
		smallCanvas.height = canvas.height;
		const newContext = smallCanvas.getContext("2d");
		const margin = 0.1;
		if (newContext) {
			newContext.drawImage(canvas, canvas.width * margin, canvas.height * margin, canvas.width * (1 - margin * 2), canvas.height * (1 - margin * 2));
			context.resetTransform(); // rotate canvas back to original rotation
			context.clearRect(0, 0, canvas.width, canvas.height);
			context.drawImage(smallCanvas, 0, 0);
		}
	}

	context.restore();

	if (active && slotContext) setTimeout(async () => await invoke("update_image", { context: slotContext, image: canvasToDataURL(canvas, "image/jpeg") }), 10);
}

export async function resizeImage(source: string): Promise<string | undefined> {
	const canvas = document.createElement("canvas");
	canvas.width = 288;
	canvas.height = 288;
	const context = canvas.getContext("2d");
	if (!context) return;

	const image = document.createElement("img");
	image.crossOrigin = "anonymous";
	image.src = source;
	await new Promise((resolve) => (image.onload = resolve));

	let xOffset = 0,
		yOffset = 0;
	let xScaled = canvas.width,
		yScaled = canvas.height;
	if (image.width > image.height) {
		const ratio = image.height / image.width;
		yScaled = canvas.height * ratio;
		yOffset = (canvas.height - yScaled) / 2;
	} else if (image.width < image.height) {
		const ratio = image.width / image.height;
		xScaled = canvas.width * ratio;
		xOffset = (canvas.width - xScaled) / 2;
	}

	context.imageSmoothingQuality = "high";
	context.clearRect(0, 0, canvas.width, canvas.height);
	context.drawImage(image, xOffset, yOffset, xScaled, yScaled);

	return canvasToDataURL(canvas, "image/png");
}
