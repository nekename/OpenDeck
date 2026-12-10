import type { DeviceDescriptor, DeviceLayout, DeviceLayoutControl, DeviceLayoutSurface } from "$lib/DeviceInfo";
import { SUPPORTED_DEVICE_LAYOUT_VERSION } from "$lib/DeviceInfo";

const LEGACY_LAYOUT_CELL_SIZE_PX = 132;

export type NormalizedControlRect = {
	controller: string;
	position: number;
	x: number;
	y: number;
	width: number;
	height: number;
	pixelWidth: number;
	pixelHeight: number;
};

export function isValidDeviceLayout(value: unknown): value is DeviceLayout {
	if (!value || typeof value !== "object") return false;
	const candidate = value as DeviceLayout;
	return (
		Number.isFinite(candidate.canvas?.width) &&
		Number.isFinite(candidate.canvas?.height) &&
		candidate.canvas.width > 0 &&
		candidate.canvas.height > 0 &&
		Array.isArray(candidate.controls)
	);
}

export function getExplicitLayout(device: DeviceDescriptor): DeviceLayout | undefined {
	if (device.layoutVersion == SUPPORTED_DEVICE_LAYOUT_VERSION && isValidDeviceLayout(device.layout)) {
		return device.layout;
	}
	return undefined;
}

export function isTouchStripSurface(surface: DeviceLayoutSurface | undefined): boolean {
	return surface?.kind == "touchstrip" || surface?.kind == "touchpanel";
}

export function getControlBounds(control: DeviceLayoutControl): { x: number; y: number; width: number; height: number } {
	if (control.shape == "circle") {
		return {
			x: control.cx - control.r,
			y: control.cy - control.r,
			width: control.r * 2,
			height: control.r * 2,
		};
	}
	return {
		x: control.x,
		y: control.y,
		width: control.width,
		height: control.height,
	};
}

export function getDeviceCanvasSize(device: DeviceDescriptor) {
	const layout = getExplicitLayout(device);
	if (layout) {
		return {
			width: layout.canvas.width,
			height: layout.canvas.height,
		};
	}

	const columns = Math.max(device.columns, device.encoders, device.touchpoints, 1);
	const rows = device.rows + Math.min(device.encoders, 1) + Math.min(device.touchpoints + device.infobars, 1);
	return {
		width: columns * LEGACY_LAYOUT_CELL_SIZE_PX,
		height: Math.max(rows, 1) * LEGACY_LAYOUT_CELL_SIZE_PX,
	};
}

export function getNormalizedControlRects(device: DeviceDescriptor, bezelGapRatio: number = 0.2): NormalizedControlRect[] {
	const layout = getExplicitLayout(device);
	if (layout) {
		const cw = layout.canvas.width;
		const ch = layout.canvas.height;
		return layout.controls
			.filter((control) => control.controller == "Keypad" || control.controller == "Encoder" || control.controller == "Infobar")
			.map((control) => {
				const bounds = getControlBounds(control);
				const defaultPx = control.controller == "Encoder" ? { w: 200, h: 100 } : control.controller == "Infobar" ? { w: 248, h: 58 } : { w: 144, h: 144 };
				return {
					controller: control.controller,
					position: control.position,
					x: Math.max(0, Math.min(1, bounds.x / cw)),
					y: Math.max(0, Math.min(1, bounds.y / ch)),
					width: Math.max(0, Math.min(1, bounds.width / cw)),
					height: Math.max(0, Math.min(1, bounds.height / ch)),
					pixelWidth: control.pixelWidth ?? defaultPx.w,
					pixelHeight: control.pixelHeight ?? defaultPx.h,
				};
			})
			.filter((rect) => rect.width > 0 && rect.height > 0);
	}

	const gap = Math.max(0, Math.min(1, bezelGapRatio));
	const cols = Math.max(device.columns, 1);
	const rows = Math.max(device.rows, 0);
	const hasEncoders = device.encoders > 0;
	const encoderHeight = hasEncoders ? 0.85 : 0;
	const totalWidth = cols + Math.max(cols - 1, 0) * gap;
	const totalHeight = Math.max(rows + Math.max(rows - 1, 0) * gap + (hasEncoders ? (rows > 0 ? gap : 0) + encoderHeight : 0), 1);

	const rects: NormalizedControlRect[] = [];
	for (let r = 0; r < rows; r++) {
		for (let c = 0; c < device.columns; c++) {
			rects.push({
				controller: "Keypad",
				position: r * device.columns + c,
				x: (c * (1 + gap)) / totalWidth,
				y: (r * (1 + gap)) / totalHeight,
				width: 1 / totalWidth,
				height: 1 / totalHeight,
				pixelWidth: 144,
				pixelHeight: 144,
			});
		}
	}

	if (hasEncoders) {
		const stripY = (rows * (1 + gap)) / totalHeight;
		const segWidth = 1 / device.encoders;
		for (let i = 0; i < device.encoders; i++) {
			rects.push({
				controller: "Encoder",
				position: i,
				x: i * segWidth,
				y: stripY,
				width: segWidth,
				height: encoderHeight / totalHeight,
				pixelWidth: 200,
				pixelHeight: 100,
			});
		}
	}

	return rects;
}
