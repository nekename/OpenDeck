<script lang="ts">
    import Plus from "phosphor-svelte/lib/Plus";
    import X from "phosphor-svelte/lib/X";
    import Trash from "phosphor-svelte/lib/Trash";
    import TwitchLogo from "phosphor-svelte/lib/TwitchLogo";

    import { t } from "$lib/i18n";
    import { invoke } from "@tauri-apps/api/core";
    import { listen } from "@tauri-apps/api/event";
    import { onMount } from "svelte";

    type LinkedAccount = {
        service: string;
        uniqueIdentifier: string;
        displayName: string;
    };

    let isDropdownOpen = false;
    let accounts: LinkedAccount[] = [];

    function handleDropdownClick() {
        isDropdownOpen = !isDropdownOpen;
    }

    function handleDropdownFocusLoss(event: FocusEvent) {
        const currentTarget = event.currentTarget as HTMLElement;
        const relatedTarget = event.relatedTarget as HTMLElement | null;
        if (relatedTarget && currentTarget.contains(relatedTarget)) return;
        isDropdownOpen = false;
    }

    async function refreshAccounts() {
        accounts = await invoke("get_accounts");
    }

    onMount(() => {
        refreshAccounts();
        const unlisten = listen<LinkedAccount[]>("accounts_updated", (event) => {
            accounts = event.payload;
        });
        return () => { unlisten.then((fn) => fn()); };
    });

    async function connectTwitch() {
        isDropdownOpen = false;
        await invoke("add_twitch_account");
    }

    async function removeAccount(account: LinkedAccount) {
        await invoke("remove_account", {
            service: account.service,
            uniqueIdentifier: account.uniqueIdentifier,
        });
        await refreshAccounts();
    }
</script>

<div>
    <h2 class="m-2 font-semibold text-xl text-neutral-300">{$t("accounts.button")}</h2>

    <div class="m-2 space-y-4">
        <div class="relative inline-block" on:focusout={handleDropdownFocusLoss}>
            <button
                type="button"
                class="flex items-center space-x-2 px-3 py-1.5 text-sm text-neutral-300 bg-neutral-700 hover:bg-neutral-600 transition-colors border border-neutral-600 rounded-lg"
                on:click={handleDropdownClick}>
                {#if isDropdownOpen}
                    <X size="18" weight="bold" />
                {:else}
                    <Plus size="18" weight="bold" />
                {/if}
                <span>{$t("accounts.add")}</span>
            </button>

            {#if isDropdownOpen}
                <ul class="absolute left-0 mt-1 p-1.5 shadow-lg bg-neutral-950 border border-neutral-700 rounded-lg w-52 z-40">
                    <li>
                        <button
                            type="button"
                            class="flex items-center w-full px-2 py-1.5 text-sm text-neutral-300 hover:bg-neutral-700 rounded-md"
                            on:mousedown|preventDefault={connectTwitch}>
                            <TwitchLogo size="20" class="mr-2 text-purple-400" />
                            <span>Twitch</span>
                        </button>
                    </li>
                </ul>
            {/if}
        </div>

        {#if accounts.length === 0}
            <p class="text-sm text-neutral-400">{$t("accounts.not.linked")}</p>
        {:else}
            <div class="space-y-2 max-w-md">
                {#each accounts as account}
                    <div class="flex items-center justify-between px-3 py-2 bg-neutral-800 border border-neutral-700 rounded-lg">
                        <div class="flex items-center space-x-2">
                            <TwitchLogo size="20" class="text-purple-400" />
                            <div>
                                <div class="text-sm font-medium text-neutral-200">{account.displayName}</div>
                                <div class="text-xs text-neutral-400 capitalize">{account.service} · ID {account.uniqueIdentifier}</div>
                            </div>
                        </div>
                        <button
                            type="button"
                            class="p-1.5 text-neutral-400 hover:text-red-400 transition-colors"
                            title="{$t("accounts.remove")}"
                            on:click={() => removeAccount(account)}>
                            <Trash size="18" />
                        </button>
                    </div>
                {/each}
            </div>
        {/if}
    </div>
</div>



