import type { DeviceDescriptor, DeviceLayout, DeviceLayoutControl, DeviceLayoutSurface } from "$lib/DeviceInfo";
import { SUPPORTED_DEVICE_LAYOUT_VERSION } from "$lib/DeviceInfo";

const LEGACY_LAYOUT_CELL_SIZE_PX = 132;

export function isValidDeviceLayout(value: unknown): value is DeviceLayout {
	if (!value || typeof value !== "object") return false;
	const candidate = value as DeviceLayout;
	return (
		Number.isFinite(candidate.canvas?.width) &&
		Number.isFinite(candidate.canvas?.height) &&
		candidate.canvas.width > 0 &&
		candidate.canvas.height > 0 &&
		Array.isArray(candidate.controls) &&
		candidate.controls.length > 0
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
