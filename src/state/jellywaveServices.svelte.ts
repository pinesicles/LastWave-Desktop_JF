// JellyWave extras: Genius, DroppedNeedle, ListenBrainz (backend: src-tauri/src/integrations/jellywave).
import { ipcInvoke, ipcInvokeOrThrow } from '$src/lib/ipc';

export interface GeniusInfo {
  url?: string | null;
  description?: string | null;
  credits: { role: string; name: string }[];
  annotations: { fragment: string; text: string; verified: boolean }[];
}
export interface DnStatus { url: string; user: string; role: string }
export interface DnAlbum {
  mbid: string; title: string; artist: string; year?: number | null;
  inLibrary: boolean; requested: boolean; coverUrl?: string | null;
}
export interface DnShelf { title: string; albums: DnAlbum[] }
export interface DnRequest {
  mbid: string; title: string; artist: string; status: string; statusLabel: string;
  progress?: number | null; error?: string | null;
}
export interface LbRec { title: string; artist: string; album?: string | null; coverUrl?: string | null }

export interface AccountPull {
  gemini?: boolean;
  outcome: 'none' | 'ok' | 'wrongPassword' | 'failed';
  genius: boolean;
  droppedNeedle: boolean;
  listenBrainz: boolean;
  lastFm: boolean;
  spotifySpDc?: string | null;
  ytCookies?: string | null;
  ytPageId?: string | null;
}
export interface Leftover { title: string; artist: string; album: string; ytId: string }

function msg(e: unknown, fallback: string): string {
  return typeof e === 'string' ? e : e instanceof Error ? e.message : fallback;
}

class ServicesStore {
  geniusConnected = $state(false);
  dn = $state<DnStatus | null>(null);

  async refresh() {
    this.geniusConnected = (await ipcInvoke<boolean>('genius_connected')) ?? false;
    this.dn = (await ipcInvoke<DnStatus | null>('dn_status')) ?? null;
  }

  async connectGenius(token: string): Promise<string | null> {
    try {
      await ipcInvokeOrThrow('genius_connect', { token });
      this.geniusConnected = true;
      return null;
    } catch (e) {
      return msg(e, 'Could not connect to Genius');
    }
  }
  async disconnectGenius() {
    await ipcInvoke('genius_disconnect');
    this.geniusConnected = false;
  }
  geniusLookup(title: string, artist: string) {
    return ipcInvoke<GeniusInfo | null>('genius_lookup', { title, artist });
  }

  async connectDn(url: string, user: string, password: string): Promise<string | null> {
    try {
      this.dn = (await ipcInvokeOrThrow<DnStatus>('dn_connect', { url, user, password })) ?? null;
      return null;
    } catch (e) {
      return msg(e, 'Could not connect');
    }
  }
  async disconnectDn() {
    await ipcInvoke('dn_disconnect');
    this.dn = null;
  }
  dnSearch(query: string) { return ipcInvoke<DnAlbum[]>('dn_search', { query }); }
  dnDiscover() { return ipcInvoke<DnShelf[]>('dn_discover'); }
  dnRequests() { return ipcInvoke<DnRequest[]>('dn_requests'); }
  dnRequestAlbum(a: DnAlbum) {
    return ipcInvoke<string>('dn_request_album', { mbid: a.mbid, title: a.title, artist: a.artist, year: a.year ?? null });
  }
  dnCover(path: string) { return ipcInvoke<string>('dn_cover', { path }); }

  /**
   * Restores connections saved by JellyWave on the phone (encrypted on the Jellyfin server with the account password).
   * Returns a one-line summary for the UI.
   */
  geminiReady = $state(false);
  async refreshGemini() { this.geminiReady = (await ipcInvoke<boolean>('gemini_status')) === true; }

  async restoreFromServer(password: string): Promise<string> {
    const r = await ipcInvoke<AccountPull>('jf_account_pull', { password });
    if (!r) return 'Could not reach the server.';
    if (r.outcome === 'none') return 'No saved connections found on this server yet. Open JellyWave on your phone first.';
    if (r.outcome === 'wrongPassword') return 'That password does not unlock the saved connections.';
    if (r.outcome !== 'ok') return 'Could not read the saved connections.';
    const got: string[] = [];
    if (r.genius) got.push('Genius');
    if (r.gemini) { got.push('Gemini'); this.geminiReady = true; }
    if (r.droppedNeedle) got.push('DroppedNeedle');
    if (r.listenBrainz) got.push('ListenBrainz');
    if (r.lastFm) got.push('Last.fm');
    if (r.spotifySpDc) {
      const st = await ipcInvoke<string>('spotify_connect_sp_dc', { raw: r.spotifySpDc });
      if (st !== null) got.push('Spotify');
    }
    if (r.ytCookies) {
      const c = await ipcInvoke('yt_connect_cookies', { cookies: r.ytCookies, profileEmail: null, pageId: r.ytPageId ?? null });
      if (c !== null) got.push('YouTube Music');
    }
    await this.refresh();
    return got.length ? `Restored: ${got.join(', ')}.` : 'Nothing to restore: no connections were saved on your phone.';
  }

  leftovers(playlistId: string) { return ipcInvoke<Leftover[]>('jf_leftovers', { playlistId }); }
  setLeftovers(playlistId: string, items: Leftover[]) { return ipcInvoke('jf_set_leftovers', { playlistId, items }); }

  lbSetLove(artist: string, title: string, loved: boolean) {
    return ipcInvoke<boolean>('lb_set_love', { artist, title, loved });
  }
  lbRecommendations(count = 24) { return ipcInvoke<LbRec[]>('lb_recommendations', { count }); }
}

export const servicesStore = new ServicesStore();
