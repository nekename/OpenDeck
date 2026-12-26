<script lang="ts">
	import type { DeviceInfo } from "$lib/DeviceInfo";
	import type { Profile } from "$lib/Profile";

	import {
		ACTION_LIST_WIDTH_KEY,
		clamp,
		DEFAULT_ACTION_LIST_WIDTH,
		DEFAULT_INSPECTOR_HEIGHT,
		INSPECTOR_HEIGHT_KEY,
		loadPanelSize,
		maxActionListWidth,
		maxInspectorHeight,
		MIN_ACTION_LIST_WIDTH,
		MIN_INSPECTOR_HEIGHT,
		resetPanelSize,
		savePanelSize,
	} from "$lib/panelSizes";
	import { t } from "$lib/i18n";
	import { initPortBase } from "$lib/ports";
	import { inspectedParentAction } from "$lib/propertyInspector";
	import { actionList, deviceSelector, profileManager } from "$lib/singletons";

	import ActionList from "../components/ActionList.svelte";
	import DeviceSelector from "../components/DeviceSelector.svelte";
	import DeviceView from "../components/DeviceView.svelte";
	import NoDevicesDetected from "../components/NoDevicesDetected.svelte";
	import ParentActionView from "../components/ParentActionView.svelte";
	import PluginManager from "../components/PluginManager.svelte";
	import ProfileManager from "../components/ProfileManager.svelte";
	import PropertyInspectorView from "../components/PropertyInspectorView.svelte";
	import ResizeHandle from "../components/ResizeHandle.svelte";
	import SettingsView from "../components/SettingsView.svelte";

	let devices: { [id: string]: DeviceInfo } = {};
	let selectedDevice: string;
	let selectedProfiles: { [id: string]: Profile } = {};

	let viewportWidth = globalThis.innerWidth || 800;
	let viewportHeight = globalThis.innerHeight || 600;
	let actionListWidth = loadPanelSize(ACTION_LIST_WIDTH_KEY, DEFAULT_ACTION_LIST_WIDTH);
	let inspectorHeight = loadPanelSize(INSPECTOR_HEIGHT_KEY, DEFAULT_INSPECTOR_HEIGHT);
	let isResizing = false;

	$: maxActionWidth = maxActionListWidth(viewportWidth);
	$: effectiveActionListWidth = clamp(actionListWidth, MIN_ACTION_LIST_WIDTH, maxActionWidth);

	$: maxInspectorH = maxInspectorHeight(viewportHeight);
	$: effectiveInspectorHeight = clamp(inspectorHeight, MIN_INSPECTOR_HEIGHT, maxInspectorH);

	initPortBase();
</script>

<svelte:window
	bind:innerWidth={viewportWidth}
	bind:innerHeight={viewportHeight}
	on:dragover={(event) => event.preventDefault()}
	on:drop={(event) => event.preventDefault()}
/>

<div class="flex flex-row h-screen">
	<div class="flex flex-col grow min-w-0 min-h-0">
		<nav class="flex flex-row shrink-0 justify-between items-center p-3" class:hidden={$inspectedParentAction}>
			<div class="flex flex-col items-start space-y-1">
				<DeviceSelector bind:devices bind:value={selectedDevice} bind:selectedProfiles bind:this={$deviceSelector} />
				{#key selectedDevice}
					{#if selectedDevice && devices[selectedDevice]}
						<ProfileManager bind:device={devices[selectedDevice]} bind:profile={selectedProfiles[selectedDevice]} bind:this={$profileManager} />
					{/if}
				{/key}
			</div>

			<div class="flex flex-row items-center space-x-2" class:mr-4={Object.keys(devices).length > 0}>
				<PluginManager />
				<SettingsView />
			</div>
		</nav>

		{#if Object.keys(devices).length > 0 && selectedProfiles}
			{#if $inspectedParentAction}
				<ParentActionView bind:profile={selectedProfiles[selectedDevice]} />
			{/if}

			{#each Object.entries(devices) as [id, device]}
				{#if device && selectedProfiles[id]}
					<DeviceView bind:device bind:profile={selectedProfiles[id]} bind:selectedDevice />
				{/if}
			{/each}

			{#if selectedProfiles[selectedDevice]}
				<ResizeHandle
					orientation="horizontal"
					value={effectiveInspectorHeight}
					min={MIN_INSPECTOR_HEIGHT}
					max={maxInspectorH}
					label={$t("property_inspector.resize")}
					on:resizeStart={() => (isResizing = true)}
					on:resize={(event) => (inspectorHeight = clamp(event.detail, MIN_INSPECTOR_HEIGHT, maxInspectorH))}
					on:resizeEnd={(event) => {
						isResizing = false;
						if (event.detail) savePanelSize(INSPECTOR_HEIGHT_KEY, inspectorHeight);
					}}
					on:reset={() => {
						inspectorHeight = DEFAULT_INSPECTOR_HEIGHT;
						resetPanelSize(INSPECTOR_HEIGHT_KEY);
					}}
				/>
				<PropertyInspectorView
					bind:device={devices[selectedDevice]}
					bind:profile={selectedProfiles[selectedDevice]}
					height={effectiveInspectorHeight}
					resizing={isResizing}
				/>
			{/if}
		{:else}
			<NoDevicesDetected />
		{/if}
	</div>

	<ResizeHandle
		orientation="vertical"
		value={effectiveActionListWidth}
		min={MIN_ACTION_LIST_WIDTH}
		max={maxActionWidth}
		label={$t("action_list.resize")}
		on:resizeStart={() => (isResizing = true)}
		on:resize={(event) => (actionListWidth = clamp(event.detail, MIN_ACTION_LIST_WIDTH, maxActionWidth))}
		on:resizeEnd={(event) => {
			isResizing = false;
			if (event.detail) savePanelSize(ACTION_LIST_WIDTH_KEY, actionListWidth);
		}}
		on:reset={() => {
			actionListWidth = DEFAULT_ACTION_LIST_WIDTH;
			resetPanelSize(ACTION_LIST_WIDTH_KEY);
		}}
	/>
	<ActionList bind:this={$actionList} width={effectiveActionListWidth} />
</div>
