<script lang="ts">
  import { connectStore } from '$src/state/connect.svelte';
  import { windowState } from '$src/app/window.svelte';
  import { ipcInvoke } from '$src/lib/ipc';
  import { featuresStore } from '$src/state/features.svelte';
  import { servicesStore } from '$src/state/jellywaveServices.svelte';
  import Buttons from '$src/ui/components/Buttons.svelte';
  import { waveSmoothScroll } from '$src/ui/theme/smoothScroll';
  import WaveIcon from '$src/ui/theme/WaveIcon.svelte';

  interface Credit { role: string; name: string; detail?: string | null }
  interface Behind {
    story?: { text: string; source: string; url?: string | null } | null;
    credits: Credit[];
    album?: string | null;
    released?: string | null;
    genres: string[];
    annotations: { fragment: string; text: string; verified: boolean }[];
    geniusUrl?: string | null;
  }

  const track = $derived(connectStore.shownTrack);
  let data = $state<Behind | null>(null);
  let loading = $state(false);
  let shownFor = '';

  const grouped = $derived.by(() => {
    const map = new Map<string, Credit[]>();
    for (const c of data?.credits ?? []) {
      const list = map.get(c.role) ?? [];
      list.push(c);
      map.set(c.role, list);
    }
    return [...map.entries()];
  });

  async function load(force = false) {
    const t = track;
    if (!t) return;
    const key = t.id;
    loading = true;
    const result = await ipcInvoke<Behind | null>('behind_load', {
      title: t.title,
      artist: t.artist,
      itemId: t.videoId?.startsWith('jf:') ? t.videoId.slice(3) : null,
      durationMs: t.durationSec ? t.durationSec * 1000 : null,
      force,
    });
    if (track?.id === key) {
      data = result ?? null;
      loading = false;
    }
  }

  $effect(() => {
    const id = track?.id ?? '';
    if (id === shownFor) return;
    shownFor = id;
    data = null;
    if (id) void load();
  });

  $effect(() => void servicesStore.refresh());

  // "What the lyrics mean", written by Gemini with the key restored from the phone.
  let meaning = $state<string | null>(null);
  let meaningError = $state<string | null>(null);
  let meaningLoading = $state(false);
  const meaningCache = new Map<string, string>();

  async function explain() {
    const t = track;
    if (!t) return;
    const key = t.id;
    const cached = meaningCache.get(key);
    if (cached) { meaning = cached; meaningError = null; return; }
    meaningLoading = true;
    meaningError = null;
    try {
      let doc = featuresStore.lyricsByTrack[key];
      if (!doc) {
        await featuresStore.fetchLyricsForTrack(t, { silent: true });
        doc = featuresStore.lyricsByTrack[key];
      }
      const text = (doc?.lines ?? []).map((l) => l.text).filter(Boolean).join('\n');
      const extra = [data?.story?.text, ...(data?.annotations ?? []).map((a) => `"${a.fragment}": ${a.text}`)].filter(Boolean).join('\n');
      const r = await ipcInvoke<string>('lyric_meaning', { title: t.title, artist: t.artist, lyrics: text, extra: extra || null }).catch((e) => {
        meaningError = String(e);
        return null;
      });
      if (track?.id !== key) return;
      if (r) { meaning = r; meaningCache.set(key, r); }
    } finally {
      if (track?.id === key) meaningLoading = false;
    }
  }

  $effect(() => {
    void track?.id;
    meaning = meaningCache.get(track?.id ?? '') ?? null;
    meaningError = null;
    meaningLoading = false;
  });
  $effect(() => void servicesStore.refreshGemini());

  const empty = $derived(!!data && !data.story && !data.credits.length && !data.album && !data.annotations.length);
</script>

<aside class="flex h-full w-[min(360px,100vw)] shrink-0 flex-col border-l border-[var(--lw-divider)] bg-[var(--lw-panel-translucent)] shadow-[var(--lw-shadow-panel)]">
  <div class="flex items-center gap-2 px-4 pt-3.5 pb-1">
    <h2 class="text-[18px] font-bold tracking-[-0.2px] text-[var(--lw-text-primary)]">Behind the song</h2>
    <div class="flex flex-1 justify-end gap-1">
      <Buttons variant="ghost" size="icon" tooltip="Look it up again" onclick={() => void load(true)} disabled={loading || !track}><WaveIcon name="refresh" size={14} /></Buttons>
      <Buttons variant="ghost" size="icon" tooltip="Close" onclick={() => windowState.closeRightPanel()}><WaveIcon name="close" size={14} /></Buttons>
    </div>
  </div>

  {#if track}
    <div class="px-4 pb-2">
      <div class="truncate text-[14px] font-semibold">{track.title}</div>
      <div class="truncate text-[12px] text-[var(--lw-text-secondary)]">{track.artist}</div>
    </div>
  {/if}

  <div use:waveSmoothScroll class="lw-scroll flex-1 px-4 pb-6">
    {#if !track}
      <p class="text-[12.5px] text-[var(--lw-text-secondary)]">Play a song to see who made it and what it's about.</p>
    {:else if loading && !data}
      <p class="text-[12.5px] text-[var(--lw-text-secondary)]">Looking this song up…</p>
    {:else if data}
      {#if servicesStore.geminiReady}
        <h3 class="mt-2 mb-1 text-[12px] font-semibold tracking-wide text-[var(--lw-text-secondary)] uppercase">What the lyrics mean</h3>
        {#if meaning}
          <p class="text-[13px] leading-[1.55] whitespace-pre-line">{meaning}</p>
          <p class="mt-1 text-[11px] text-[var(--lw-text-secondary)]">Written by Gemini.</p>
        {:else if meaningLoading}
          <p class="text-[12.5px] text-[var(--lw-text-secondary)]">Reading the lyrics…</p>
        {:else}
          <Buttons variant="ghost" size="sm" onclick={() => void explain()}>Explain this song</Buttons>
          {#if meaningError}<p class="mt-1 text-[12px] text-[var(--lw-text-secondary)]">{meaningError}</p>{/if}
        {/if}
      {/if}

      {#if data.story}
        <h3 class="mt-2 mb-1 text-[12px] font-semibold tracking-wide text-[var(--lw-text-secondary)] uppercase">The story</h3>
        <p class="text-[13px] leading-[1.55] whitespace-pre-line">{data.story.text}</p>
        <p class="mt-1 text-[11px] text-[var(--lw-text-secondary)]">
          From {data.story.source}{#if data.story.url}
            · <a href={data.story.url} target="_blank" rel="noreferrer" class="underline">Read more</a>{/if}
        </p>
      {/if}

      {#if data.album || data.released || data.genres.length}
        <div class="mt-4 text-[12.5px] text-[var(--lw-text-secondary)]">
          {[data.album, data.released, data.genres.join(', ')].filter(Boolean).join(' · ')}
        </div>
      {/if}

      {#each grouped as [role, people] (role)}
        <h3 class="mt-4 mb-1 text-[12px] font-semibold tracking-wide text-[var(--lw-text-secondary)] uppercase">{role}</h3>
        {#each people as p (p.name + (p.detail ?? ''))}
          <div class="text-[13px]">{p.name}{#if p.detail}<span class="text-[var(--lw-text-secondary)]"> · {p.detail}</span>{/if}</div>
        {/each}
      {/each}

      {#if data.annotations.length}
        <h3 class="mt-5 mb-1 text-[12px] font-semibold tracking-wide text-[var(--lw-text-secondary)] uppercase">Lyric notes</h3>
        {#each data.annotations as a (a.fragment)}
          <div class="mb-3 rounded-[10px] border border-[var(--lw-outline-soft)] p-2.5">
            <div class="text-[12px] italic text-[var(--lw-text-secondary)]">“{a.fragment}”</div>
            <div class="mt-1 text-[12.5px] leading-[1.5]">{a.text}</div>
          </div>
        {/each}
      {/if}

      {#if data.geniusUrl}
        <p class="mt-2 text-[11px]"><a href={data.geniusUrl} target="_blank" rel="noreferrer" class="underline text-[var(--lw-text-secondary)]">Open on Genius</a></p>
      {/if}

      {#if empty}
        <p class="text-[12.5px] text-[var(--lw-text-secondary)]">Nothing found for this song yet.</p>
      {/if}
      {#if !servicesStore.geniusConnected}
        <p class="mt-4 text-[11.5px] text-[var(--lw-text-secondary)]">Add a Genius token under Jellyfin → Server to get fuller stories, credits and lyric notes.</p>
      {/if}
    {:else}
      <p class="text-[12.5px] text-[var(--lw-text-secondary)]">Couldn't look this song up. Check your connection and try again.</p>
    {/if}
  </div>
</aside>
