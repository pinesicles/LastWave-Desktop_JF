<script lang="ts">
  import { onMount } from 'svelte';
  import { servicesStore } from '$src/state/jellywaveServices.svelte';
  import Buttons from '$src/ui/components/Buttons.svelte';
  import Input from '$src/ui/components/Input.svelte';

  let geniusToken = $state('');
  let geniusError = $state<string | null>(null);
  let dnUrl = $state('');
  let dnUser = $state('');
  let dnPass = $state('');
  let dnError = $state<string | null>(null);
  let busy = $state(false);
  let restorePass = $state('');
  let restoreMsg = $state<string | null>(null);

  onMount(() => void servicesStore.refresh());

  async function restore() {
    busy = true;
    restoreMsg = await servicesStore.restoreFromServer(restorePass);
    restorePass = '';
    busy = false;
  }
  async function saveGenius() {
    busy = true;
    geniusError = await servicesStore.connectGenius(geniusToken);
    if (!geniusError) geniusToken = '';
    busy = false;
  }
  async function saveDn() {
    busy = true;
    dnError = await servicesStore.connectDn(dnUrl, dnUser, dnPass);
    if (!dnError) dnPass = '';
    busy = false;
  }
</script>

<section class="mb-4 flex flex-col gap-2 rounded-[12px] border border-[var(--lw-outline-soft)] p-3">
  <h4 class="text-[13px] font-semibold">Restore connections from your phone</h4>
  <p class="text-[12px] text-[var(--lw-text-secondary)]">
    JellyWave keeps your Genius, DroppedNeedle, ListenBrainz, Last.fm, Spotify and YouTube Music sign-ins encrypted on your server. Enter your Jellyfin password to bring them here.
  </p>
  <form class="flex flex-wrap gap-2" onsubmit={(e) => { e.preventDefault(); void restore(); }}>
    <Input bind:value={restorePass} type="password" placeholder="Jellyfin password" ariaLabel="Jellyfin password" prefixIcon="lock" class="w-[240px]" />
    <Buttons size="sm" variant="primary" type="submit" disabled={busy || !restorePass}>Restore</Buttons>
  </form>
  {#if restoreMsg}<p class="text-[12px] text-[var(--lw-text-secondary)]">{restoreMsg}</p>{/if}
</section>

<div class="grid gap-4 md:grid-cols-2">
  <section class="flex flex-col gap-2">
    <h4 class="text-[13px] font-semibold">Genius (Behind the song)</h4>
    {#if servicesStore.geniusConnected}
      <p class="text-[12px] text-[var(--lw-text-secondary)]">Connected.</p>
      <div><Buttons size="sm" variant="danger" onclick={() => servicesStore.disconnectGenius()}>Disconnect</Buttons></div>
    {:else}
      <Input bind:value={geniusToken} placeholder="Client access token (genius.com/api-clients)" ariaLabel="Genius token" prefixIcon="lock" />
      {#if geniusError}<p class="text-[12px] text-[var(--lw-danger)]">{geniusError}</p>{/if}
      <div><Buttons size="sm" variant="primary" disabled={busy || !geniusToken.trim()} onclick={saveGenius}>Connect</Buttons></div>
    {/if}
  </section>

  <section class="flex flex-col gap-2">
    <h4 class="text-[13px] font-semibold">DroppedNeedle (album requests)</h4>
    {#if servicesStore.dn}
      <p class="text-[12px] text-[var(--lw-text-secondary)]">{servicesStore.dn.user} @ {servicesStore.dn.url}</p>
      <div><Buttons size="sm" variant="danger" onclick={() => servicesStore.disconnectDn()}>Disconnect</Buttons></div>
    {:else}
      <Input bind:value={dnUrl} placeholder="Server address" ariaLabel="DroppedNeedle address" prefixIcon="globe" />
      <Input bind:value={dnUser} placeholder="Username" ariaLabel="DroppedNeedle username" prefixIcon="contact" />
      <Input bind:value={dnPass} type="password" placeholder="Password" ariaLabel="DroppedNeedle password" prefixIcon="lock" />
      {#if dnError}<p class="text-[12px] text-[var(--lw-danger)]">{dnError}</p>{/if}
      <div><Buttons size="sm" variant="primary" disabled={busy || !dnUrl.trim() || !dnUser.trim()} onclick={saveDn}>Connect</Buttons></div>
    {/if}
  </section>
</div>
<p class="mt-3 text-[11.5px] text-[var(--lw-text-secondary)]">ListenBrainz, Last.fm, Spotify and YouTube Music are managed in Settings; restoring brings their sign-ins over.</p>
