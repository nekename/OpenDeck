export const ACTION_LIST_WIDTH_KEY = "opendeck.panel.actionListWidth";
export const INSPECTOR_HEIGHT_KEY = "opendeck.panel.propertyInspectorHeight";

export const DEFAULT_ACTION_LIST_WIDTH = 288;
export const MIN_ACTION_LIST_WIDTH = 180;
export const MIN_MAIN_PANEL_WIDTH = 400;

export const DEFAULT_INSPECTOR_HEIGHT = 256;
export const MIN_INSPECTOR_HEIGHT = 120;
export const MIN_DEVICE_AREA_HEIGHT = 200;

export function clamp(value: number, min: number, max: number): number {
	return Math.min(Math.max(value, min), max);
}

export function maxActionListWidth(viewportWidth: number): number {
	return Math.max(MIN_ACTION_LIST_WIDTH, Math.min(Math.floor(viewportWidth * 0.6), viewportWidth - MIN_MAIN_PANEL_WIDTH));
}

export function maxInspectorHeight(viewportHeight: number): number {
	return Math.max(MIN_INSPECTOR_HEIGHT, viewportHeight - MIN_DEVICE_AREA_HEIGHT);
}

export function loadPanelSize(key: string, fallback: number): number {
	try {
		const raw = globalThis.localStorage?.getItem(key);
		if (raw == null) return fallback;
		const parsed = Number(raw);
		return Number.isFinite(parsed) && parsed > 0 ? parsed : fallback;
	} catch {
		return fallback;
	}
}

export function savePanelSize(key: string, value: number): void {
	try {
		globalThis.localStorage?.setItem(key, String(Math.round(value)));
	} catch {
		// Ignore storage errors (e.g. restricted webview storage).
	}
}

export function resetPanelSize(key: string): void {
	try {
		globalThis.localStorage?.removeItem(key);
	} catch {
		// Ignore storage errors (e.g. restricted webview storage).
	}
}
