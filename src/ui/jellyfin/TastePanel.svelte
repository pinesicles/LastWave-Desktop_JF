<script lang="ts">
  import { onMount } from 'svelte';
  import { jellyfinStore } from '$src/state/jellyfin.svelte';
  import { tasteStore, type LearnedItem } from '$src/state/taste.svelte';
  import Buttons from '$src/ui/components/Buttons.svelte';

  let confirmReset = $state(false);
  onMount(() => {
    void tasteStore.refresh();
    void tasteStore.sync();
  });

  const l = $derived(tasteStore.learned);
  const ago = (ms: number) => {
    const m = Math.round((Date.now() - ms) / 60000);
    return m < 1 ? 'just now' : m < 60 ? `${m} min ago` : m < 1440 ? `${Math.round(m / 60)} h ago` : `${Math.round(m / 1440)} d ago`;
  };
</script>

{#snippet list(title: string, items: LearnedItem[], canForget = true)}
  {#if items.length}
    <section class="rounded-[12px] border border-[var(--lw-outline-soft)] p-3">
      <h4 class="mb-2 text-[13px] font-semibold">{title}</h4>
      <div class="flex flex-col gap-1">
        {#each items as it (it.name + it.detail)}
          <div class="flex items-center gap-2 text-[12.5px]">
            <div class="min-w-0 flex-1">
              <div class="truncate font-medium">{it.name}</div>
              <div class="truncate text-[11.5px] text-[var(--lw-text-secondary)]">{it.detail}</div>
            </div>
            {#if canForget && it.entity}
              <Buttons variant="ghost" size="sm" onclick={() => it.entity && void tasteStore.forget(it.entity)}>Forget</Buttons>
            {/if}
          </div>
        {/each}
      </div>
    </section>
  {/if}
{/snippet}

<div class="flex flex-col gap-4">
  <section class="flex flex-col gap-2 rounded-[12px] border border-[var(--lw-outline-soft)] p-4">
    <div class="flex flex-wrap items-center gap-2">
      <h3 class="text-[13px] font-semibold">What I've learned</h3>
      <span class="text-[11.5px] text-[var(--lw-text-secondary)]">
        {#if l}{l.plays} plays over {l.days} day{l.days === 1 ? '' : 's'}{l.ready ? '' : ' · still learning (needs about 20 plays)'}{/if}
      </span>
      <div class="flex-1"></div>
      {#if jellyfinStore.linked}
        <Buttons size="sm" disabled={tasteStore.syncing} onclick={() => void tasteStore.sync()}>{tasteStore.syncing ? 'Syncing…' : 'Sync now'}</Buttons>
      {/if}
    </div>
    <p class="text-[12px] text-[var(--lw-text-secondary)]">
      Finished songs raise an artist or genre, early skips lower it, and a skip fades after a few days. Your plays are shared with your other devices through your Jellyfin server, so suggestions agree everywhere.
    </p>
    {#if l?.devices.length}
      <div class="flex flex-wrap gap-2 pt-1">
        {#each l.devices as d (d.name + d.at)}
          <span class="rounded-[8px] bg-[var(--lw-wash-hover)] px-2 py-1 text-[11.5px]">
            {d.thisDevice ? 'This computer' : d.name} · {d.plays} plays{d.at && !d.thisDevice ? ` · ${ago(d.at)}` : ''}
          </span>
        {/each}
      </div>
    {/if}
    {#if tasteStore.syncError}<p class="text-[12px] text-[var(--lw-danger,#e5484d)]">{tasteStore.syncError}</p>{/if}
    {#if !jellyfinStore.linked}<p class="text-[12px] text-[var(--lw-text-secondary)]">Link your Jellyfin server to share this with your other devices.</p>{/if}
  </section>

  {#if l}
    <div class="grid gap-4 md:grid-cols-2">
      {@render list('You love', l.loved)}
      {@render list('You tend to skip', l.avoided)}
      {@render list('Skipped, then came back', l.returned, false)}
      {@render list('Categories you skip', l.categorySkips)}
    </div>

    <section class="rounded-[12px] border border-[var(--lw-outline-soft)] p-3">
      <h4 class="mb-2 text-[13px] font-semibold">By time of day</h4>
      <div class="grid gap-3 md:grid-cols-2">
        {#each l.dayParts as p (p.label)}
          <div class="text-[12.5px]">
            <div class="font-medium">{p.label} <span class="text-[11.5px] font-normal text-[var(--lw-text-secondary)]">{p.hours} · {p.plays} plays</span></div>
            <div class="text-[11.5px] text-[var(--lw-text-secondary)]">
              {p.genres.length || p.artists.length ? [...p.genres, ...p.artists].map((x) => x.name).join(', ') : 'Not enough yet'}
            </div>
          </div>
        {/each}
      </div>
    </section>

    {#if l.thumbsUp || l.thumbsDown}
      <p class="text-[12px] text-[var(--lw-text-secondary)]">DJ feedback: {l.thumbsUp} thumbs up, {l.thumbsDown} thumbs down.</p>
    {/if}

    {#if l.forgotten.length}
      <section class="rounded-[12px] border border-[var(--lw-outline-soft)] p-3">
        <div class="mb-1 flex items-center gap-2">
          <h4 class="text-[13px] font-semibold">Ignored for suggestions</h4>
          <div class="flex-1"></div>
          <Buttons size="sm" onclick={() => void tasteStore.restoreForgotten()}>Restore all</Buttons>
        </div>
        <div class="text-[12px] text-[var(--lw-text-secondary)]">{l.forgotten.map((f) => f.name).join(', ')}</div>
      </section>
    {/if}

    <div>
      {#if confirmReset}
        <span class="mr-2 text-[12px]">Forget everything learned, on all your devices?</span>
        <Buttons size="sm" variant="danger" onclick={() => { confirmReset = false; void tasteStore.reset(); }}>Reset</Buttons>
        <Buttons size="sm" variant="ghost" onclick={() => (confirmReset = false)}>Cancel</Buttons>
      {:else}
        <Buttons size="sm" variant="ghost" onclick={() => (confirmReset = true)}>Reset learning…</Buttons>
      {/if}
    </div>
  {/if}
</div>
