<script lang="ts">
  import { onMount } from 'svelte';
  import { dismissFlyout } from '$src/app/accessibility';
  import { connectStore } from '$src/state/connect.svelte';
  import { tasteStore } from '$src/state/taste.svelte';
  import { jellyfinStore } from '$src/state/jellyfin.svelte';
  import Artwork from '$src/ui/components/Artwork.svelte';
  import Buttons from '$src/ui/components/Buttons.svelte';
  import { waveTooltip } from '$src/ui/components/tooltip';
  import WaveIcon from '$src/ui/theme/WaveIcon.svelte';

  let open = $state(false);

  onMount(() => {
    void jellyfinStore.refresh().then(() => tasteStore.start());
  });
  $effect(() => {
    if (jellyfinStore.linked) void connectStore.start();
  });
  $effect(() => connectStore.setPanelOpen(open));

  const target = $derived(connectStore.target);
  const fmt = (ms: number) => `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, '0')}`;
</script>

{#if jellyfinStore.linked}
  <div class="relative" use:dismissFlyout={{ open, close: () => (open = false) }}>
    <button
      type="button"
      class="dock-glyph dock-press"
      onclick={() => (open = !open)}
      use:waveTooltip={target ? `Playing on ${target.name}` : 'Connect to a device'}
      aria-label="Connect to a device"
      aria-expanded={open}
      aria-pressed={connectStore.targetId !== null}
    >
      <WaveIcon name="speaker" size={15} />
    </button>

    {#if open}
      <div class="absolute right-0 bottom-[calc(100%+10px)] z-50 w-[320px] rounded-[14px] border border-[var(--lw-outline-soft)] bg-[var(--lw-surface-raised,var(--lw-surface))] p-3 shadow-xl">
        <div class="mb-2 text-[13px] font-semibold">Connect</div>

        <button
          type="button"
          onclick={() => (target ? connectStore.backToHere() : undefined)}
          class="flex w-full cursor-pointer items-center gap-3 rounded-[10px] px-2 py-2 text-left hover:bg-[var(--lw-wash-hover)]"
        >
          <WaveIcon name="miniPlayer" size={16} />
          <div class="min-w-0 flex-1">
            <div class="text-[13px] font-medium">This computer</div>
            <div class="text-[11.5px] text-[var(--lw-text-secondary)]">{target ? 'Tap to play here again' : 'Playing here'}</div>
          </div>
          {#if !target}<span class="h-2 w-2 rounded-full bg-[var(--lw-accent)]"></span>{/if}
        </button>

        {#each connectStore.sessions as s (s.id)}
          {@const active = connectStore.targetId === s.id}
          <div class="rounded-[10px] px-2 py-2 {active ? 'bg-[var(--lw-wash-hover)]' : ''}">
            <div class="flex items-center gap-3">
              {#if s.cover}
                <Artwork src={s.cover} label={s.title ?? s.name} kind="album" alt="" radius={6} class="h-[32px] w-[32px]" />
              {:else}
                <WaveIcon name="speaker" size={16} />
              {/if}
              <div class="min-w-0 flex-1">
                <div class="truncate text-[13px] font-medium">{s.name}{active ? ' · controlling' : ''}</div>
                <div class="truncate text-[11.5px] text-[var(--lw-text-secondary)]">
                  {#if s.video}Watching a video{:else if s.title}{s.paused ? 'Paused · ' : ''}{s.title}{s.artist ? ` · ${s.artist}` : ''}{:else}{s.client}{/if}
                </div>
              </div>
            </div>
            <div class="mt-1.5 flex flex-wrap gap-1.5 pl-[44px]">
              <Buttons size="sm" tooltip="Send what's playing here to this device and leave it there" onclick={() => void connectStore.push(s)}>Push</Buttons>
              <Buttons size="sm" disabled={!s.itemId || s.video} tooltip="Bring what's playing on this device to this computer" onclick={() => { void connectStore.playHere(s); open = false; }}>Pull</Buttons>
              {#if active}
                <Buttons size="sm" variant="primary" tooltip="Stop controlling it; it keeps playing" onclick={() => { connectStore.disconnect(); open = false; }}>Disconnect</Buttons>
              {:else}
                <Buttons size="sm" tooltip="Control this device from here without moving playback" onclick={() => connectStore.control(s)}>Control</Buttons>
              {/if}
            </div>
          </div>
        {/each}

        <button type="button" class="px-2 py-1 text-left text-[11.5px] text-[var(--lw-text-secondary)] underline" onclick={() => void connectStore.loadDetails()}>
          Can't see a device?
        </button>
        {#each connectStore.details as line (line)}
          <p class="px-2 text-[11px] leading-snug text-[var(--lw-text-secondary)]">{line}</p>
        {/each}

        {#if !connectStore.sessions.length}
          <p class="px-2 py-2 text-[12px] text-[var(--lw-text-secondary)]">
            {connectStore.connected ? 'No other devices are online. Open JellyWave or Jellyfin on another device signed in to this server.' : (connectStore.error || 'Connecting to your server…')}
          </p>
        {/if}

        {#if target}
          <div class="mt-2 flex items-center gap-2 rounded-[10px] border border-[var(--lw-outline-soft)] p-2">
            <div class="min-w-0 flex-1">
              <div class="truncate text-[12.5px] font-semibold">{target.title ?? 'Nothing playing'}</div>
              <div class="truncate text-[11px] text-[var(--lw-text-secondary)]">{target.name}{target.durationMs ? ` · ${fmt(target.positionMs)} / ${fmt(target.durationMs)}` : ''}</div>
            </div>
            <Buttons variant="ghost" size="icon" tooltip="Previous" onclick={() => connectStore.remote('previous')}><WaveIcon name="prev" size={14} /></Buttons>
            <Buttons variant="ghost" size="icon" tooltip={target.paused ? 'Play' : 'Pause'} onclick={() => connectStore.remote('toggle')}><WaveIcon name={target.paused ? 'play' : 'pause'} size={14} /></Buttons>
            <Buttons variant="ghost" size="icon" tooltip="Next" onclick={() => connectStore.remote('next')}><WaveIcon name="next" size={14} /></Buttons>
          </div>
          <div class="mt-2 flex gap-2"><Buttons size="sm" variant="primary" onclick={() => void connectStore.playHere()}>Bring playback here</Buttons><Buttons size="sm" onclick={() => { connectStore.disconnect(); open = false; }}>Disconnect</Buttons></div>
        {/if}

        {#if connectStore.note}<p class="mt-2 px-1 text-[11.5px] text-[var(--lw-text-secondary)]">{connectStore.note}</p>{/if}
      </div>
    {/if}
  </div>
{/if}
