<script lang="ts">
  import * as api from "./api";
  import Search from "./Search.svelte";
  import Settings from "./Settings.svelte";

  let status = $state<api.Status>({ phase: "syncing", message: "", items: 0 });
  let settingsOpen = $state(false);
  // Remounts the search each time the palette opens, which clears it.
  let opened = $state(0);

  const inSettings = $derived(settingsOpen || status.phase === "setup");

  $effect(() => {
    const stop = api.onStatus((next) => (status = next));
    stop.then(api.getStatus).then((now) => (status = now));
    const stopOpened = api.onOpened(() => (opened += 1));
    return () => {
      stop.then((unlisten) => unlisten());
      stopOpened.then((unlisten) => unlisten());
    };
  });

  function onkeydown(event: KeyboardEvent) {
    const toggle = (event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k";
    if (event.key !== "Escape" && !toggle) return;
    event.preventDefault();
    if (event.key === "Escape" && settingsOpen) {
      settingsOpen = false;
    } else {
      api.hidePalette();
    }
  }

  const statusText = $derived.by(() => {
    const count = `${status.items.toLocaleString()} items`;
    switch (status.phase) {
      case "syncing":
        return `Syncing… ${count}`;
      case "offline":
        return `Offline, ${count}`;
      case "failed":
        return status.message;
      default:
        return count;
    }
  });
</script>

<svelte:window {onkeydown} />

<main>
  {#if inSettings}
    <Settings
      firstRun={status.phase === "setup"}
      onsaved={() => {
        settingsOpen = false;
        status = { ...status, phase: "syncing", message: "" };
      }}
    />
  {:else}
    {#key opened}
      <Search {status} />
    {/key}
    <footer>
      <span class={{ problem: status.phase === "failed" }} title={status.message} role="status">
        {statusText}
      </span>
      <button tabindex="-1" onclick={() => (settingsOpen = true)}>Settings</button>
    </footer>
  {/if}
</main>

<style>
  :global(body) {
    margin: 0;
    font: 15px system-ui, sans-serif;
    background: #1f1e24;
    color: #ececef;
    color-scheme: dark;
    overflow: hidden;
  }
  main {
    box-sizing: border-box;
    height: 100vh;
    display: flex;
    flex-direction: column;
    border: 1px solid #7759c2;
  }
  footer {
    display: flex;
    justify-content: space-between;
    gap: 16px;
    padding: 6px 16px;
    font-size: 12px;
    color: #a4a3a8;
    border-top: 1px solid #434248;
  }
  footer span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  footer .problem {
    color: #f6b5a8;
  }
  footer button {
    padding: 0;
    font: inherit;
    color: inherit;
    background: none;
    border: 0;
  }
  footer button:hover {
    color: #ececef;
  }
</style>
