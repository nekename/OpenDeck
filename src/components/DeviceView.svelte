<script lang="ts">
	import type { ActionInstance } from "$lib/ActionInstance";
	import type { Context } from "$lib/Context";
	import type { DeviceInfo } from "$lib/DeviceInfo";
	import type { ProfileView } from "$lib/ProfileView";
	import type { CopiedItem } from "$lib/propertyInspector";

	import Key from "./Key.svelte";

	import { t } from "$lib/i18n";
	import { inspectedInstance, inspectedParentAction } from "$lib/propertyInspector";

	import { invoke } from "@tauri-apps/api/core";

	export let device: DeviceInfo;
	export let profile: ProfileView;

	export let selectedDevice: string;

	type SlotView = { action: ActionInstance | null; pinned: boolean };

	// The pinned page is edited like any other page; the device keeps running the current page.
	let editingPinned = false;

	$: page = editingPinned ? profile.pinned : profile.current_page;

	/// A slot shows the page's own action when it has one, otherwise the pinned action underneath.
	function slotViews(pageSlots: (ActionInstance | null)[], pinnedSlots: (ActionInstance | null)[], count: number): SlotView[] {
		const views: SlotView[] = [];

		for (let i = 0; i < count; i++) {
			const pageAction = pageSlots[i] ?? null;
			if (pageAction) {
				views.push({ action: pageAction, pinned: editingPinned });
			} else {
				const pinnedAction = pinnedSlots[i] ?? null;
				// An empty slot on the pinned tab is still the pinned layer, so paste and selection
				// address it with a pinned context.
				views.push({ action: pinnedAction, pinned: editingPinned || pinnedAction != null });
			}
		}

		return views;
	}

	let slots: { Keypad: SlotView[]; Encoder: SlotView[]; Infobar: SlotView[] };

	$: slots = {
		Keypad: slotViews(
			page.keys,
			profile.pinned.keys,
			Math.max(device.rows * device.columns + device.touchpoints, page.keys.length, profile.pinned.keys.length),
		),
		Encoder: slotViews(page.encoders, profile.pinned.encoders, Math.max(device.encoders, page.encoders.length, profile.pinned.encoders.length)),
		Infobar: slotViews(page.infobars, profile.pinned.infobars, Math.max(device.infobars, page.infobars.length, profile.pinned.infobars.length)),
	};

	/// The layer being edited: actions are dropped into the page that is currently on screen.
	function editingSlots() {
		return editingPinned ? profile.pinned : profile.current_page;
	}

	function layerSlot(controller: string, position: number) {
		const slots = editingSlots();
		return controller == "Encoder" ? slots.encoders[position] : controller == "Infobar" ? slots.infobars[position] : slots.keys[position];
	}

	async function refresh() {
		profile = await invoke<ProfileView>("get_selected_profile", { device: device.id });
	}

	let notice = "";
	let noticeTimeout: ReturnType<typeof setTimeout> | undefined;

	async function refreshAfterUnpin(event: CustomEvent<{ context?: string }>) {
		editingPinned = false;
		await refresh();
		if (event.detail?.context) $inspectedInstance = event.detail.context;
	}

	function showNotice(event: CustomEvent<{ message: string }>) {
		notice = event.detail.message;
		if (noticeTimeout) clearTimeout(noticeTimeout);
		noticeTimeout = setTimeout(() => (notice = ""), 5000);
	}

	async function switchPage(index: number) {
		editingPinned = false;
		if (index === profile.current_page_number) return;
		profile = await invoke<ProfileView>("switch_page", { device: device.id, index });
	}

	async function addPage() {
		editingPinned = false;
		profile = await invoke<ProfileView>("add_page", { device: device.id });
	}

	async function removePage() {
		if (profile.page_count <= 1) return;
		editingPinned = false;
		profile = await invoke<ProfileView>("remove_page", { device: device.id, index: profile.current_page_number });
	}

	function handleDragStart({ dataTransfer }: DragEvent, controller: string, position: number, pinned: boolean) {
		if (!dataTransfer) return;
		// Pinned actions are edited on the pinned page; dragging them from under a page action
		// would move something the user cannot see.
		if (pinned && !editingPinned) return;
		dataTransfer.effectAllowed = "move";
		dataTransfer.setData("controller", controller);
		dataTransfer.setData("position", position.toString());
		dataTransfer.setData("pinned", pinned ? "1" : "0");
	}

	function handleDragOver(event: DragEvent) {
		event.preventDefault();
		if (!event.dataTransfer) return;
		if (event.dataTransfer.types.includes("action")) event.dataTransfer.dropEffect = "copy";
		else if (event.dataTransfer.types.includes("controller")) event.dataTransfer.dropEffect = "move";
	}

	async function handleDrop({ dataTransfer }: DragEvent, controller: string, position: number) {
		if (!dataTransfer) return;

		let context = { device: device.id, profile: profile.id, controller, position, pinned: editingPinned };

		if (dataTransfer.getData("action")) {
			let action = JSON.parse(dataTransfer.getData("action"));
			if (layerSlot(controller, position)) {
				return;
			}
			await invoke("create_instance", { context, action });
			await refresh();
		} else if (dataTransfer.getData("controller")) {
			let oldController = dataTransfer.getData("controller");
			let oldPosition = parseInt(dataTransfer.getData("position"));
			let sourcePinned = dataTransfer.getData("pinned") == "1";
			if (sourcePinned != editingPinned) return;

			// Dropping onto an occupied slot swaps the two actions; the backend also tells each
			// action it has moved, so plugins see their new context.
			let response: ActionInstance | null = await invoke("move_instance", {
				source: { device: device.id, profile: profile.id, controller: oldController, position: oldPosition, pinned: sourcePinned },
				destination: { ...context, pinned: sourcePinned },
				retain: false,
				swap: true,
			});
			if (response) await refresh();
		}
	}

	async function handlePaste(item: CopiedItem, destination: Context) {
		if (item.type == "action") {
			if (layerSlot(destination.controller, destination.position)) return;
			await invoke("create_instance", { context: { ...destination, pinned: editingPinned }, action: item.action });
			await refresh();
			return;
		}

		let sourcePinned = item.source.pinned ?? false;
		if (sourcePinned != editingPinned) return;
		await invoke("move_instance", {
			source: item.source,
			destination: { ...destination, pinned: sourcePinned },
			retain: true,
			swap: false,
		});
		await refresh();
	}

	$: overflowsX = Math.max(device.columns, device.encoders, device.touchpoints) > 8;
	$: overflowsY = device.rows + Math.min(device.encoders, 1) + Math.min(device.touchpoints, 1) > 4;

	// Grid navigation: track focused cell and compute row lengths for arrow key movement.
	let focusedRow = 0;
	let focusedCol = 0;

	$: gridRowLengths = [
		...Array(device.rows).fill(device.columns),
		...(device.encoders > 0 ? [device.encoders] : []),
		...(device.touchpoints > 0 || device.infobars > 0 ? [device.touchpoints + device.infobars] : []),
	];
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
</script>

{#key device}
	<span id="grid-description" class="sr-only">{$t("device_view.grid_description")}</span>
	<div
		class="mt-4 flex flex-row items-center justify-center gap-1"
		class:hidden={$inspectedParentAction || selectedDevice != device.id}
		role="tablist"
		aria-label="Pages"
	>
		{#each { length: profile.page_count } as _, i}
			<button
				role="tab"
				aria-selected={!editingPinned && i === profile.current_page_number}
				class="min-w-8 rounded-md px-2 py-1 text-sm font-medium transition-colors"
				class:bg-blue-600={!editingPinned && i === profile.current_page_number}
				class:text-white={!editingPinned && i === profile.current_page_number}
				class:bg-neutral-700={editingPinned || i !== profile.current_page_number}
				class:hover:bg-neutral-600={editingPinned || i !== profile.current_page_number}
				on:click={() => switchPage(i)}>{i + 1}</button
			>
		{/each}
		<button
			role="tab"
			aria-selected={editingPinned}
			class="min-w-8 rounded-md px-2 py-1 text-sm font-medium transition-colors"
			class:bg-blue-600={editingPinned}
			class:text-white={editingPinned}
			class:bg-neutral-700={!editingPinned}
			class:hover:bg-neutral-600={!editingPinned}
			title="Pinned actions"
			aria-label="Pinned actions"
			on:click={() => (editingPinned = true)}>📌</button
		>
		<button
			class="ml-1 min-w-8 rounded-md bg-neutral-800 px-2 py-1 text-sm font-medium hover:bg-neutral-700"
			title="Add page"
			aria-label="Add page"
			on:click={addPage}>+</button
		>
		<button
			class="min-w-8 rounded-md bg-neutral-800 px-2 py-1 text-sm font-medium hover:bg-neutral-700 disabled:opacity-40"
			title="Remove page"
			aria-label="Remove page"
			disabled={profile.page_count <= 1}
			on:click={removePage}>−</button
		>
	</div>
	{#if notice}
		<p role="status" aria-live="polite" class="mx-auto mt-2 max-w-xl rounded-md bg-neutral-800 px-3 py-1.5 text-center text-sm text-amber-300">
			{notice}
		</p>
	{/if}
	<div
		class="flex flex-col justify-center grow px-16 py-6 overflow-auto"
		class:items-center={device.columns <= 9}
		class:hidden={$inspectedParentAction || selectedDevice != device.id}
		class:device-fade-x={overflowsX && !overflowsY}
		class:device-fade-y={overflowsY && !overflowsX}
		class:device-fade-xy={overflowsX && overflowsY}
		role="grid"
		aria-label={device.name}
		aria-describedby="grid-description"
		tabindex="-1"
		on:click={() => inspectedInstance.set(null)}
		on:keyup={() => inspectedInstance.set(null)}
		on:keydown|capture={handleGridKeydown}
		on:focusin={handleGridFocusin}
	>
		<div class="flex flex-col" role="rowgroup">
			{#each { length: device.rows } as _, r}
				<div class="flex flex-row" role="row">
					{#each { length: device.columns } as _, c}
						<Key
							context={{
								device: device.id,
								profile: profile.id,
								controller: "Keypad",
								position: r * device.columns + c,
								pinned: slots.Keypad[r * device.columns + c]?.pinned ?? false,
							}}
							inslot={slots.Keypad[r * device.columns + c].action}
							on:dragover={handleDragOver}
							on:drop={(event) => handleDrop(event, "Keypad", r * device.columns + c)}
							on:dragstart={(event) => handleDragStart(event, "Keypad", r * device.columns + c, slots.Keypad[r * device.columns + c]?.pinned ?? false)}
							on:changed={refresh}
							on:unpinned={refreshAfterUnpin}
							on:notice={showNotice}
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
					context={{ device: device.id, profile: profile.id, controller: "Encoder", position: i, pinned: slots.Encoder[i]?.pinned ?? false }}
					inslot={slots.Encoder[i].action}
					on:dragover={handleDragOver}
					on:drop={(event) => handleDrop(event, "Encoder", i)}
					on:dragstart={(event) => handleDragStart(event, "Encoder", i, slots.Encoder[i]?.pinned ?? false)}
					on:changed={refresh}
					on:unpinned={refreshAfterUnpin}
					on:notice={showNotice}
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
								context={{ device: device.id, profile: profile.id, controller: "Infobar", position: j, pinned: slots.Infobar[j]?.pinned ?? false }}
								inslot={slots.Infobar[j].action}
								on:dragover={handleDragOver}
								on:drop={(event) => handleDrop(event, "Infobar", j)}
								on:dragstart={(event) => handleDragStart(event, "Infobar", j, slots.Infobar[j]?.pinned ?? false)}
								on:changed={refresh}
								on:unpinned={refreshAfterUnpin}
								on:notice={showNotice}
								{handlePaste}
								size={device.id.startsWith("sd-") && device.rows == 4 && device.columns == 8 ? 192 : 144}
								width={248}
								height={58}
							/>
						</div>
					{/each}
				{/if}
				<Key
					context={{
						device: device.id,
						profile: profile.id,
						controller: "Keypad",
						position: device.rows * device.columns + i,
						pinned: slots.Keypad[device.rows * device.columns + i]?.pinned ?? false,
					}}
					inslot={slots.Keypad[device.rows * device.columns + i].action}
					on:dragover={handleDragOver}
					on:drop={(event) => handleDrop(event, "Keypad", device.rows * device.columns + i)}
					on:dragstart={(event) =>
						handleDragStart(event, "Keypad", device.rows * device.columns + i, slots.Keypad[device.rows * device.columns + i]?.pinned ?? false)}
					on:changed={refresh}
					on:unpinned={refreshAfterUnpin}
					on:notice={showNotice}
					{handlePaste}
					size={device.id.startsWith("sd-") && device.rows == 4 && device.columns == 8 ? 192 : 144}
					isTouchPoint
					label="{$t('device_view.touchpoint')} {i + 1}"
					tabindex={focusedRow === touchpointRowIndex && focusedCol === i ? 0 : -1}
				/>
			{/each}
		</div>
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
</style>
