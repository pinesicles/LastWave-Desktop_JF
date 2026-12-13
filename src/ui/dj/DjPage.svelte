<script lang="ts">
  import { onMount } from 'svelte';
  import { djStore, type DjRequest } from '$src/state/dj.svelte';
  import { jellyfinStore } from '$src/state/jellyfin.svelte';
  import { playerStore } from '$src/state/player.svelte';
  import { radioStore } from '$src/state/radio.svelte';
  import Artwork from '$src/ui/components/Artwork.svelte';
  import Buttons from '$src/ui/components/Buttons.svelte';
  import Input from '$src/ui/components/Input.svelte';
  import { waveSmoothScroll } from '$src/ui/theme/smoothScroll';
  import WaveIcon from '$src/ui/theme/WaveIcon.svelte';

  let text = $state('');

  onMount(() => {
    djStore.init();
    radioStore.init();
    void jellyfinStore.refresh().then(() => djStore.loadChips());
  });

  const quick: { label: string; req: Partial<DjRequest> }[] = [
    { label: 'Pick for me', req: { kind: 'auto' } },
    { label: 'My tops', req: { kind: 'tops' } },
    { label: 'Something new', req: { kind: 'discover' } },
    { label: 'Back in time', req: { kind: 'back' } },
  ];
  const go = (req: Partial<DjRequest>) =>
    void djStore.start({ kind: 'auto', name: '', from: 0, to: 0, label: '', title: '', artist: '', itemId: '', ...req });
  const submit = (e: Event) => {
    e.preventDefault();
    void djStore.start(text.trim());
  };

  const cur = $derived(djStore.current);
  const nowTrack = $derived(playerStore.currentTrack);
  const upcoming = $derived(djStore.upcoming);
</script>

<div class="h-full overflow-y-auto px-6 py-5" use:waveSmoothScroll>
  <div class="mx-auto flex max-w-[760px] flex-col gap-5">
    <header class="flex items-center gap-3">
      <WaveIcon name="sparkles" size={22} />
      <div class="min-w-0 flex-1">
        <h1 class="text-[22px] font-semibold">DJ</h1>
        <p class="text-[12.5px] text-[var(--lw-text-secondary)]">Plays from your Jellyfin library, shaped by what you like right now.</p>
      </div>
      <Buttons variant="toggle" size="sm" active={djStore.voice} onclick={() => djStore.setVoice(!djStore.voice)}>
        Voice {djStore.voice ? 'on' : 'off'}
      </Buttons>
    </header>

    {#if !jellyfinStore.linked}
      <p class="rounded-[12px] border border-[var(--lw-outline-soft)] p-4 text-[13px]">Sign in to Jellyfin first, from the Jellyfin page.</p>
    {:else}
      <form class="flex items-center gap-2" onsubmit={submit}>
        <div class="min-w-0 flex-1">
          <Input bind:value={text} placeholder="Ask for anything: chill, the 90s, rock, a song or artist…" />
        </div>
        <Buttons variant="primary" type="submit" disabled={djStore.busy}>{djStore.busy ? 'Thinking…' : 'Play'}</Buttons>
      </form>

      <div class="flex flex-wrap gap-2">
        {#each quick as q (q.label)}
          <Buttons variant="chip" size="sm" disabled={djStore.busy} onclick={() => go(q.req)}>{q.label}</Buttons>
        {/each}
        {#each djStore.moods as m (m)}
          <Buttons variant="chip" size="sm" disabled={djStore.busy} onclick={() => go({ kind: 'mood', name: m })}>{m}</Buttons>
        {/each}
        {#each djStore.chips as g (g)}
          <Buttons variant="chip" size="sm" disabled={djStore.busy} onclick={() => go({ kind: 'genre', name: g })}>{g}</Buttons>
        {/each}
      </div>

      <section class="flex flex-col gap-2 rounded-[14px] border border-[var(--lw-outline-soft)] p-4">
        <div class="flex items-center gap-3">
          <div class="min-w-0 flex-1">
            <h3 class="text-[14px] font-semibold">Endless radio</h3>
            <p class="text-[12px] text-[var(--lw-text-secondary)]">When the queue is about to end, keep adding songs from your library that fit what you like right now.</p>
          </div>
          <Buttons variant="toggle" size="sm" active={radioStore.enabled} onclick={() => radioStore.setEnabled(!radioStore.enabled)}>
            {radioStore.enabled ? 'On' : 'Off'}
          </Buttons>
        </div>
        <div class="flex items-center gap-2">
          <Buttons size="sm" disabled={radioStore.busy} onclick={() => void radioStore.start()}>
            {radioStore.busy ? 'Thinking…' : nowTrack ? 'Start radio from this song' : 'Start radio from my taste'}
          </Buttons>
          {#if radioStore.message}<span class="text-[12px] text-[var(--lw-text-secondary)]">{radioStore.message}</span>{/if}
        </div>
      </section>

      {#if djStore.message}
        <p class="text-[12.5px] text-[var(--lw-text-secondary)]">{djStore.message}</p>
      {/if}

      {#if djStore.active && nowTrack}
        <section class="flex flex-col gap-3 rounded-[14px] border border-[var(--lw-outline-soft)] p-4">
          <div class="text-[11.5px] uppercase tracking-wide text-[var(--lw-text-secondary)]">{djStore.theme}</div>
          <div class="flex items-center gap-3">
            <Artwork src={nowTrack.artworkUrl} alt="" class="h-16 w-16 rounded-[10px]" />
            <div class="min-w-0 flex-1">
              <div class="truncate text-[15px] font-semibold">{nowTrack.title}</div>
              <div class="truncate text-[12.5px] text-[var(--lw-text-secondary)]">{nowTrack.artist}</div>
              {#if cur}<div class="mt-0.5 truncate text-[12px] text-[var(--lw-text-secondary)]">{cur.why}</div>{/if}
            </div>
          </div>
          <div class="flex flex-wrap gap-2">
            <Buttons variant="secondary" size="sm" disabled={!cur} onclick={() => djStore.thumb(true)}>Love it</Buttons>
            <Buttons variant="secondary" size="sm" disabled={!cur} onclick={() => djStore.thumb(false)}>Not for me</Buttons>
            <Buttons variant="secondary" size="sm" disabled={!cur} onclick={() => djStore.skipCategory()}>No more like this</Buttons>
            <Buttons variant="ghost" size="sm" onclick={() => djStore.stop()}>Stop DJ</Buttons>
          </div>
        </section>

        {#if upcoming.length}
          <section class="flex flex-col gap-1">
            <h3 class="text-[13px] font-semibold">Up next</h3>
            {#each upcoming as p (p.track.videoId)}
              <div class="flex items-center gap-3 rounded-[10px] px-2 py-1.5">
                <div class="min-w-0 flex-1">
                  <div class="truncate text-[13px]">{p.track.title}</div>
                  <div class="truncate text-[12px] text-[var(--lw-text-secondary)]">{p.track.artist} · {p.why}</div>
                </div>
              </div>
            {/each}
          </section>
        {/if}
      {/if}
    {/if}
  </div>
</div>
