<script lang="ts">
  import { onMount } from 'svelte';
  import { jellyfinStore, type JfServerInfo } from '$src/state/jellyfin.svelte';
  import { servicesStore } from '$src/state/jellywaveServices.svelte';
  import Buttons from '$src/ui/components/Buttons.svelte';
  import Input from '$src/ui/components/Input.svelte';

  let serverUrl = $state('');
  let username = $state('');
  let password = $state('');
  let found = $state<JfServerInfo[]>([]);
  let scanning = $state(false);

  async function scan() {
    scanning = true;
    found = (await jellyfinStore.discover()) ?? [];
    scanning = false;
    if (!serverUrl && found.length === 1) serverUrl = found[0].serverUrl;
  }

  async function submit(e?: Event) {
    e?.preventDefault();
    const pw = password;
    const ok = await jellyfinStore.login(serverUrl, username, password);
    password = '';
    // Bring over the connections the phone saved on the server (best effort; the password never leaves this call).
    if (ok) void servicesStore.restoreFromServer(pw);
  }

  onMount(() => void scan());
</script>

<form class="mx-auto flex max-w-[420px] flex-col gap-3 px-6 py-12" onsubmit={submit}>
  <h2 class="text-[20px] font-bold tracking-[-0.3px] text-[var(--lw-text-primary)]">Link your Jellyfin server</h2>
  <p class="text-[12.5px] leading-[1.5] text-[var(--lw-text-secondary)]">
    One account at a time. Your music, playlists and favourites come from the server and stay in sync with JellyWave on your phone.
  </p>

  <div class="flex flex-wrap items-center gap-2">
    {#each found as server (server.serverUrl)}
      <Buttons variant="chip" size="sm" onclick={() => (serverUrl = server.serverUrl)}>{server.serverName}</Buttons>
    {/each}
    <Buttons variant="ghost" size="sm" onclick={scan} disabled={scanning}>{scanning ? 'Searching…' : 'Search network'}</Buttons>
  </div>

  <Input bind:value={serverUrl} placeholder="Server address (192.168.1.5:8096)" ariaLabel="Server address" prefixIcon="globe" />
  <Input bind:value={username} placeholder="Username" ariaLabel="Username" prefixIcon="contact" />
  <Input bind:value={password} type="password" placeholder="Password" ariaLabel="Password" prefixIcon="lock" />

  {#if jellyfinStore.error}
    <p class="text-[12.5px] text-[var(--lw-danger)]" role="alert">{jellyfinStore.error}</p>
  {/if}

  <Buttons variant="primary" type="submit" disabled={jellyfinStore.busy || !serverUrl.trim() || !username.trim()}>
    {jellyfinStore.busy ? 'Signing in…' : 'Sign in'}
  </Buttons>
</form>
