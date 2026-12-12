// Taste engine (backend: src-tauri/src/integrations/jellywave/taste.rs). Records what you play and skip, keeps the
// "what I've learned" report, and syncs the play log with your other devices through the Jellyfin server.
import { ipcInvoke } from '$src/lib/ipc';
import { jellyfinStore } from '$src/state/jellyfin.svelte';
import { playerStore } from '$src/state/player.svelte';
import type { Track } from '$src/state/types';

export interface LearnedItem { name: string; detail: string; entity?: string | null }
export interface DayLearned { label: string; hours: string; plays: number; genres: LearnedItem[]; artists: LearnedItem[] }
export interface DeviceInfo { name: string; plays: number; at: number; thisDevice: boolean }
export interface Learned {
  plays: number;
  days: number;
  ready: boolean;
  dayParts: DayLearned[];
  loved: LearnedItem[];
  avoided: LearnedItem[];
  returned: LearnedItem[];
  categorySkips: LearnedItem[];
  thumbsUp: number;
  thumbsDown: number;
  forgotten: LearnedItem[];
  devices: DeviceInfo[];
}

interface Playing { track: Track; lastMs: number; durMs: number }

class TasteStore {
  learned = $state<Learned | null>(null);
  syncing = $state(false);
  lastSync = $state<number | null>(null);
  syncError = $state<string | null>(null);

  private started = false;
  private cur: Playing | null = null;

  start() {
    if (this.started) return;
    this.started = true;
    playerStore.on('trackChange', () => this.tick());
    setInterval(() => this.tick(), 1000);
    setInterval(() => void this.sync(), 5 * 60_000);
    setTimeout(() => void this.sync(), 4000);
  }

  // ---- recording ----------------------------------------------------------------------------

  private tick() {
    const t = playerStore.currentTrack;
    const posMs = Math.round(playerStore.positionSec * 1000);
    const durMs = Math.round((playerStore.durationSec || t?.durationSec || 0) * 1000);
    if (this.cur && (!t || t.id !== this.cur.track.id)) this.finish(false);
    if (this.cur && t && posMs < this.cur.lastMs - 5000 && this.cur.lastMs > 0.8 * this.cur.durMs) {
      this.finish(true); // repeat: the song ended and started over
    }
    if (t && !this.cur) this.cur = { track: t, lastMs: 0, durMs };
    if (t && this.cur) {
      if (posMs > 0) this.cur.lastMs = posMs;
      if (durMs > 0) this.cur.durMs = durMs;
    }
  }

  private finish(forceComplete: boolean) {
    const c = this.cur;
    this.cur = null;
    if (!c || c.lastMs <= 0) return;
    const completed = forceComplete || (c.durMs > 0 && c.lastMs >= c.durMs - 3000);
    const id = c.track.videoId?.startsWith('jf:') ? c.track.videoId.slice(3) : null;
    void ipcInvoke('taste_record', {
      title: c.track.title,
      artist: c.track.artist,
      album: c.track.album ?? '',
      itemId: id,
      positionMs: c.lastMs,
      durationMs: c.durMs,
      completed,
    });
  }

  // ---- report and sync ------------------------------------------------------------------------

  async refresh() {
    this.learned = (await ipcInvoke<Learned>('taste_learned')) ?? this.learned;
  }

  async sync() {
    if (!jellyfinStore.linked || this.syncing) return;
    this.syncing = true;
    const r = await ipcInvoke<{ devices: number; pushed: boolean }>('taste_sync');
    this.syncing = false;
    if (r) {
      this.lastSync = Date.now();
      this.syncError = null;
    } else {
      this.syncError = 'Could not reach your server.';
    }
    await this.refresh();
  }

  async forget(entity: string) {
    await ipcInvoke('taste_forget', { entity });
    await this.refresh();
    void this.sync();
  }

  async restoreForgotten() {
    await ipcInvoke('taste_restore_forgotten');
    await this.refresh();
    void this.sync();
  }

  async reset() {
    await ipcInvoke('taste_reset');
    await this.refresh();
    void this.sync();
  }

  /** A thumb on a DJ pick (`up` / `down`) or a skipped category (`cat`). Entities are `a:artist` / `g:genre`. */
  feedback(kind: 'up' | 'down' | 'cat', entities: string[]) {
    void ipcInvoke('taste_feedback', { kind, entities }).then(() => void this.sync());
  }
}

export const tasteStore = new TasteStore();
