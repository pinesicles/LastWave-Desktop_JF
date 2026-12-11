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

  lbSetLove(artist: string, title: string, loved: boolean) {
    return ipcInvoke<boolean>('lb_set_love', { artist, title, loved });
  }
  lbRecommendations(count = 24) { return ipcInvoke<LbRec[]>('lb_recommendations', { count }); }
}

export const servicesStore = new ServicesStore();
