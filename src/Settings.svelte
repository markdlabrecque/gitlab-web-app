<script lang="ts">
  import * as api from "./api";

  let { firstRun, onsaved }: { firstRun: boolean; onsaved: () => void } = $props();

  let url = $state("");
  let token = $state("");
  let busy = $state(false);
  let error = $state("");
  let first: HTMLInputElement;

  $effect(() => {
    first.focus();
    api.getSettings().then((settings) => (url ||= settings.url ?? ""));
  });

  async function save(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    error = "";
    try {
      await api.saveSettings(url, token);
      onsaved();
    } catch (reason) {
      error = String(reason);
    } finally {
      busy = false;
    }
  }

  async function rebuild() {
    await api.resync();
    onsaved();
  }
</script>

<form onsubmit={save}>
  <h1>{firstRun ? "Connect to your GitLab" : "Settings"}</h1>
  <label>
    GitLab address
    <input bind:this={first} bind:value={url} placeholder="https://gitlab.example.com" spellcheck="false" />
  </label>
  <label>
    Personal access token
    <input
      type="password"
      bind:value={token}
      autocomplete="off"
      placeholder={firstRun ? "" : "Leave empty to keep the current token"}
    />
  </label>
  <p>
    Search needs a token with only the <code>read_api</code> scope. It is kept in your system keychain.
    Create one in GitLab under Preferences, Access tokens.
  </p>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  <div>
    <button type="submit" class="primary" disabled={busy}>{busy ? "Checking…" : "Save"}</button>
    {#if !firstRun}
      <button type="button" disabled={busy} onclick={rebuild}>Sync everything again</button>
    {/if}
  </div>
</form>

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 20px 24px;
    overflow-y: auto;
  }
  h1 {
    margin: 0;
    font-size: 18px;
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }
  input {
    padding: 9px 10px;
    font: inherit;
    color: inherit;
    background: #28272d;
    border: 1px solid #737278;
    border-radius: 4px;
  }
  input:focus-visible,
  button:focus-visible {
    outline: 2px solid #9475db;
    outline-offset: 1px;
  }
  p {
    margin: 0;
    font-size: 13px;
    color: #bfbfc3;
  }
  .error {
    color: #f6b5a8;
  }
  div {
    display: flex;
    gap: 10px;
  }
  button {
    padding: 8px 14px;
    font: inherit;
    color: inherit;
    background: transparent;
    border: 1px solid #737278;
    border-radius: 4px;
  }
  .primary {
    background: #6b4fbb;
    border-color: #6b4fbb;
  }
  button:disabled {
    opacity: 0.6;
  }
</style>
