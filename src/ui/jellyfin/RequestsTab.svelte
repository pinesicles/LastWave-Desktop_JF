<script lang="ts">
  import { onMount } from 'svelte';
  import { servicesStore, type DnAlbum, type DnRequest, type DnShelf } from '$src/state/jellywaveServices.svelte';
  import Buttons from '$src/ui/components/Buttons.svelte';
  import Input from '$src/ui/components/Input.svelte';
  import States from '$src/ui/components/States.svelte';

  let query = $state('');
  let results = $state<DnAlbum[]>([]);
  let shelves = $state<DnShelf[]>([]);
  let requests = $state<DnRequest[]>([]);
  let covers = $state<Record<string, string>>({});
  let sent = $state<Record<string, string>>({});
  let busy = $state(false);

  async function loadCover(a: DnAlbum) {
    if (!a.coverUrl || covers[a.mbid]) return;
    const data = await servicesStore.dnCover(a.coverUrl);
    if (data) covers[a.mbid] = data;
  }

  async function load() {
    const [s, r] = await Promise.all([servicesStore.dnDiscover(), servicesStore.dnRequests()]);
    shelves = s ?? [];
    requests = r ?? [];
    shelves.flatMap((sh) => sh.albums).forEach((a) => void loadCover(a));
  }

  async function search() {
    if (!query.trim()) {
      results = [];
      return;
    }
    busy = true;
    results = (await servicesStore.dnSearch(query.trim())) ?? [];
    busy = false;
  }

  async function request(a: DnAlbum) {
    const status = await servicesStore.dnRequestAlbum(a);
    if (status !== null) {
      sent[a.mbid] = status || 'queued';
      requests = (await servicesStore.dnRequests()) ?? requests;
    }
  }

  onMount(() => {
    if (servicesStore.dn) void load();
  });
</script>

{#snippet albumRow(a: DnAlbum)}
  <div class="flex items-center gap-3 rounded-[10px] p-2 hover:bg-[var(--lw-wash-hover)]">
    {#if covers[a.mbid]}<img src={covers[a.mbid]} alt="" class="h-12 w-12 rounded-[8px] object-cover" />{/if}
    <div class="min-w-0 flex-1">
      <div class="truncate text-[13px] font-semibold">{a.title}</div>
      <div class="truncate text-[11.5px] text-[var(--lw-text-secondary)]">{a.artist}{a.year ? ` · ${a.year}` : ''}</div>
    </div>
    {#if a.inLibrary}
      <span class="text-[12px] text-[var(--lw-text-secondary)]">In library</span>
    {:else if a.requested || sent[a.mbid]}
      <span class="text-[12px] text-[var(--lw-text-secondary)]">Requested</span>
    {:else}
      <Buttons size="sm" variant="primary" onclick={() => request(a)}>Request</Buttons>
    {/if}
  </div>
{/snippet}

{#if !servicesStore.dn}
  <States icon="download" title="Connect DroppedNeedle" description="Add your request server in the account panel (gear icon) to request albums you don't have yet." />
{:else}
  <form class="mb-4 flex gap-2" onsubmit={(e) => { e.preventDefault(); void search(); }}>
    <Input bind:value={query} placeholder="Find an album to request" ariaLabel="Search albums to request" prefixIcon="search" class="max-w-[420px] flex-1" />
    <Buttons type="submit" disabled={busy}>Search</Buttons>
  </form>

  {#if results.length}
    <h3 class="mb-1 text-[13px] font-semibold">Results</h3>
    {#each results as a (a.mbid)}{@render albumRow(a)}{/each}
  {/if}

  {#if requests.length}
    <h3 class="mt-5 mb-1 text-[13px] font-semibold">Your requests</h3>
    {#each requests as r (r.mbid + r.status)}
      <div class="flex items-center justify-between gap-3 rounded-[10px] p-2 text-[13px]">
        <div class="min-w-0">
          <div class="truncate font-semibold">{r.title}</div>
          <div class="truncate text-[11.5px] text-[var(--lw-text-secondary)]">{r.artist}{r.error ? ` · ${r.error}` : ''}</div>
        </div>
        <span class="shrink-0 text-[12px] text-[var(--lw-text-secondary)]">
          {r.statusLabel}{r.progress != null ? ` ${Math.round(r.progress * 100)}%` : ''}
        </span>
      </div>
    {/each}
  {/if}

  {#each shelves as shelf (shelf.title)}
    <h3 class="mt-5 mb-1 text-[13px] font-semibold">{shelf.title}</h3>
    {#each shelf.albums as a (a.mbid)}{@render albumRow(a)}{/each}
  {/each}
{/if}
