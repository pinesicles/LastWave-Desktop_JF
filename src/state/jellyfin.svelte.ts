// JellyWave: the linked Jellyfin account and its library (backend: src-tauri/src/integrations/jellyfin).
import { ipcInvoke, ipcInvokeOrThrow } from '$src/lib/ipc';
import type { AudioQualityTier, Track } from '$src/state/types';

export interface JfStatus {
  serverUrl: string;
  serverName: string;
  serverVersion: string;
  userName: string;
  userId: string;
  deviceId: string;
}

export interface JfServerInfo {
  serverUrl: string;
  serverName: string;
  version: string;
  id: string;
}

export interface JfTrack {
  id: string;
  videoId: string;
  title: string;
  artist: string;
  artists: string[];
  album: string;
  albumId: string;
  durationSec: number;
  artworkUrl: string;
  codec: string;
  container: string;
  bitrateKbps: number;
  sampleRateHz: number;
  bitDepth: number;
  isLossless: boolean;
  isFavorite: boolean;
  genres: string[];
  year: number;
  trackNumber: number;
  discNumber: number;
  playCount: number;
  playlistItemId: string;
}

export interface JfAlbum {
  id: string;
  title: string;
  artist: string;
  year: number;
  artworkUrl: string;
  trackCount: number;
  isFavorite: boolean;
  genres: string[];
}

export interface JfArtist {
  id: string;
  name: string;
  artworkUrl: string;
  isFavorite: boolean;
}

export interface JfPlaylist {
  id: string;
  name: string;
  artworkUrl: string;
  trackCount: number;
}

export interface JfPage<T> {
  items: T[];
  total: number;
  start: number;
}

export interface JfSearch {
  tracks: JfTrack[];
  albums: JfAlbum[];
  artists: JfArtist[];
}

function tierFor(t: JfTrack): AudioQualityTier {
  if (t.isLossless) {
    if (t.sampleRateHz >= 176_000) return 'hiRes192';
    if (t.sampleRateHz >= 88_000 || t.bitDepth > 16) return 'hiRes96';
    return 'cdFlac';
  }
  return t.bitrateKbps >= 256 ? 'high' : 'dataSaver';
}

/** Jellyfin track → the app's Track. `videoId` keeps the `jf:` prefix so the backend streams it from the server. */
export function jfToTrack(t: JfTrack): Track {
  return {
    id: t.videoId,
    videoId: t.videoId,
    title: t.title || 'Unknown Title',
    artist: t.artist || 'Unknown Artist',
    artists: t.artists.length ? t.artists : [t.artist || 'Unknown Artist'],
    album: t.album,
    albumId: t.albumId || undefined,
    durationSec: Math.round(t.durationSec),
    artworkUrl: t.artworkUrl,
    accentColor: '#7c9bff',
    qualityTier: tierFor(t),
    sampleRateHz: t.sampleRateHz,
    bitDepth: t.bitDepth,
    codec: t.codec,
    bitrateKbps: t.bitrateKbps,
  };
}

class JellyfinStore {
  status = $state<JfStatus | null>(null);
  loaded = $state(false);
  busy = $state(false);
  error = $state<string | null>(null);
  maxStreamKbps = $state(0);

  get linked(): boolean {
    return this.status !== null;
  }

  async refresh() {
    this.status = (await ipcInvoke<JfStatus | null>('jf_status')) ?? null;
    this.maxStreamKbps = (await ipcInvoke<number>('jf_get_max_stream_kbps')) ?? 0;
    this.loaded = true;
  }

  async login(serverUrl: string, username: string, password: string): Promise<boolean> {
    this.busy = true;
    this.error = null;
    try {
      const s = await ipcInvokeOrThrow<JfStatus>('jf_login', { serverUrl, username, password });
      this.status = s;
      return s !== null;
    } catch (e) {
      this.error = typeof e === 'string' ? e : e instanceof Error ? e.message : 'Sign-in failed';
      return false;
    } finally {
      this.busy = false;
    }
  }

  async logout() {
    await ipcInvoke('jf_logout');
    this.status = null;
  }

  async setMaxStreamKbps(kbps: number) {
    this.maxStreamKbps = kbps;
    await ipcInvoke('jf_set_max_stream_kbps', { kbps });
  }

  discover(): Promise<JfServerInfo[] | null> {
    return ipcInvoke<JfServerInfo[]>('jf_discover');
  }

  // Library calls. Each returns null on failure (ipcInvoke logs it); pages show an error state.
  tracks(start: number, limit: number, favoritesOnly = false, sortBy = 'SortName') {
    return ipcInvoke<JfPage<JfTrack>>('jf_tracks', { start, limit, favoritesOnly, sortBy });
  }
  albums(start: number, limit: number, favoritesOnly = false) {
    return ipcInvoke<JfPage<JfAlbum>>('jf_albums', { start, limit, favoritesOnly });
  }
  artists(start: number, limit: number, favoritesOnly = false) {
    return ipcInvoke<JfPage<JfArtist>>('jf_artists', { start, limit, favoritesOnly });
  }
  artistAlbums(artistId: string) {
    return ipcInvoke<JfAlbum[]>('jf_artist_albums', { artistId });
  }
  artistTopSongs(artistId: string, limit = 25) {
    return ipcInvoke<JfTrack[]>('jf_artist_top_songs', { artistId, limit });
  }
  albumTracks(albumId: string) {
    return ipcInvoke<JfTrack[]>('jf_album_tracks', { albumId });
  }
  playlists() {
    return ipcInvoke<JfPlaylist[]>('jf_playlists');
  }
  playlistTracks(playlistId: string) {
    return ipcInvoke<JfTrack[]>('jf_playlist_tracks', { playlistId });
  }
  search(term: string) {
    return ipcInvoke<JfSearch>('jf_search', { term, limit: 50 });
  }
  setFavorite(itemId: string, favorite: boolean) {
    return ipcInvoke('jf_set_favorite', { itemId, favorite });
  }
  createPlaylist(name: string, itemIds: string[] = []) {
    return ipcInvoke<string>('jf_create_playlist', { name, itemIds });
  }
  addToPlaylist(playlistId: string, itemIds: string[]) {
    return ipcInvoke('jf_add_to_playlist', { playlistId, itemIds });
  }
  removeFromPlaylist(playlistId: string, entryIds: string[]) {
    return ipcInvoke('jf_remove_from_playlist', { playlistId, entryIds });
  }
  moveInPlaylist(playlistId: string, entryId: string, newIndex: number) {
    return ipcInvoke('jf_move_in_playlist', { playlistId, entryId, newIndex });
  }
  renamePlaylist(playlistId: string, name: string) {
    return ipcInvoke('jf_rename_playlist', { playlistId, name });
  }
  deleteItem(itemId: string) {
    return ipcInvoke('jf_delete_item', { itemId });
  }
  similarAlbums(albumId: string) {
    return ipcInvoke<JfAlbum[]>('jf_similar_albums', { albumId, limit: 12 });
  }
  similarArtists(artistId: string) {
    return ipcInvoke<JfArtist[]>('jf_similar_artists', { artistId, limit: 12 });
  }
}

export const jellyfinStore = new JellyfinStore();
