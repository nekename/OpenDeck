<script lang="ts">
	import type { ActionInstance } from "$lib/ActionInstance";
	import type { Context } from "$lib/Context";
	import type { DeviceDescriptor, DeviceLayout, DeviceLayoutControl, DeviceLayoutSurface } from "$lib/DeviceInfo";
	import type { Profile } from "$lib/Profile";
	import type { CopiedItem } from "$lib/propertyInspector";

	import Key from "./Key.svelte";

	import { getControlBounds, getExplicitLayout, isTouchStripSurface } from "$lib/deviceLayout";
	import { t } from "$lib/i18n";
	import { inspectedInstance, inspectedParentAction } from "$lib/propertyInspector";

	import { invoke } from "@tauri-apps/api/core";
	import { listen } from "@tauri-apps/api/event";

	export let device: DeviceDescriptor;
	export let profile: Profile;

	export let selectedDevice: string;

	type UpdateStateEvent = { context: string; contents: ActionInstance | null };
	type InstanceRequest = () => Promise<ActionInstance | null>;

	// Creating or moving an instance sends willAppear to its plugin before the backend replies.
	// If the plugin sets its image or title straight away, that update_state event can arrive first,
	// and the reply still holds the instance as it was before the change. Prefer the newest update_state.
	async function withLatestState(destination: Context, request: InstanceRequest): Promise<ActionInstance | null> {
		const target = `${destination.device}.${destination.profile}.${destination.controller}.${destination.position}.0`;
		let latest: ActionInstance | null = null;

		const unlisten = await listen<UpdateStateEvent>("update_state", ({ payload }) => {
			if (payload.context == target) latest = payload.contents;
		});

		try {
			const response = await request();
			return response && latest ? latest : response;
		} finally {
			unlisten();
		}
	}

	const DEVICE_LAYOUT_VIEWPORT_PADDING_X = 128;
	const DEVICE_LAYOUT_VIEWPORT_PADDING_Y = 48;
	const DEVICE_LAYOUT_ROW_TOLERANCE = 24;

	function handleDragStart({ dataTransfer }: DragEvent, controller: string, position: number) {
		if (!dataTransfer) return;
		dataTransfer.effectAllowed = "move";
		dataTransfer.setData("controller", controller);
		dataTransfer.setData("position", position.toString());
	}

	function handleDragOver(event: DragEvent) {
		event.preventDefault();
		if (!event.dataTransfer) return;
		if (event.dataTransfer.types.includes("action")) event.dataTransfer.dropEffect = "copy";
		else if (event.dataTransfer.types.includes("controller")) event.dataTransfer.dropEffect = "move";
	}

	async function handleDrop({ dataTransfer }: DragEvent, controller: string, position: number) {
		let context = { device: device.id, profile: profile.id, controller, position };
		let array = controller == "Encoder" ? profile.sliders : controller == "Infobar" ? profile.infobars : profile.keys;
		if (dataTransfer?.getData("action")) {
			let action = JSON.parse(dataTransfer?.getData("action"));
			if (array[position]) {
				return;
			}
			const create: InstanceRequest = () => invoke("create_instance", { context, action });
			array[position] = await withLatestState(context, create);
			profile = profile;
		} else if (dataTransfer?.getData("controller")) {
			let oldController = dataTransfer?.getData("controller");
			let oldArray = oldController == "Encoder" ? profile.sliders : oldController == "Infobar" ? profile.infobars : profile.keys;
			let oldPosition = parseInt(dataTransfer?.getData("position"));
			const source = { device: device.id, profile: profile.id, controller: oldController, position: oldPosition };
			const move: InstanceRequest = () => invoke("move_instance", { source, destination: context, retain: false });
			let response = await withLatestState(context, move);
			if (response) {
				array[position] = response;
				oldArray[oldPosition] = null;
				profile = profile;
			}
		}
	}

	async function handlePaste(item: CopiedItem, destination: Context) {
		let array = destination.controller == "Encoder" ? profile.sliders : destination.controller == "Infobar" ? profile.infobars : profile.keys;

		if (item.type == "action") {
			if (array[destination.position]) return;
			const create: InstanceRequest = () => invoke("create_instance", { context: destination, action: item.action });
			array[destination.position] = await withLatestState(destination, create);
			profile = profile;
			return;
		}

		const move: InstanceRequest = () => invoke("move_instance", { source: item.source, destination, retain: true });
		let response = await withLatestState(destination, move);
		if (response) {
			array[destination.position] = response;
			profile = profile;
		}
	}

	$: overflowsX = Math.max(device.columns, device.encoders, device.touchpoints) > 8;
	$: overflowsY = device.rows + Math.min(device.encoders, 1) + Math.min(device.touchpoints, 1) > 4;
	$: candidateExplicitLayout = getExplicitLayout(device);
	$: explicitControls = candidateExplicitLayout ? filterExplicitControls(candidateExplicitLayout.controls, profile, candidateExplicitLayout.canvas) : [];
	$: explicitLayout = candidateExplicitLayout && explicitControls.length > 0 ? candidateExplicitLayout : undefined;
	$: explicitSurfaces = explicitLayout ? filterExplicitSurfaces(explicitLayout.surfaces ?? [], explicitLayout.canvas) : [];
	$: explicitNavigationRows = buildNavigationRows(explicitControls);
	$: navigationOrderedControls = explicitNavigationRows.flat();
	$: surfaceLookup = new Map(explicitSurfaces.map((surface) => [surface.id, surface]));
	$: selectedTouchStripSurfaces = getSelectedTouchStripSurfaces(explicitSurfaces, explicitControls, $inspectedInstance, device.id, profile.id);
	let layoutViewportWidth = 0;
	let layoutViewportHeight = 0;
	$: explicitScale = explicitLayout ? calculateLayoutScale(explicitLayout, layoutViewportWidth, layoutViewportHeight) : 1;

	// Grid navigation: track focused cell and compute row lengths for arrow key movement.
	let focusedRow = 0;
	let focusedCol = 0;

	$: gridRowLengths = explicitLayout
		? explicitNavigationRows.map((row) => row.length)
		: [
				...Array(device.rows).fill(device.columns),
				...(device.encoders > 0 ? [device.encoders] : []),
				...(device.touchpoints > 0 || device.infobars > 0 ? [device.touchpoints + device.infobars] : []),
			];
	$: if (gridRowLengths.length === 0) {
		focusedRow = 0;
		focusedCol = 0;
	} else {
		focusedRow = Math.min(focusedRow, gridRowLengths.length - 1);
		focusedCol = Math.min(focusedCol, Math.max(0, gridRowLengths[focusedRow] - 1));
	}
	$: encoderRowIndex = device.rows;
	$: touchpointRowIndex = device.rows + (device.encoders > 0 ? 1 : 0);
	$: keypadRowWidth = device.columns * 132;

	function flatIndexFromRowCol(row: number, col: number): number {
		let index = 0;
		for (let r = 0; r < row; r++) index += gridRowLengths[r];
		return index + col;
	}

	function rowColFromFlatIndex(flatIndex: number): [number, number] {
		let remaining = flatIndex;
		for (let r = 0; r < gridRowLengths.length; r++) {
			if (remaining < gridRowLengths[r]) return [r, remaining];
			remaining -= gridRowLengths[r];
		}
		return [0, 0];
	}

	function handleGridKeydown(event: KeyboardEvent) {
		const target = event.target as HTMLElement;
		if (target.getAttribute("role") !== "gridcell") return;
		if (!["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;

		event.preventDefault();
		event.stopPropagation();

		let newRow = focusedRow;
		let newCol = focusedCol;

		switch (event.key) {
			case "ArrowRight":
				newCol = Math.min(focusedCol + 1, gridRowLengths[focusedRow] - 1);
				break;
			case "ArrowLeft":
				newCol = Math.max(focusedCol - 1, 0);
				break;
			case "ArrowDown":
				newRow = Math.min(focusedRow + 1, gridRowLengths.length - 1);
				newCol = Math.min(focusedCol, gridRowLengths[newRow] - 1);
				break;
			case "ArrowUp":
				newRow = Math.max(focusedRow - 1, 0);
				newCol = Math.min(focusedCol, gridRowLengths[newRow] - 1);
				break;
			case "Home":
				newCol = 0;
				break;
			case "End":
				newCol = gridRowLengths[focusedRow] - 1;
				break;
		}

		if (newRow === focusedRow && newCol === focusedCol) return;

		focusedRow = newRow;
		focusedCol = newCol;

		const grid = event.currentTarget as HTMLElement;
		const cells = grid.querySelectorAll("[role='gridcell']");
		(cells[flatIndexFromRowCol(newRow, newCol)] as HTMLElement)?.focus();
	}

	function handleGridFocusin(event: FocusEvent) {
		const grid = event.currentTarget as HTMLElement;
		const cells = Array.from(grid.querySelectorAll("[role='gridcell']"));
		const index = cells.indexOf(event.target as Element);
		if (index === -1) return;
		[focusedRow, focusedCol] = rowColFromFlatIndex(index);
	}

	function filterExplicitSurfaces(surfaces: DeviceLayoutSurface[], canvas: { width: number; height: number }): DeviceLayoutSurface[] {
		const seen = new Set<string>();
		const result: DeviceLayoutSurface[] = [];
		for (const surface of surfaces) {
			if (
				!surface.id ||
				!Number.isFinite(surface.x) ||
				!Number.isFinite(surface.y) ||
				!Number.isFinite(surface.width) ||
				!Number.isFinite(surface.height) ||
				surface.x < 0 ||
				surface.y < 0 ||
				surface.width <= 0 ||
				surface.height <= 0 ||
				surface.x + surface.width > canvas.width ||
				surface.y + surface.height > canvas.height ||
				seen.has(surface.id)
			) {
				continue;
			}
			seen.add(surface.id);
			result.push(surface);
		}
		return result;
	}

	function isControlInBounds(control: DeviceLayoutControl, activeProfile: Profile, canvas: { width: number; height: number }): boolean {
		const bounds = getControlBounds(control);
		if (
			!Number.isFinite(bounds.x) ||
			!Number.isFinite(bounds.y) ||
			!Number.isFinite(bounds.width) ||
			!Number.isFinite(bounds.height) ||
			!Number.isFinite(control.position) ||
			bounds.width <= 0 ||
			bounds.height <= 0 ||
			bounds.x < 0 ||
			bounds.y < 0 ||
			bounds.x + bounds.width > canvas.width ||
			bounds.y + bounds.height > canvas.height ||
			control.position < 0
		) {
			return false;
		}
		if (control.controller == "Encoder") return control.position < activeProfile.sliders.length;
		if (control.controller == "Infobar") return control.position < activeProfile.infobars.length;
		if (control.controller == "Keypad") return control.position < activeProfile.keys.length;
		return false;
	}

	function filterExplicitControls(controls: DeviceLayoutControl[], activeProfile: Profile, canvas: { width: number; height: number }): DeviceLayoutControl[] {
		const seen = new Set<string>();
		const result: DeviceLayoutControl[] = [];
		for (const control of controls) {
			if (!isControlInBounds(control, activeProfile, canvas)) continue;
			const key = `${control.controller}:${control.position}`;
			if (seen.has(key)) continue;
			seen.add(key);
			result.push(control);
		}
		return result;
	}

	function calculateLayoutScale(layout: DeviceLayout, viewportWidth: number, viewportHeight: number): number {
		const availableWidth = Math.max(0, viewportWidth - DEVICE_LAYOUT_VIEWPORT_PADDING_X);
		const availableHeight = Math.max(0, viewportHeight - DEVICE_LAYOUT_VIEWPORT_PADDING_Y);
		if (availableWidth == 0 || availableHeight == 0) return 1;
		return Math.min(1, availableWidth / layout.canvas.width, availableHeight / layout.canvas.height);
	}

	function controlCenterX(control: DeviceLayoutControl): number {
		const b = getControlBounds(control);
		return b.x + b.width / 2;
	}

	function controlCenterY(control: DeviceLayoutControl): number {
		const b = getControlBounds(control);
		return b.y + b.height / 2;
	}

	function buildNavigationRows(controls: DeviceLayoutControl[]): DeviceLayoutControl[][] {
		if (controls.length === 0) return [];
		const minHeight = Math.min(...controls.map((control) => getControlBounds(control).height));
		const rowTolerance = Math.max(1, Math.min(DEVICE_LAYOUT_ROW_TOLERANCE, minHeight * 0.4));
		const sorted = [...controls].sort((a, b) => controlCenterY(a) - controlCenterY(b) || controlCenterX(a) - controlCenterX(b));
		const rows: DeviceLayoutControl[][] = [];
		for (const control of sorted) {
			const row = rows.find((candidate) => Math.abs(controlCenterY(candidate[0]) - controlCenterY(control)) <= rowTolerance);
			if (row) row.push(control);
			else rows.push([control]);
		}
		for (const row of rows) row.sort((a, b) => controlCenterX(a) - controlCenterX(b));
		return rows;
	}

	function controlStyle(control: DeviceLayoutControl): string {
		const b = getControlBounds(control);
		return `left: ${b.x}px; top: ${b.y}px; width: ${b.width}px; height: ${b.height}px;`;
	}

	function surfaceStyle(surface: DeviceLayoutSurface): string {
		return `left: ${surface.x}px; top: ${surface.y}px; width: ${surface.width}px; height: ${surface.height}px;`;
	}

	function controlSurface(control: DeviceLayoutControl): DeviceLayoutSurface | undefined {
		return control.surface ? surfaceLookup.get(control.surface) : undefined;
	}

	function isTouchStripControl(control: DeviceLayoutControl): boolean {
		return control.controller == "Keypad" && isTouchStripSurface(controlSurface(control));
	}

	function showButtonIndicator(control: DeviceLayoutControl): boolean {
		return control.controller == "Keypad" && control.shape == "circle";
	}

	function controlRenderWidth(control: DeviceLayoutControl): number {
		if (control.pixelWidth) return control.pixelWidth;
		const bounds = getControlBounds(control);
		const surface = controlSurface(control);
		if (surface?.pixelWidth && surface.width > 0) {
			return Math.max(1, Math.round((bounds.width * surface.pixelWidth) / surface.width));
		}
		if (control.controller == "Infobar") return 248;
		return bounds.width;
	}

	function controlRenderHeight(control: DeviceLayoutControl): number {
		if (control.pixelHeight) return control.pixelHeight;
		const bounds = getControlBounds(control);
		const surface = controlSurface(control);
		if (surface?.pixelHeight && surface.height > 0) {
			return Math.max(1, Math.round((bounds.height * surface.pixelHeight) / surface.height));
		}
		if (control.controller == "Infobar") return 58;
		return bounds.height;
	}

	function controlLabel(control: DeviceLayoutControl): string {
		if (control.controller == "Encoder") return `${$t("device_view.encoder")} ${control.position + 1}`;
		if (isTouchStripControl(control)) return `${$t("device_view.touchpoint")} ${control.position + 1}`;
		return `${$t("device_view.key")} ${control.position + 1}`;
	}

	function getSelectedTouchStripSurfaces(
		surfaces: DeviceLayoutSurface[],
		controls: DeviceLayoutControl[],
		inspected: string | Context | null,
		deviceId: string,
		profileId: string,
	): DeviceLayoutSurface[] {
		if (surfaces.length === 0 || !inspected) return [];
		const selectedSurfaces = new Set<string>();
		for (const control of controls) {
			if (!isTouchStripControl(control) || !control.surface) continue;
			const context = `${deviceId}.${profileId}.Keypad.${control.position}.0`;
			if (
				inspected == context ||
				(typeof inspected !== "string" &&
					inspected.device == deviceId &&
					inspected.profile == profileId &&
					inspected.controller == "Keypad" &&
					inspected.position == control.position)
			) {
				selectedSurfaces.add(control.surface);
			}
		}
		return surfaces.filter((surface) => selectedSurfaces.has(surface.id));
	}
</script>

{#key device}
	<span id="grid-description" class="sr-only">{$t("device_view.grid_description")}</span>
	<div
		class="flex flex-col justify-center grow px-16 py-6 overflow-auto"
		class:items-center={explicitLayout || device.columns <= 9}
		class:hidden={$inspectedParentAction || selectedDevice != device.id}
		class:device-fade-x={!explicitLayout && overflowsX && !overflowsY}
		class:device-fade-y={!explicitLayout && overflowsY && !overflowsX}
		class:device-fade-xy={!explicitLayout && overflowsX && overflowsY}
		role="grid"
		aria-label={device.name}
		aria-describedby="grid-description"
		tabindex="-1"
		on:click={() => inspectedInstance.set(null)}
		on:keyup={() => inspectedInstance.set(null)}
		on:keydown|capture={handleGridKeydown}
		on:focusin={handleGridFocusin}
		bind:clientWidth={layoutViewportWidth}
		bind:clientHeight={layoutViewportHeight}
	>
		{#if explicitLayout}
			<div
				class="relative shrink-0"
				style={`width: ${explicitLayout.canvas.width * explicitScale}px; height: ${explicitLayout.canvas.height * explicitScale}px;`}
			>
				<div
					class="relative"
					style={`width: ${explicitLayout.canvas.width}px; height: ${explicitLayout.canvas.height}px; transform: scale(${explicitScale}); transform-origin: top left;`}
					role="rowgroup"
				>
					{#each explicitSurfaces.filter((surface) => isTouchStripSurface(surface)) as surface}
						<div class="device-layout-surface device-layout-surface-touchpanel" style={surfaceStyle(surface)} aria-hidden="true"></div>
					{/each}
					{#each selectedTouchStripSurfaces as surface}
						<div class="device-layout-surface device-layout-surface-selected" style={surfaceStyle(surface)} aria-hidden="true"></div>
					{/each}

					{#each navigationOrderedControls as control, index}
						<div class="absolute" style={controlStyle(control)}>
							{#if control.controller == "Encoder"}
								<Key
									context={{ device: device.id, profile: profile.id, controller: "Encoder", position: control.position }}
									bind:inslot={profile.sliders[control.position]}
									on:dragover={handleDragOver}
									on:drop={(event) => handleDrop(event, "Encoder", control.position)}
									on:dragstart={(event) => handleDragStart(event, "Encoder", control.position)}
									{handlePaste}
									width={controlRenderWidth(control)}
									height={controlRenderHeight(control)}
									displayWidth={getControlBounds(control).width}
									displayHeight={getControlBounds(control).height}
									directSize
									isCircle={control.shape == "circle"}
									label={controlLabel(control)}
									tabindex={flatIndexFromRowCol(focusedRow, focusedCol) === index ? 0 : -1}
								/>
							{:else if control.controller == "Infobar"}
								<Key
									context={{ device: device.id, profile: profile.id, controller: "Infobar", position: control.position }}
									bind:inslot={profile.infobars[control.position]}
									on:dragover={handleDragOver}
									on:drop={(event) => handleDrop(event, "Infobar", control.position)}
									on:dragstart={(event) => handleDragStart(event, "Infobar", control.position)}
									{handlePaste}
									width={controlRenderWidth(control)}
									height={controlRenderHeight(control)}
									displayWidth={getControlBounds(control).width}
									displayHeight={getControlBounds(control).height}
									directSize
									label={controlLabel(control)}
									tabindex={flatIndexFromRowCol(focusedRow, focusedCol) === index ? 0 : -1}
								/>
							{:else}
								<Key
									context={{ device: device.id, profile: profile.id, controller: "Keypad", position: control.position }}
									bind:inslot={profile.keys[control.position]}
									on:dragover={handleDragOver}
									on:drop={(event) => handleDrop(event, "Keypad", control.position)}
									on:dragstart={(event) => handleDragStart(event, "Keypad", control.position)}
									{handlePaste}
									width={controlRenderWidth(control)}
									height={controlRenderHeight(control)}
									displayWidth={getControlBounds(control).width}
									displayHeight={getControlBounds(control).height}
									directSize
									isCircle={control.shape == "circle"}
									isTouchPoint={isTouchStripControl(control)}
									isTouchPanelZone={isTouchStripControl(control)}
									showButtonIndicator={showButtonIndicator(control)}
									label={controlLabel(control)}
									tabindex={flatIndexFromRowCol(focusedRow, focusedCol) === index ? 0 : -1}
								/>
							{/if}
						</div>
					{/each}
				</div>
			</div>
		{:else}
			<div class="flex flex-col" role="rowgroup">
				{#each { length: device.rows } as _, r}
					<div class="flex flex-row" role="row">
						{#each { length: device.columns } as _, c}
							<Key
								context={{ device: device.id, profile: profile.id, controller: "Keypad", position: r * device.columns + c }}
								bind:inslot={profile.keys[r * device.columns + c]}
								on:dragover={handleDragOver}
								on:drop={(event) => handleDrop(event, "Keypad", r * device.columns + c)}
								on:dragstart={(event) => handleDragStart(event, "Keypad", r * device.columns + c)}
								{handlePaste}
								size={device.id.startsWith("sd-") && device.rows == 4 && device.columns == 8 ? 192 : 144}
								label="{$t('device_view.key')} {String.fromCharCode(65 + r)}{c + 1}"
								tabindex={focusedRow === r && focusedCol === c ? 0 : -1}
							/>
						{/each}
					</div>
				{/each}
			</div>

			<div class="flex flex-row justify-between" role="row" style={`width: ${keypadRowWidth}px;`}>
				{#each { length: device.encoders } as _, i}
					<Key
						context={{ device: device.id, profile: profile.id, controller: "Encoder", position: i }}
						bind:inslot={profile.sliders[i]}
						on:dragover={handleDragOver}
						on:drop={(event) => handleDrop(event, "Encoder", i)}
						on:dragstart={(event) => handleDragStart(event, "Encoder", i)}
						{handlePaste}
						size={device.id.startsWith("sd-") && device.rows == 4 && device.columns == 8 ? 192 : 144}
						label="{$t('device_view.encoder')} {i + 1}"
						tabindex={focusedRow === encoderRowIndex && focusedCol === i ? 0 : -1}
					/>
				{/each}
			</div>

			<div class="flex flex-row items-center" role="row">
				{#each { length: device.touchpoints } as _, i}
					<!-- On the Stream Deck Neo, the infobar display sits physically between the two touchpoints. -->
					{#if device.infobars > 0 && i === 1}
						{#each { length: device.infobars } as _, j}
							<div class="px-3.5 py-[3.5px]">
								<Key
									context={{ device: device.id, profile: profile.id, controller: "Infobar", position: j }}
									bind:inslot={profile.infobars[j]}
									on:dragover={handleDragOver}
									on:drop={(event) => handleDrop(event, "Infobar", j)}
									on:dragstart={(event) => handleDragStart(event, "Infobar", j)}
									{handlePaste}
									size={device.id.startsWith("sd-") && device.rows == 4 && device.columns == 8 ? 192 : 144}
									width={248}
									height={58}
								/>
							</div>
						{/each}
					{/if}
					<Key
						context={{ device: device.id, profile: profile.id, controller: "Keypad", position: device.rows * device.columns + i }}
						bind:inslot={profile.keys[device.rows * device.columns + i]}
						on:dragover={handleDragOver}
						on:drop={(event) => handleDrop(event, "Keypad", device.rows * device.columns + i)}
						on:dragstart={(event) => handleDragStart(event, "Keypad", device.rows * device.columns + i)}
						{handlePaste}
						size={device.id.startsWith("sd-") && device.rows == 4 && device.columns == 8 ? 192 : 144}
						isTouchPoint
						label="{$t('device_view.touchpoint')} {i + 1}"
						tabindex={focusedRow === touchpointRowIndex && focusedCol === i ? 0 : -1}
					/>
				{/each}
			</div>
		{/if}
	</div>
{/key}

<style>
	.device-fade-x {
		mask-image: linear-gradient(to right, transparent, black 7.5rem, black calc(100% - 7.5rem), transparent);
	}
	.device-fade-y {
		mask-image: linear-gradient(to bottom, transparent, black 7.5rem, black calc(100% - 7.5rem), transparent);
	}
	.device-fade-xy {
		mask-image:
			linear-gradient(to right, transparent, black 7.5rem, black calc(100% - 7.5rem), transparent),
			linear-gradient(to bottom, transparent, black 7.5rem, black calc(100% - 7.5rem), transparent);
		mask-composite: intersect;
	}
	.device-layout-surface {
		background-color: rgb(38 38 38 / 0.35);
		border: 3px solid rgb(64 64 64);
		border-radius: 1.5rem;
		pointer-events: none;
		position: absolute;
	}
	.device-layout-surface-touchpanel::after {
		border-top: 4px solid rgb(64 64 64);
		content: "";
		left: 25%;
		position: absolute;
		top: 50%;
		width: 50%;
	}
	.device-layout-surface-selected {
		background-color: rgb(59 130 246 / 0.15);
		outline: 2px solid rgb(59 130 246);
		outline-offset: 2px;
	}
</style>
