<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { libraryStore } from '$src/state/library.svelte';
  import { playerStore } from '$src/state/player.svelte';
  import { playTrackNow } from '$src/app/trackActions';
  import {
    jellyfinStore,
    jfToTrack,
    type JfAlbum,
    type JfArtist,
    type JfPlaylist,
    type JfSearch,
    type JfTrack,
  } from '$src/state/jellyfin.svelte';
  import type { Track } from '$src/state/types';
  import Artwork from '$src/ui/components/Artwork.svelte';
  import Buttons from '$src/ui/components/Buttons.svelte';
  import DesktopTable from '$src/ui/components/DesktopTable.svelte';
  import Input from '$src/ui/components/Input.svelte';
  import States from '$src/ui/components/States.svelte';
  import { waveSmoothScroll } from '$src/ui/theme/smoothScroll';
  import WaveIcon from '$src/ui/theme/WaveIcon.svelte';
  import JellyfinLogin from './JellyfinLogin.svelte';
  import RequestsTab from './RequestsTab.svelte';
  import { servicesStore, type Leftover } from '$src/state/jellywaveServices.svelte';
  import { mapYtTrack } from '$src/state/library.svelte';
  import { ipcInvoke } from '$src/lib/ipc';
  import TastePanel from './TastePanel.svelte';
  import ServicesPanel from './ServicesPanel.svelte';

  type Section = 'library' | 'taste' | 'server';
  type Tab = 'songs' | 'albums' | 'artists' | 'playlists' | 'favourites';
  type View =
    | { kind: 'root' }
    | { kind: 'album'; album: JfAlbum }
    | { kind: 'artist'; artist: JfArtist }
    | { kind: 'playlist'; playlist: JfPlaylist };

  const TABS: ReadonlyArray<{ id: Tab; label: string }> = [
    { id: 'songs', label: 'Songs' },
    { id: 'albums', label: 'Albums' },
    { id: 'artists', label: 'Artists' },
    { id: 'playlists', label: 'Playlists' },
    { id: 'favourites', label: 'Favourites' },
  ];
  const SECTIONS: ReadonlyArray<{ id: Section; label: string }> = [
    { id: 'library', label: 'Library' },
    { id: 'taste', label: 'Taste' },
    { id: 'server', label: 'Server' },
  ];
  const PAGE = 120;
  const QUALITY_OPTIONS: ReadonlyArray<{ kbps: number; label: string }> = [
    { kbps: 0, label: 'Original' },
    { kbps: 320, label: 'High (320 kbps)' },
    { kbps: 192, label: 'Medium (192 kbps)' },
    { kbps: 96, label: 'Low (96 kbps)' },
  ];

  let section = $state<Section>('library');
  let tab = $state<Tab>('songs');
  let view = $state<View>({ kind: 'root' });
  let loading = $state(false);
  let failed = $state(false);

  let songs = $state<JfTrack[]>([]);
  let songsTotal = $state(0);
  let albums = $state<JfAlbum[]>([]);
  let albumsTotal = $state(0);
  let artists = $state<JfArtist[]>([]);
  let artistsTotal = $state(0);
  let playlists = $state<JfPlaylist[]>([]);
  let favourites = $state<JfTrack[]>([]);
  let favAlbums = $state<JfAlbum[]>([]);
  let favArtists = $state<JfArtist[]>([]);
  let loadedTabs = $state<Record<string, boolean>>({});

  let detailTracks = $state<JfTrack[]>([]);
  let detailAlbums = $state<JfAlbum[]>([]);
  let detailLoading = $state(false);

  let query = $state('');
  let results = $state<JfSearch | null>(null);
  let searchTimer: ReturnType<typeof setTimeout> | null = null;

  let newName = $state('');
  let renaming = $state(false);
  let renameValue = $state('');
  let pick = $state('');
  let similar = $state<JfAlbum[]>([]);
  let similarArtists = $state<JfArtist[]>([]);
  let favFlags = $state<Record<string, boolean>>({});
  let ytLeft = $state<{ item: Leftover; track: Track | null }[]>([]);

  const ids = (list: JfTrack[]) => list.map((t) => t.videoId);

  async function reloadPlaylists() {
    playlists = (await jellyfinStore.playlists()) ?? playlists;
  }

  async function createPlaylist(initial: string[] = []) {
    const name = newName.trim();
    if (!name) return;
    const id = await jellyfinStore.createPlaylist(name, initial);
    if (id) newName = '';
    await reloadPlaylists();
  }

  async function saveQueueAsPlaylist() {
    const queued = playerStore.queue.filter((t) => t.videoId?.startsWith('jf:')).map((t) => t.videoId as string);
    if (!queued.length || !newName.trim()) return;
    await createPlaylist(queued);
  }

  async function addDetailToPlaylist() {
    if (!pick || !detailTracks.length) return;
    await jellyfinStore.addToPlaylist(pick, ids(detailTracks));
    pick = '';
    await reloadPlaylists();
  }

  async function removeFromOpenPlaylist(track: Track) {
    if (view.kind !== 'playlist') return;
    const entry = detailTracks.find((t) => t.videoId === track.videoId);
    if (!entry?.playlistItemId) return;
    await jellyfinStore.removeFromPlaylist(view.playlist.id, [entry.playlistItemId]);
    detailTracks = detailTracks.filter((t) => t.playlistItemId !== entry.playlistItemId);
  }

  async function renameOpenPlaylist() {
    if (view.kind !== 'playlist' || !renameValue.trim()) return;
    const name = renameValue.trim();
    await jellyfinStore.renamePlaylist(view.playlist.id, name);
    view = { kind: 'playlist', playlist: { ...view.playlist, name } };
    renaming = false;
    await reloadPlaylists();
  }

  async function deleteOpenPlaylist() {
    if (view.kind !== 'playlist') return;
    await jellyfinStore.deleteItem(view.playlist.id);
    view = { kind: 'root' };
    await reloadPlaylists();
  }

  async function toggleFavourite(id: string, current: boolean) {
    favFlags[id] = !current;
    await jellyfinStore.setFavorite(id, !current);
  }

  /** Server favourites show as hearts everywhere in the app. */
  async function syncFavouriteHearts() {
    const page = await jellyfinStore.tracks(0, 500, true);
    if (!page) return;
    const mapped = page.items.map(jfToTrack);
    libraryStore.upsertTracks(mapped);
    const have = new Set(libraryStore.likedIds);
    const fresh = mapped.map((t) => t.id).filter((id) => !have.has(id));
    if (fresh.length) libraryStore.likedIds = [...fresh, ...libraryStore.likedIds];
  }

  const songTracks = $derived(songs.map(jfToTrack));
  const favTracks = $derived(favourites.map(jfToTrack));
  const detailList = $derived(detailTracks.map(jfToTrack));
  const resultTracks = $derived((results?.tracks ?? []).map(jfToTrack));

  onMount(async () => {
    await jellyfinStore.refresh();
    if (jellyfinStore.linked) void syncFavouriteHearts();
  });

  $effect(() => {
    const wanted = tab;
    if (jellyfinStore.linked) untrack(() => void loadTab(wanted));
  });

  async function loadTab(which: Tab, more = false) {
    if (!more && loadedTabs[which]) return;
    loading = true;
    failed = false;
    try {
      if (which === 'songs') {
        const p = await jellyfinStore.tracks(more ? songs.length : 0, PAGE);
        if (!p) return void (failed = true);
        songs = more ? [...songs, ...p.items] : p.items;
        songsTotal = p.total;
      } else if (which === 'albums') {
        const p = await jellyfinStore.albums(more ? albums.length : 0, PAGE);
        if (!p) return void (failed = true);
        albums = more ? [...albums, ...p.items] : p.items;
        albumsTotal = p.total;
      } else if (which === 'artists') {
        const p = await jellyfinStore.artists(more ? artists.length : 0, PAGE);
        if (!p) return void (failed = true);
        artists = more ? [...artists, ...p.items] : p.items;
        artistsTotal = p.total;
      } else if (which === 'playlists') {
        const p = await jellyfinStore.playlists();
        if (!p) return void (failed = true);
        playlists = p;
      } else {
        const [t, a, r] = await Promise.all([
          jellyfinStore.tracks(0, 500, true),
          jellyfinStore.albums(0, 200, true),
          jellyfinStore.artists(0, 200, true),
        ]);
        if (!t) return void (failed = true);
        favourites = t.items;
        favAlbums = a?.items ?? [];
        favArtists = r?.items ?? [];
      }
      loadedTabs[which] = true;
    } finally {
      loading = false;
    }
  }

  function onSearchInput(value: string) {
    query = value;
    if (searchTimer) clearTimeout(searchTimer);
    if (!value.trim()) {
      results = null;
      return;
    }
    searchTimer = setTimeout(async () => {
      results = await jellyfinStore.search(value.trim());
    }, 250);
  }

  async function open(next: View) {
    view = next;
    detailTracks = [];
    detailAlbums = [];
    similar = [];
    similarArtists = [];
    ytLeft = [];
    renaming = false;
    pick = '';
    detailLoading = true;
    try {
      if (next.kind === 'album') {
        detailTracks = (await jellyfinStore.albumTracks(next.album.id)) ?? [];
        similar = (await jellyfinStore.similarAlbums(next.album.id)) ?? [];
      } else if (next.kind === 'playlist') {
        detailTracks = (await jellyfinStore.playlistTracks(next.playlist.id)) ?? [];
        void loadLeftovers(next.playlist.id);
      } else if (next.kind === 'artist') {
        const [top, alb] = await Promise.all([
          jellyfinStore.artistTopSongs(next.artist.id),
          jellyfinStore.artistAlbums(next.artist.id),
        ]);
        detailTracks = top ?? [];
        detailAlbums = alb ?? [];
        similarArtists = (await jellyfinStore.similarArtists(next.artist.id)) ?? [];
      }
    } finally {
      detailLoading = false;
    }
  }

  const sameSong = (l: Leftover, t: JfTrack) => {
    const n = (x: string) => x.toLowerCase().replace(/[^\p{L}\p{N}]/gu, '');
    if (!n(l.title) || n(l.title) !== n(t.title)) return false;
    const la = n(l.artist);
    const ta = n(t.artist);
    return !la || !ta || la.includes(ta) || ta.includes(la);
  };

  /** Songs a playlist import couldn't match on the server: kept in sync with the phone, played from YouTube. */
  async function loadLeftovers(playlistId: string) {
    const all = (await servicesStore.leftovers(playlistId)) ?? [];
    const still = all.filter((l) => !detailTracks.some((t) => sameSong(l, t)));
    if (still.length !== all.length) void servicesStore.setLeftovers(playlistId, still); // the server has them now
    if (view.kind !== 'playlist' || view.playlist.id !== playlistId) return;
    ytLeft = still.map((item) => ({ item, track: null }));
    for (let i = 0; i < still.length; i++) {
      const item = still[i];
      let track: Track | null = null;
      if (item.ytId) {
        track = mapYtTrack({
          videoId: item.ytId, title: item.title, artist: item.artist, album: item.album, durationSeconds: 0,
          artworkUrl: `https://i.ytimg.com/vi/${item.ytId}/mqdefault.jpg`,
        } as Parameters<typeof mapYtTrack>[0]);
      } else {
        const hits = await ipcInvoke<Parameters<typeof mapYtTrack>[0][]>('yt_search_songs', { query: `${item.title} ${item.artist}`.trim(), limit: 3 });
        if (hits?.length) track = mapYtTrack(hits[0]);
      }
      if (view.kind !== 'playlist' || view.playlist.id !== playlistId) return;
      ytLeft[i] = { item, track };
    }
  }

  function back() {
    view = { kind: 'root' };
  }

  function playAll(list: Track[], shuffle = false) {
    if (!list.length) return;
    const queue = shuffle ? [...list].sort(() => Math.random() - 0.5) : list;
    playTrackNow(queue[0], queue);
  }

  const detailTitle = $derived(
    view.kind === 'album' ? view.album.title : view.kind === 'artist' ? view.artist.name : view.kind === 'playlist' ? view.playlist.name : '',
  );
  const detailSubtitle = $derived(
    view.kind === 'album' ? `${view.album.artist}${view.album.year ? ` · ${view.album.year}` : ''}` : view.kind === 'playlist' ? `${view.playlist.trackCount} songs` : 'Artist',
  );
  const detailArt = $derived(
    view.kind === 'album' ? view.album.artworkUrl : view.kind === 'artist' ? view.artist.artworkUrl : view.kind === 'playlist' ? view.playlist.artworkUrl : '',
  );
</script>

{#if !jellyfinStore.loaded}
  <div class="p-8 text-[13px] text-[var(--lw-text-secondary)]">Loading…</div>
{:else if !jellyfinStore.linked}
  <JellyfinLogin />
{:else}
  <div class="flex h-full flex-col">
    <div class="px-6 pt-6 pb-1 md:px-8">
      <div class="flex items-center justify-between gap-3">
        <div class="min-w-0">
          <h1 class="text-[22px] leading-tight font-bold tracking-[-0.4px] text-[var(--lw-text-primary)]">Jellyfin</h1>
          <div class="truncate text-[12px] text-[var(--lw-text-secondary)]">
            {jellyfinStore.status?.serverName || jellyfinStore.status?.serverUrl} · {jellyfinStore.status?.userName}
          </div>
        </div>
        <div class="flex items-center gap-2">
          {#if section === 'library'}<Input bind:value={query} placeholder="Search your server" ariaLabel="Search Jellyfin" prefixIcon="search" oninput={onSearchInput} class="w-[240px]" />{/if}
          {#each SECTIONS as sec (sec.id)}
            <Buttons variant={section === sec.id ? 'primary' : 'ghost'} size="sm" onclick={() => { section = sec.id; view = { kind: 'root' }; query = ''; results = null; }}>{sec.label}</Buttons>
          {/each}
        </div>
      </div>

      {#if section === 'library' && view.kind === 'root' && !query.trim()}
        <div class="mt-3 flex flex-wrap items-center border-b border-[var(--lw-divider)]">
          {#each TABS as item (item.id)}
            {@const active = tab === item.id}
            <button
              type="button"
              onclick={() => (tab = item.id)}
              aria-pressed={active}
              class="mr-5 cursor-pointer border-b-2 px-0.5 py-2 text-[13.5px] transition-colors duration-[110ms] {active
                ? 'border-[var(--lw-accent)] font-semibold text-[var(--lw-text-primary)]'
                : 'border-transparent font-normal text-[var(--lw-text-secondary)] hover:text-[var(--lw-text-primary)]'}"
            >
              {item.label}
            </button>
          {/each}
        </div>
      {/if}
    </div>

    <div use:waveSmoothScroll class="lw-scroll flex-1 px-6 py-4 pb-10 md:px-8">
      {#if section === 'taste'}
        <TastePanel />
      {:else if section === 'server'}
        {@render serverPanel()}
      {:else if query.trim()}
        {#if results}
          {#if results.artists.length}
            <h3 class="mb-2 text-[13px] font-semibold">Artists</h3>
            {@render artistGrid(results.artists)}
          {/if}
          {#if results.albums.length}
            <h3 class="mt-5 mb-2 text-[13px] font-semibold">Albums</h3>
            {@render albumGrid(results.albums)}
          {/if}
          {#if resultTracks.length}
            <h3 class="mt-5 mb-2 text-[13px] font-semibold">Songs</h3>
            <DesktopTable tracks={resultTracks} />
          {/if}
          {#if !results.artists.length && !results.albums.length && !resultTracks.length}
            <States icon="search" title="Nothing found" description="Try another spelling." />
          {/if}
        {/if}
      {:else if view.kind !== 'root'}
        <div class="mb-4 flex items-center gap-4">
          <Buttons variant="ghost" size="icon" tooltip="Back" onclick={back}><WaveIcon name="arrowLeft" size={16} /></Buttons>
          <Artwork src={detailArt} label={detailTitle} kind={view.kind === 'artist' ? 'artist' : 'album'} alt={detailTitle} circle={view.kind === 'artist'} radius={10} shadow="lift" class="h-[96px] w-[96px]" />
          <div class="min-w-0">
            <div class="truncate text-[20px] font-bold tracking-[-0.3px]">{detailTitle}</div>
            <div class="truncate text-[12.5px] text-[var(--lw-text-secondary)]">{detailSubtitle}</div>
            <div class="mt-2 flex gap-2">
              <Buttons variant="primary" size="sm" onclick={() => playAll(detailList)}><WaveIcon name="play" size={14} /> Play</Buttons>
              <Buttons size="sm" onclick={() => playAll(detailList, true)}><WaveIcon name="shuffle" size={14} /> Shuffle</Buttons>
              {#if view.kind === 'album' || view.kind === 'artist'}
                {@const entity = view.kind === 'album' ? view.album : view.artist}
                {@const fav = favFlags[entity.id] ?? entity.isFavorite}
                <Buttons size="sm" variant={fav ? 'primary' : 'secondary'} tooltip={fav ? 'Remove favourite' : 'Favourite'} onclick={() => toggleFavourite(entity.id, fav)}>
                  <WaveIcon name="heart" size={14} />
                </Buttons>
              {/if}
              {#if view.kind === 'playlist'}
                <Buttons size="sm" onclick={() => { renaming = !renaming; renameValue = view.kind === 'playlist' ? view.playlist.name : ''; }}><WaveIcon name="edit" size={14} /> Rename</Buttons>
                <Buttons size="sm" variant="danger" onclick={deleteOpenPlaylist}>Delete</Buttons>
              {:else if view.kind === 'album' && playlists.length}
                <select class="rounded-[8px] border border-[var(--lw-outline)] bg-transparent px-2 text-[12.5px]" bind:value={pick} onchange={addDetailToPlaylist}>
                  <option value="">Add to playlist…</option>
                  {#each playlists as pl (pl.id)}<option value={pl.id}>{pl.name}</option>{/each}
                </select>
              {/if}
            </div>
            {#if renaming}
              <form class="mt-2 flex gap-2" onsubmit={(e) => { e.preventDefault(); void renameOpenPlaylist(); }}>
                <Input bind:value={renameValue} ariaLabel="Playlist name" class="w-[240px]" />
                <Buttons size="sm" variant="primary" type="submit">Save</Buttons>
              </form>
            {/if}
          </div>
        </div>
        {#if detailLoading}
          <div class="text-[13px] text-[var(--lw-text-secondary)]">Loading…</div>
        {:else}
          {#if detailList.length}
            {#if view.kind === 'artist'}<h3 class="mb-2 text-[13px] font-semibold">Popular</h3>{/if}
            <DesktopTable
              tracks={detailList}
              showAlbum={view.kind !== 'album'}
              removeLabel={view.kind === 'playlist' ? 'Remove from playlist' : undefined}
              onRemove={view.kind === 'playlist' ? (t) => void removeFromOpenPlaylist(t) : undefined}
            />
          {/if}
          {#if view.kind === 'playlist' && ytLeft.length}
            <h3 class="mt-6 mb-1 text-[13px] font-semibold">Not on your server</h3>
            <p class="mb-2 text-[11.5px] text-[var(--lw-text-secondary)]">These come from YouTube and stay in sync with JellyWave on your phone. They move into the list above once they are on the server.</p>
            <div class="flex flex-col">
              {#each ytLeft as row, i (i)}
                <button
                  type="button"
                  disabled={!row.track}
                  onclick={() => row.track && playTrackNow(row.track, ytLeft.flatMap((r) => (r.track ? [r.track] : [])))}
                  class="flex cursor-pointer items-center gap-3 rounded-[10px] px-2 py-1.5 text-left transition-colors hover:bg-[var(--lw-wash-hover)] disabled:cursor-default disabled:opacity-60"
                >
                  <Artwork src={row.track?.artworkUrl ?? ''} label={row.item.title} kind="album" alt={row.item.title} radius={6} class="h-[40px] w-[40px]" />
                  <div class="min-w-0 flex-1">
                    <div class="truncate text-[13px] font-medium">{row.item.title}</div>
                    <div class="truncate text-[11.5px] text-[var(--lw-text-secondary)]">{row.item.artist}{row.item.album ? ` · ${row.item.album}` : ''}</div>
                  </div>
                  <span class="rounded-[6px] bg-[var(--lw-wash-hover)] px-1.5 py-0.5 text-[10px] font-bold tracking-wide text-[var(--lw-text-secondary)]">YT</span>
                </button>
              {/each}
            </div>
          {/if}
          {#if view.kind === 'artist' && detailAlbums.length}
            <h3 class="mt-6 mb-2 text-[13px] font-semibold">Albums</h3>
            {@render albumGrid(detailAlbums)}
          {/if}
          {#if view.kind === 'artist' && similarArtists.length}
            <h3 class="mt-6 mb-2 text-[13px] font-semibold">Similar artists</h3>
            {@render artistGrid(similarArtists)}
          {/if}
          {#if view.kind === 'album' && similar.length}
            <h3 class="mt-6 mb-2 text-[13px] font-semibold">More like this</h3>
            {@render albumGrid(similar)}
          {/if}
        {/if}
      {:else if failed}
        <States icon="cloud" title="Couldn't reach the server" description="Check that the server is on and reachable from this computer.">
          {#snippet action()}
            <Buttons variant="primary" onclick={() => { loadedTabs[tab] = false; void loadTab(tab); }}>Try again</Buttons>
          {/snippet}
        </States>
      {:else if tab === 'songs'}
        {#if songTracks.length}
          <div class="mb-3 flex gap-2">
            <Buttons variant="primary" size="sm" onclick={() => playAll(songTracks)}><WaveIcon name="play" size={14} /> Play</Buttons>
            <Buttons size="sm" onclick={() => playAll(songTracks, true)}><WaveIcon name="shuffle" size={14} /> Shuffle</Buttons>
          </div>
          <DesktopTable tracks={songTracks} />
          {@render more(songs.length < songsTotal, () => loadTab('songs', true))}
        {:else if !loading}
          <States icon="music" title="No songs on this server yet" />
        {/if}
      {:else if tab === 'albums'}
        {@render albumGrid(albums)}
        {@render more(albums.length < albumsTotal, () => loadTab('albums', true))}
      {:else if tab === 'artists'}
        {@render artistGrid(artists)}
        {@render more(artists.length < artistsTotal, () => loadTab('artists', true))}
      {:else if tab === 'playlists'}
        <form class="mb-4 flex flex-wrap gap-2" onsubmit={(e) => { e.preventDefault(); void createPlaylist(); }}>
          <Input bind:value={newName} placeholder="New playlist name" ariaLabel="New playlist name" class="w-[260px]" />
          <Buttons type="submit" disabled={!newName.trim()}>Create</Buttons>
          <Buttons disabled={!newName.trim()} onclick={saveQueueAsPlaylist}>Save current queue</Buttons>
        </form>
        <div class="grid grid-cols-2 gap-4 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-6">
          {#each playlists as pl (pl.id)}
            <button type="button" onclick={() => open({ kind: 'playlist', playlist: pl })} class="lw-card-skip cursor-pointer rounded-[12px] p-1.5 text-left transition-colors hover:bg-[var(--lw-wash-hover)]">
              <Artwork src={pl.artworkUrl} label={pl.name} kind="album" alt={pl.name} radius={10} shadow="lift" class="aspect-square w-full" />
              <div class="mt-2 truncate text-[13px] font-semibold">{pl.name}</div>
              <div class="truncate text-[11.5px] text-[var(--lw-text-secondary)]">{pl.trackCount} songs</div>
            </button>
          {/each}
        </div>
        {#if !playlists.length && !loading}<States icon="playlists" title="No playlists on this server yet" />{/if}
      {:else}
        {#if favArtists.length}
          <h3 class="mb-2 text-[13px] font-semibold">Artists</h3>
          {@render artistGrid(favArtists)}
        {/if}
        {#if favAlbums.length}
          <h3 class="mt-6 mb-2 text-[13px] font-semibold">Albums</h3>
          {@render albumGrid(favAlbums)}
        {/if}
        {#if favTracks.length}
          <h3 class="mt-6 mb-2 text-[13px] font-semibold">Songs</h3>
          <DesktopTable tracks={favTracks} />
        {:else if !loading && !favAlbums.length && !favArtists.length}
          <States icon="heart" title="No favourites yet" description="Favourite songs, albums and artists on any device and they show up here." />
        {/if}
      {/if}
    </div>
  </div>
{/if}

{#snippet albumGrid(list: JfAlbum[])}
  <div class="grid grid-cols-2 gap-4 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-6">
    {#each list as album (album.id)}
      <button type="button" onclick={() => open({ kind: 'album', album })} class="lw-card-skip cursor-pointer rounded-[12px] p-1.5 text-left transition-colors hover:bg-[var(--lw-wash-hover)]">
        <Artwork src={album.artworkUrl} label={album.title} artist={album.artist} kind="album" alt={album.title} radius={10} shadow="lift" class="aspect-square w-full" />
        <div class="mt-2 truncate text-[13px] font-semibold">{album.title}</div>
        <div class="truncate text-[11.5px] text-[var(--lw-text-secondary)]">{album.artist}</div>
      </button>
    {/each}
  </div>
{/snippet}

{#snippet artistGrid(list: JfArtist[])}
  <div class="grid grid-cols-2 gap-4 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-6">
    {#each list as artist (artist.id)}
      <button type="button" onclick={() => open({ kind: 'artist', artist })} class="lw-card-skip cursor-pointer rounded-[12px] p-2 text-center transition-colors hover:bg-[var(--lw-wash-hover)]">
        <Artwork src={artist.artworkUrl} label={artist.name} kind="artist" alt={artist.name} circle shadow="lift" class="mx-auto aspect-square w-full max-w-[140px]" />
        <div class="mt-2.5 truncate text-[13px] font-semibold">{artist.name}</div>
      </button>
    {/each}
  </div>
{/snippet}

{#snippet more(show: boolean, load: () => void)}
  {#if show}
    <div class="mt-4 flex justify-center">
      <Buttons onclick={load} disabled={loading}>{loading ? 'Loading…' : 'Load more'}</Buttons>
    </div>
  {/if}
{/snippet}

{#snippet serverPanel()}
  <div class="flex flex-col gap-5">
    <section class="flex flex-col gap-3 rounded-[12px] border border-[var(--lw-outline-soft)] p-4 text-[12.5px]">
      <h3 class="text-[13px] font-semibold">Account</h3>
      <div class="text-[var(--lw-text-secondary)]">
        {jellyfinStore.status?.serverName || jellyfinStore.status?.serverUrl}
        {jellyfinStore.status?.serverVersion ? `· v${jellyfinStore.status.serverVersion}` : ''} · signed in as {jellyfinStore.status?.userName}
      </div>
      <div class="flex flex-wrap items-center gap-3">
        <label class="flex items-center gap-2">
          <span class="text-[var(--lw-text-secondary)]">Streaming quality</span>
          <select
            class="rounded-[8px] border border-[var(--lw-outline)] bg-transparent px-2 py-1"
            value={jellyfinStore.maxStreamKbps}
            onchange={(e) => jellyfinStore.setMaxStreamKbps(Number((e.currentTarget as HTMLSelectElement).value))}
          >
            {#each QUALITY_OPTIONS as o (o.kbps)}<option value={o.kbps}>{o.label}</option>{/each}
          </select>
        </label>
        <Buttons variant="danger" size="sm" onclick={() => jellyfinStore.logout()}>Unlink server</Buttons>
      </div>
    </section>
    <section class="rounded-[12px] border border-[var(--lw-outline-soft)] p-4">
      <h3 class="mb-3 text-[13px] font-semibold">Connected services</h3>
      <ServicesPanel />
    </section>
    <section>
      <h3 class="mb-2 text-[13px] font-semibold">Requests</h3>
      <RequestsTab />
    </section>
  </div>
{/snippet}
