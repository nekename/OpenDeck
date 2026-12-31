<script lang="ts">
	import ClockClockwise from "phosphor-svelte/lib/ClockClockwise";
	import ClockCounterClockwise from "phosphor-svelte/lib/ClockCounterClockwise";
	import Gear from "phosphor-svelte/lib/Gear";

	import Heart from "phosphor-svelte/lib/Heart";
	import Scroll from "phosphor-svelte/lib/Scroll";
	import Star from "phosphor-svelte/lib/Star";
	import Popup from "./Popup.svelte";
	import Tooltip from "./Tooltip.svelte";

	import { t } from "$lib/i18n";
	import { settings } from "$lib/settings";
	import { PRODUCT_NAME } from "$lib/singletons";

	import { invoke } from "@tauri-apps/api/core";
	import { listen } from "@tauri-apps/api/event";


	import Settings from "./SettingsView.svelte";
	import Accounts from "./AccountsView.svelte";

	let showPopup: boolean;
	let buildInfo: string;
	(async () => (buildInfo = await invoke("get_build_info")))();

	listen("device_brightness", ({ payload }: { payload: { action: string; value: number } }) => {
		if (!$settings) return;
		let value = $settings.brightness;
		switch (payload.action) {
			case "increase":
				value += payload.value;
				break;
			case "decrease":
				value -= payload.value;
				break;
			default:
				value = payload.value;
				break;
		}
		$settings.brightness = Math.max(0, Math.min(100, value));
	});

	async function backupConfig() {
		await message($t("settings.backup_config.prompt"), { title: $t("settings.backup_config.title"), buttons: { ok: $t("dialog.ok") } });
		if (await invoke("backup_config_directory")) {
			await message($t("settings.backup_config.success.prompt"), { title: $t("settings.backup_config.success.title"), buttons: { ok: $t("dialog.ok") } });
		}
	}

	async function restoreConfig() {
		await message($t("settings.restore_config.prompt"), { title: $t("settings.restore_config.title"), buttons: { ok: $t("dialog.ok") } });
		await invoke("restore_config_directory");
	}

	let tabs = [
		{ name: $t("settings.button"), comp: Settings },
		{ name: $t("accounts.button"), comp: Accounts },
	];

	let cur = tabs[0];
</script>

<button
	class="px-3 py-1 text-sm text-neutral-300 bg-neutral-700 hover:bg-neutral-600 transition-colors border border-neutral-600 rounded-lg"
	on:click={() => (showPopup = true)}
>
	{$t("settings.button")}
</button>

<svelte:window
	on:keydown={(event) => {
		if (event.key == "Escape") showPopup = false;
	}}
/>

<Popup show={showPopup} label={$t("settings.button")}>
	<svelte:fragment slot="header">
		<button class="mr-2 my-1 float-right text-xl text-neutral-300" on:click={() => (showPopup = false)} aria-label={$t("settings.close")}>✕</button>
	</svelte:fragment>

{#each tabs as tab}
	<button class="mr-2 text-xl text-neutral-300" class:selected={cur === tab} on:click={() => (cur = tab)}>
		{tab.name}
	</button>
{/each}
<main>
	<svelte:component this={cur.comp} />
</main>
	<svelte:fragment slot="footer">
		<div class="flex flex-row items-center mt-4 text-sm text-neutral-400">
			<span class="mr-1">
				{$t("settings.footer.1")}
				<button on:click={() => invoke("open_url", { url: "https://github.com/nekename/OpenDeck" })} class="underline">{$t("settings.footer.2")}</button>
			</span>
			<Star weight="fill" fill="yellow" />
			<span class="mx-1">
				{$t("settings.footer.3")}
				<button on:click={() => invoke("open_url", { url: "https://github.com/sponsors/nekename" })} class="underline">{$t("settings.footer.4")}</button>
			</span>
			<Heart weight="fill" fill="fuchsia" />
			<span class="ml-1">{$t("settings.footer.5")}</span>
		</div>
	</svelte:fragment>
</Popup>

