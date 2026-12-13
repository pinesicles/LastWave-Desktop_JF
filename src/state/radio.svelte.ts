// Endless radio: when the queue is about to run out, keeps adding songs from your Jellyfin library that fit what you
// like right now, seeded by the last song in the queue. Off by default; the DJ has its own top-up and is left alone.
import { ipcInvoke } from '$src/lib/ipc';
import { connectStore } from '$src/state/connect.svelte';
import { djStore, type DjPick } from '$src/state/dj.svelte';
import { jfToTrack, jellyfinStore } from '$src/state/jellyfin.svelte';
import { playerStore } from '$src/state/player.svelte';

const KEY = 'jw.radio.on';

class RadioStore {
  enabled = $state(false);
  busy = $state(false);
  message = $state('');
  private started = false;

  init() {
    if (this.started) return;
    this.started = true;
    try {
      this.enabled = localStorage.getItem(KEY) === '1';
    } catch { /* storage unavailable */ }
    playerStore.on('trackChange', () => void this.check());
  }

  setEnabled(on: boolean) {
    this.enabled = on;
    try { localStorage.setItem(KEY, on ? '1' : '0'); } catch { /* ignore */ }
    if (on) void this.check();
  }

  private async batch(seedId: string | null): Promise<DjPick[] | null> {
    const keys = playerStore.queue.map((t) => t.videoId ?? '');
    const picks = await ipcInvoke<DjPick[]>('radio_batch', { queueKeys: keys, seedId, limit: 25 });
    return picks && picks.length ? picks : null;
  }

  private seedOf(): string | null {
    const last = playerStore.queue[playerStore.queue.length - 1] ?? playerStore.currentTrack;
    const v = last?.videoId ?? '';
    return v.startsWith('jf:') ? v.slice(3) : null;
  }

  /** Called on every song change: tops the queue up when it is nearly empty. */
  private async check() {
    if (!this.enabled || this.busy || djStore.active || connectStore.target || !jellyfinStore.linked) return;
    if (!playerStore.currentTrack) return;
    const left = playerStore.queue.length - playerStore.currentIndex - 1;
    if (left > 1) return;
    this.busy = true;
    try {
      const picks = await this.batch(this.seedOf());
      if (picks) playerStore.addToQueueAll(picks.map((p) => jfToTrack(p.track)));
    } finally {
      this.busy = false;
    }
  }

  /** Starts playing a radio now, from the current song if it is on your server, otherwise from your taste. */
  async start() {
    if (this.busy || !jellyfinStore.linked) return;
    this.busy = true;
    this.message = '';
    try {
      const cur = playerStore.currentTrack?.videoId ?? '';
      const seed = cur.startsWith('jf:') ? cur.slice(3) : null;
      const picks = await this.batch(seed);
      if (!picks) {
        this.message = 'Nothing new to play right now.';
        return;
      }
      djStore.stop();
      const tracks = picks.map((p) => jfToTrack(p.track));
      playerStore.playTrack(tracks[0], tracks);
      this.setEnabled(true);
    } finally {
      this.busy = false;
    }
  }
}

export const radioStore = new RadioStore();
