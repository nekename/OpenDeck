<script lang="ts">
	import type { DeviceDescriptor } from "$lib/DeviceInfo";
	import type { Profile } from "$lib/Profile";
	import { getDeviceCanvasSize } from "$lib/deviceLayout";

	import { t } from "$lib/i18n";
	import { profileManager } from "$lib/singletons";

	import { invoke } from "@tauri-apps/api/core";
	import { listen } from "@tauri-apps/api/event";
	import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";

	export let devices: { [id: string]: DeviceDescriptor } = {};
	export let value: string;
	export let selectedProfiles: { [id: string]: Profile } = {};

	let registered: Record<string, string> = {};
	$: {
		if (!value || !devices[value]) value = Object.keys(devices).sort()[0];
		for (const [id, device] of Object.entries(devices)) {
			const slotSignature = `${device.rows}:${device.columns}:${device.encoders}:${device.touchpoints}:${device.infobars}`;
			if (!(id in registered)) {
				(async () => {
					let profile: Profile = await invoke("get_selected_profile", { device: device.id });
					selectedProfiles[id] = profile;
					await invoke("set_selected_profile", { device: id, id: profile.id });
				})();
				registered[id] = slotSignature;
			} else if (registered[id] != slotSignature) {
				(async () => {
					selectedProfiles[id] = await invoke("get_selected_profile", { device: device.id });
				})();
				registered[id] = slotSignature;
			}
		}
	}

	export function reloadProfiles() {
		registered = {};
	}

	listen("switch_profile", async ({ payload }: { payload: { device: string; profile: string } }) => {
		if (payload.device == value) {
			$profileManager?.setProfile(payload.profile);
		} else {
			await invoke("set_selected_profile", { device: payload.device, id: payload.profile });
			selectedProfiles[payload.device] = await invoke("get_selected_profile", { device: payload.device });
		}
	});

	let gotEvent = false;
	listen("devices", ({ payload }: { payload: { [id: string]: DeviceDescriptor } }) => {
		gotEvent = true;
		devices = payload;
	}).then(async () => {
		const current: { [id: string]: DeviceDescriptor } = await invoke("get_devices");
		if (!gotEvent) devices = current;
	});

	let buildInfo: string;
	(async () => (buildInfo = await invoke("get_build_info")))();
	const window = getCurrentWindow();

	$: {
		if (devices[value]) {
			const canvas = getDeviceCanvasSize(devices[value]);
			const idealWidth = Math.min(canvas.width, 8 * 132) + 416;
			const idealHeight = Math.min(canvas.height, 4 * 132) + 384 + (buildInfo?.split("</summary>")[0]?.includes("darwin") ? 28 : 0);
			(async () => {
				const width = Math.min(idealWidth, screen.availWidth);
				const height = Math.min(idealHeight, screen.availHeight);
				await window.setMinSize(new LogicalSize(width, height));
				await window.setSize(new LogicalSize(width, height));
			})();
		}
	}

	let measure: HTMLSpanElement;
	let selectWidth = 0;
	$: if (value && measure && devices[value]) {
		measure.textContent = devices[value].name;
		selectWidth = measure.offsetWidth + 20;
	}
</script>

{#if Object.keys(devices).length > 0}
	<div class="select-device-wrapper">
		<span bind:this={measure} class="invisible fixed whitespace-pre pointer-events-none text-xl font-semibold" aria-hidden="true"></span>
		<select bind:value style:width="{selectWidth}px" aria-label={$t("device_selector.device")}>
			<option value="" disabled selected>{$t("device_selector.choose_device")}</option>

			{#each Object.entries(devices).sort() as [id, device]}
				<option value={id}>{device.name}</option>
			{/each}
		</select>
	</div>
{/if}
