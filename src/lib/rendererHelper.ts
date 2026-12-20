import type { ActionState } from "./ActionState.ts";
import type { Context } from "./Context.ts";

import { getWebserverUrl } from "./ports.ts";

import { invoke } from "@tauri-apps/api/core";

function decodePercentTolerant(input: string): string {
	return input.replace(/(?:%[0-9A-Fa-f]{2})+/g, (seq) => {
		try {
			return decodeURIComponent(seq);
		} catch {
			return seq;
		}
	});
}

function ensureSvgXmlns(svg: string): string {
	let i = 0;
	while (i < svg.length) {
		while (i < svg.length && /\s/.test(svg[i])) i++;
		if (svg.startsWith("<!--", i)) {
			const end = svg.indexOf("-->", i + 4);
			if (end === -1) return svg;
			i = end + 3;
		} else if (svg.startsWith("<?", i)) {
			const end = svg.indexOf("?>", i + 2);
			if (end === -1) return svg;
			i = end + 2;
		} else if (svg.slice(i, i + 9).toLowerCase() === "<!doctype") {
			const end = svg.indexOf(">", i + 9);
			if (end === -1) return svg;
			i = end + 1;
		} else {
			break;
		}
	}

	if (svg.slice(i, i + 4).toLowerCase() !== "<svg") return svg;
	const afterTag = i + 4;
	if (afterTag >= svg.length || !/[\s>/]/.test(svg[afterTag])) return svg;

	let quote: string | null = null;
	let tagEnd = -1;
	for (let j = afterTag; j < svg.length; j++) {
		const ch = svg[j];
		if (quote) {
			if (ch === quote) quote = null;
		} else if (ch === '"' || ch === "'") {
			quote = ch;
		} else if (ch === ">") {
			tagEnd = j;
			break;
		}
	}
	if (tagEnd === -1) return svg;

	const attrs = svg.slice(afterTag, tagEnd);
	// Check for unquoted default xmlns attribute (allowing optional whitespace around '=')
	let hasXmlns = false;
	quote = null;
	for (let k = 0; k < attrs.length; k++) {
		const ch = attrs[k];
		if (quote) {
			if (ch === quote) quote = null;
			continue;
		}
		if (ch === '"' || ch === "'") {
			quote = ch;
			continue;
		}
		const atBoundary = k === 0 || /\s/.test(attrs[k - 1]);
		if (atBoundary && attrs.slice(k, k + 5).toLowerCase() === "xmlns") {
			let m = k + 5;
			while (m < attrs.length && /\s/.test(attrs[m])) m++;
			if (attrs[m] === "=") {
				hasXmlns = true;
				break;
			}
		}
	}
	if (hasXmlns) return svg;

	return svg.slice(0, afterTag) + ' xmlns="http://www.w3.org/2000/svg"' + svg.slice(afterTag);
}

export function getImage(image: string | undefined, fallback: string | undefined): string {
	if (!image) return fallback ? getImage(fallback, undefined) : "/alert.png";
	if (image.startsWith("opendeck/")) return image.replace("opendeck", "");
	if (!/^data:/i.test(image)) return getWebserverUrl(image);

	const commaIdx = image.indexOf(",");
	if (commaIdx !== -1) {
		const meta = image.slice(5, commaIdx);
		const payload = image.slice(commaIdx + 1);
		const tokens = meta.split(";").map((t) => t.trim().toLowerCase());
		const mediaType = tokens[0] ?? "";
		const isBase64 = tokens.slice(1).includes("base64");

		if (mediaType === "image/svg+xml" && !isBase64) {
			const svg = ensureSvgXmlns(decodePercentTolerant(payload.replace(/;$/, "")));
			return "data:image/svg+xml," + encodeURIComponent(svg);
		}
		if (isBase64) {
			const base64Mime = /^image\/(apng|avif|gif|jpeg|png|svg\+xml|webp|bmp|x-icon|tiff)$/i;
			const base64Body = /^([A-Za-z0-9+/]+={0,2})?/;
			if (base64Mime.test(mediaType)) {
				const matched = base64Body.exec(payload)?.[0] ?? "";
				if (!matched) return fallback ? getImage(fallback, undefined) : "/alert.png";
				return `data:${mediaType};base64,${matched}`;
			}
		}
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

	if (active && slotContext) setTimeout(async () => await invoke("update_image", { context: slotContext, image: canvas.toDataURL("image/jpeg") }), 10);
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

	return canvas.toDataURL();
}
