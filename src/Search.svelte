<script lang="ts">
  import * as api from "./api";

  let { status }: { status: api.Status } = $props();

  const KINDS: Record<api.Kind, string> = {
    project: "Project",
    group: "Group",
    issue: "Issue",
    merge_request: "MR",
  };
  const PAGES = [
    { id: "issues", title: "Issues" },
    { id: "merge_requests", title: "Merge requests" },
    { id: "pipelines", title: "Pipelines" },
    { id: "boards", title: "Boards" },
    { id: "wiki", title: "Wiki" },
  ];

  let query = $state("");
  let hits = $state<api.Hit[]>([]);
  let selected = $state(0);
  let error = $state("");
  /** The project whose sub-pages are listed. */
  let project = $state<api.Hit | null>(null);
  let input: HTMLInputElement;
  let list: HTMLUListElement;

  const pages = $derived(
    PAGES.filter((page) => page.title.toLowerCase().includes(query.trim().toLowerCase())),
  );
  const count = $derived(project ? pages.length : hits.length);

  let latest = 0;
  $effect(() => {
    // Also runs when a sync brings new items in.
    status.items;
    if (project) return;
    const ticket = ++latest;
    api.search(query).then(
      (found) => {
        if (ticket !== latest) return;
        hits = found;
        selected = Math.min(selected, Math.max(found.length - 1, 0));
      },
      (reason) => (error = String(reason)),
    );
  });

  $effect(() => {
    list.children[selected]?.scrollIntoView({ block: "nearest" });
  });

  $effect(() => input.focus());

  function show(next: api.Hit | null) {
    project = next;
    query = "";
    selected = 0;
  }

  async function open(index: number) {
    const hit = project ?? hits[index];
    const page = project ? pages[index]?.id : undefined;
    if (!hit || (project && !page)) return;
    try {
      await api.openItem(hit, page);
    } catch (reason) {
      error = String(reason);
    }
  }

  function onkeydown(event: KeyboardEvent) {
    // Enter may be confirming text from an input method.
    if (event.isComposing) return;
    if (event.key === "ArrowDown") {
      selected = Math.min(selected + 1, Math.max(count - 1, 0));
    } else if (event.key === "ArrowUp") {
      selected = Math.max(selected - 1, 0);
    } else if (event.key === "Enter") {
      open(selected);
    } else if (event.key === "Tab") {
      if (!project && !event.shiftKey && hits[selected]?.kind === "project") show(hits[selected]);
      if (project && event.shiftKey) show(null);
    } else if (event.key === "Backspace" && project && !query) {
      show(null);
    } else {
      return;
    }
    event.preventDefault();
  }

  function reference(hit: api.Hit) {
    if (hit.iid === null) return hit.namespace;
    return `${hit.namespace}${hit.kind === "issue" ? "#" : "!"}${hit.iid}`;
  }

  function note(hit: api.Hit) {
    if (hit.archived) return "archived";
    return hit.state === "opened" ? "" : hit.state;
  }
</script>

<div class="field">
  {#if project}<span class="scope">{project.title}</span>{/if}
  <input
    bind:this={input}
    bind:value={query}
    {onkeydown}
    oninput={() => {
      selected = 0;
      error = "";
    }}
    placeholder={project ? "Go to…" : "Jump to…  #issue  !merge request"}
    aria-label="Search"
    role="combobox"
    aria-expanded="true"
    aria-controls="results"
    aria-activedescendant={count ? `result-${selected}` : undefined}
    spellcheck="false"
    autocomplete="off"
  />
</div>

{#if error}<p class="error" role="alert">{error}</p>{/if}

<ul bind:this={list} id="results" role="listbox" aria-label="Results">
  {#snippet row(index: number, content: import("svelte").Snippet)}
    <!-- The input handles the keyboard. -->
    <!-- svelte-ignore a11y_click_events_have_key_events -->
    <li
      id="result-{index}"
      role="option"
      tabindex="-1"
      aria-selected={index === selected}
      class={{ selected: index === selected }}
      onclick={() => open(index)}
    >
      {@render content()}
    </li>
  {/snippet}

  {#if project}
    {#each pages as page, i (page.id)}
      {#snippet content()}<span class="title">{page.title}</span>{/snippet}
      {@render row(i, content)}
    {/each}
  {:else}
    {#each hits as hit, i (`${hit.kind}-${hit.id}`)}
      {#snippet content()}
        <span class="kind">{KINDS[hit.kind]}</span>
        <span class="text">
          <span class={["title", { faded: note(hit) }]}>{hit.title}</span>
          <span class="reference">{reference(hit)}</span>
        </span>
        {#if note(hit)}<span class="note">{note(hit)}</span>{/if}
        {#if hit.kind === "project" && i === selected}<kbd>Tab</kbd>{/if}
      {/snippet}
      {@render row(i, content)}
    {/each}
  {/if}
</ul>
{#if count === 0}
  <p class="empty">
    {#if project || query.trim()}
      No matches{!project && status.phase === "syncing" ? " yet, still syncing" : ""}
    {:else}
      Type a title, number or path. What you open shows up here next time.
    {/if}
  </p>
{/if}

<style>
  .field {
    display: flex;
    align-items: center;
    border-bottom: 1px solid #434248;
  }
  .scope {
    flex: none;
    max-width: 40%;
    margin-left: 12px;
    padding: 3px 8px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    background: #3f3668;
    border-radius: 4px;
  }
  input {
    flex: 1;
    min-width: 0;
    padding: 14px 16px;
    font: inherit;
    font-size: 17px;
    color: inherit;
    background: transparent;
    border: 0;
    outline: none;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 6px;
    overflow-y: auto;
  }
  ul:empty {
    display: none;
  }
  li {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 7px 10px;
    border-radius: 4px;
    cursor: default;
  }
  li:hover {
    background: #2d2b38;
  }
  li.selected {
    background: #3f3668;
  }
  .kind {
    flex: none;
    width: 48px;
    font-size: 12px;
    color: #bfbfc3;
  }
  .text {
    flex: 1;
    min-width: 0;
  }
  .title,
  .reference {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .reference {
    font-size: 12px;
    color: #bfbfc3;
  }
  .faded {
    color: #bfbfc3;
  }
  .note,
  kbd {
    flex: none;
    font: inherit;
    font-size: 12px;
    color: #bfbfc3;
  }
  kbd {
    padding: 1px 6px;
    border: 1px solid #737278;
    border-radius: 4px;
  }
  .empty,
  .error {
    margin: 0;
    padding: 14px 16px;
    color: #a4a3a8;
  }
  .error {
    color: #f6b5a8;
  }
  .empty {
    flex: 1;
  }
  ul:not(:empty) {
    flex: 1;
  }
</style>
