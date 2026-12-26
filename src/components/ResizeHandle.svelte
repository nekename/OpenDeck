<script lang="ts">
	import { createEventDispatcher, onDestroy } from "svelte";

	export let orientation: "horizontal" | "vertical";
	export let value: number;
	export let min: number;
	export let max: number;
	export let label: string;
	export let step = 16;

	const dispatch = createEventDispatcher<{
		resizeStart: void;
		resize: number;
		resizeEnd: boolean;
		reset: void;
	}>();

	let dragging = false;
	let moved = false;
	let activePointerId: number | null = null;
	let startCoord = 0;
	let startValue = 0;
	let previousUserSelect = "";
	let previousCursor = "";

	$: isVertical = orientation == "vertical";

	function stopDragging(target?: HTMLElement) {
		if (!dragging) return;
		if (target && activePointerId != null) {
			try {
				if (target.hasPointerCapture(activePointerId)) {
					target.releasePointerCapture(activePointerId);
				}
			} catch {
				// Pointer capture may already be released by the browser.
			}
		}
		const didMove = moved;
		dragging = false;
		moved = false;
		activePointerId = null;
		document.body.style.userSelect = previousUserSelect;
		document.body.style.cursor = previousCursor;
		dispatch("resizeEnd", didMove);
	}

	function handlePointerDown(event: PointerEvent) {
		if (event.button !== 0) return;
		event.preventDefault();

		const target = event.currentTarget as HTMLElement;
		dragging = true;
		moved = false;
		activePointerId = event.pointerId;
		startCoord = isVertical ? event.clientX : event.clientY;
		startValue = value;
		previousUserSelect = document.body.style.userSelect;
		previousCursor = document.body.style.cursor;
		document.body.style.userSelect = "none";
		document.body.style.cursor = isVertical ? "col-resize" : "row-resize";

		target.setPointerCapture(event.pointerId);
		dispatch("resizeStart");
	}

	function handlePointerMove(event: PointerEvent) {
		if (!dragging || event.pointerId !== activePointerId) return;
		const currentCoord = isVertical ? event.clientX : event.clientY;
		if (currentCoord !== startCoord) moved = true;
		// Both resizable panels sit on the trailing edge (right / bottom), so moving left/up grows them.
		dispatch("resize", startValue + (startCoord - currentCoord));
	}

	function handlePointerUp(event: PointerEvent) {
		if (event.pointerId !== activePointerId) return;
		stopDragging(event.currentTarget as HTMLElement);
	}

	function handleKeyDown(event: KeyboardEvent) {
		const delta = event.shiftKey ? step * 4 : step;
		const growKey = isVertical ? "ArrowLeft" : "ArrowUp";
		const shrinkKey = isVertical ? "ArrowRight" : "ArrowDown";

		if (event.key == growKey) {
			event.preventDefault();
			dispatch("resize", value + delta);
			dispatch("resizeEnd", true);
		} else if (event.key == shrinkKey) {
			event.preventDefault();
			dispatch("resize", value - delta);
			dispatch("resizeEnd", true);
		} else if (event.key == "Home") {
			event.preventDefault();
			dispatch("resize", min);
			dispatch("resizeEnd", true);
		} else if (event.key == "End") {
			event.preventDefault();
			dispatch("resize", max);
			dispatch("resizeEnd", true);
		} else if (event.key == "Enter") {
			event.preventDefault();
			dispatch("reset");
		}
	}

	onDestroy(() => {
		stopDragging();
	});
</script>

<!-- svelte-ignore a11y-no-noninteractive-tabindex a11y-no-noninteractive-element-interactions -->
<div
	role="separator"
	tabindex="0"
	aria-orientation={orientation}
	aria-valuenow={Math.round(value)}
	aria-valuemin={min}
	aria-valuemax={max}
	aria-label={label}
	class="relative shrink-0 bg-neutral-700 hover:bg-blue-500 focus-visible:bg-blue-500 focus-visible:outline-hidden transition-colors select-none touch-none after:content-[''] after:absolute after:z-[1]"
	class:bg-blue-500={dragging}
	class:w-px={isVertical}
	class:h-full={isVertical}
	class:cursor-col-resize={isVertical}
	class:after:inset-y-0={isVertical}
	class:after:-inset-x-1={isVertical}
	class:h-px={!isVertical}
	class:w-full={!isVertical}
	class:cursor-row-resize={!isVertical}
	class:after:inset-x-0={!isVertical}
	class:after:-inset-y-1={!isVertical}
	on:pointerdown={handlePointerDown}
	on:pointermove={handlePointerMove}
	on:pointerup={handlePointerUp}
	on:pointercancel={handlePointerUp}
	on:lostpointercapture={handlePointerUp}
	on:dblclick={() => dispatch("reset")}
	on:keydown={handleKeyDown}
/>
