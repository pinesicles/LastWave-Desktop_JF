// The DJ: asks the backend (src-tauri/src/integrations/jellywave/dj.rs) for sets of songs from your Jellyfin library,
// queues them, keeps topping the queue up, speaks short intros, and learns from thumbs and quick skips.
import { ipcInvoke } from '$src/lib/ipc';
import { connectStore } from '$src/state/connect.svelte';
import { jfToTrack, jellyfinStore, type JfTrack } from '$src/state/jellyfin.svelte';
import { playerStore } from '$src/state/player.svelte';
import { tasteStore } from '$src/state/taste.svelte';
import type { Track } from '$src/state/types';

export interface DjRequest {
  kind: string;
  name: string;
  from: number;
  to: number;
  label: string;
  title: string;
  artist: string;
  itemId: string;
}
export interface DjPick {
  track: JfTrack;
  tag: string;
  why: string;
  entities: string[];
  explore: boolean;
  line: string | null;
  genres: string[];
}
interface DjSet { theme: string; picks: DjPick[] }

const QUICK_SKIP_SEC = 20;
const DUCK = 0.22;

class DjStore {
  active = $state(false);
  busy = $state(false);
  theme = $state('');
  message = $state('');
  voice = $state(true);
  request = $state<DjRequest | null>(null);
  /** Everything the DJ queued this session, by Track.videoId. */
  picks = $state<Record<string, DjPick>>({});
  avoid = $state<string[]>([]);
  moods = $state<string[]>([]);
  chips = $state<string[]>([]);

  private started = false;
  private quick: Record<string, number> = {};
  private lastId: string | null = null;
  private lastPos = 0;
  private lastDur = 0;
  private lastTag: string | null = null;
  private toppingUp = false;
  private duckFrom: number | null = null;

  /** The DJ pick that is playing right now, if any. */
  get current(): DjPick | null {
    const t = playerStore.currentTrack;
    return (this.active && t && this.picks[t.videoId ?? '']) || null;
  }

  /** Upcoming picks in queue order. */
  get upcoming(): DjPick[] {
    const q = playerStore.queue.slice(playerStore.currentIndex + 1);
    return q.map((t) => this.picks[t.videoId ?? '']).filter(Boolean) as DjPick[];
  }

  init() {
    if (this.started) return;
    this.started = true;
    try {
      this.voice = localStorage.getItem('jw.dj.voice') !== '0';
    } catch { /* storage unavailable */ }
    playerStore.on('trackChange', () => void this.onTrack());
    setInterval(() => this.sample(), 1000);
    void this.loadChips();
  }

  async loadChips() {
    if (!jellyfinStore.linked) return;
    this.moods = (await ipcInvoke<string[]>('dj_moods')) ?? [];
    this.chips = (await ipcInvoke<string[]>('dj_genre_chips')) ?? [];
  }

  setVoice(on: boolean) {
    this.voice = on;
    try { localStorage.setItem('jw.dj.voice', on ? '1' : '0'); } catch { /* ignore */ }
    if (!on) this.stopSpeaking();
  }

  // ---- starting and stopping ------------------------------------------------------------------

  /** Starts a session from typed text (free-form) or a ready request. */
  async start(input: string | DjRequest) {
    if (this.busy) return;
    if (!jellyfinStore.linked) { this.message = 'Sign in to Jellyfin first.'; return; }
    this.init();
    this.busy = true;
    this.message = '';
    try {
      const req = typeof input === 'string' ? await ipcInvoke<DjRequest>('dj_parse', { text: input }) : input;
      if (!req) { this.message = 'Could not reach your server.'; return; }
      const set = await this.plan(req, [], true);
      if (!set) return;
      this.stopSpeaking();
      this.request = req;
      this.avoid = [];
      this.quick = {};
      this.picks = {};
      this.addPicks(set.picks);
      this.theme = set.theme;
      this.active = true;
      this.lastId = null;
      const tracks = set.picks.map((p) => jfToTrack(p.track));
      playerStore.playTrack(tracks[0], tracks);
    } finally {
      this.busy = false;
    }
  }

  stop(message = '') {
    this.active = false;
    this.stopSpeaking();
    this.message = message;
  }

  private async plan(req: DjRequest, queueKeys: string[], intro: boolean): Promise<DjSet | null> {
    const set = await ipcInvoke<DjSet>('dj_plan', {
      request: req,
      queueKeys,
      avoidTags: this.avoid,
      size: 6,
      intro,
    });
    if (!set || set.picks.length === 0) {
      this.message = "I couldn't find anything to play. Your server may be unreachable or has nothing that fits.";
      return null;
    }
    return set;
  }

  private addPicks(list: DjPick[]) {
    const next = { ...this.picks };
    for (const p of list) next[jfToTrack(p.track).videoId ?? ''] = p;
    this.picks = next;
  }

  // ---- following playback ---------------------------------------------------------------------

  private sample() {
    const t = playerStore.currentTrack;
    if (t && t.id === this.lastId) {
      this.lastPos = playerStore.positionSec;
      this.lastDur = playerStore.durationSec || t.durationSec || 0;
    }
  }

  private async onTrack() {
    if (!this.active) return;
    const t = playerStore.currentTrack;
    const prevId = this.lastId;
    const prevPos = this.lastPos;
    const prevDur = this.lastDur;
    const prevTag = this.lastTag;
    this.lastId = t?.id ?? null;
    this.lastPos = 0;
    this.lastDur = t?.durationSec ?? 0;
    if (!t) return;
    const pick = this.picks[t.videoId ?? ''];
    if (!pick) {
      // The listener picked something of their own: the session is over.
      this.stop();
      return;
    }
    this.lastTag = pick.tag;
    // Skipped quickly, twice in a row in the same kind of pick: stop playing that kind this session.
    if (prevId && prevTag && prevTag !== 'explore' && prevPos > 0 && prevPos < QUICK_SKIP_SEC && prevDur > QUICK_SKIP_SEC * 2) {
      this.quick[prevTag] = (this.quick[prevTag] ?? 0) + 1;
      if (this.quick[prevTag] >= 2) this.dropCategory(prevTag, 'You skipped that a couple of times, so I\'ll leave it out.');
    } else if (prevTag) {
      this.quick[prevTag] = 0;
    }
    if (pick.line && this.voice && !connectStore.target) this.speak(pick.line);
    void this.topUp();
  }

  private dropCategory(tag: string, message: string) {
    const pick = Object.values(this.picks).find((p) => p.tag === tag);
    if (pick) tasteStore.feedback('cat', pick.entities);
    if (!this.avoid.includes(tag)) this.avoid = [...this.avoid, tag];
    this.message = message;
  }

  /** Keeps two or more songs ahead; a finished "song" or "tops" session carries on as "pick for me". */
  private async topUp() {
    if (this.toppingUp || !this.active || !this.request) return;
    const left = playerStore.queue.length - playerStore.currentIndex - 1;
    if (left > 2) return;
    this.toppingUp = true;
    try {
      let req = this.request;
      if (req.kind === 'song' || req.kind === 'tops') req = { ...req, kind: 'auto' };
      const keys = playerStore.queue.map((t) => t.videoId ?? '');
      const set = await this.plan(req, keys, false);
      if (!set || !this.active) return;
      this.addPicks(set.picks);
      playerStore.addToQueueAll(set.picks.map((p) => jfToTrack(p.track)));
    } finally {
      this.toppingUp = false;
    }
  }

  // ---- feedback -------------------------------------------------------------------------------

  thumb(up: boolean) {
    const p = this.current;
    if (!p) return;
    tasteStore.feedback(up ? 'up' : 'down', p.entities);
    this.learnMood(p, up ? 1 : -1);
    if (!up) {
      if (!this.avoid.includes(p.tag) && p.tag !== 'explore') this.avoid = [...this.avoid, p.tag];
      playerStore.next();
    }
    this.message = up ? "Noted. I'll play more like this." : "Noted. I'll steer away from that.";
  }

  /** "Not this kind of thing": skips the song and leaves its whole category out for the session. */
  skipCategory() {
    const p = this.current;
    if (!p) return;
    this.dropCategory(p.tag, 'Okay, no more of those for now.');
    this.learnMood(p, -1);
    playerStore.next();
  }

  private learnMood(p: DjPick, delta: number) {
    if (this.request?.kind !== 'mood') return;
    void ipcInvoke('dj_learn_mood', { mood: this.request.name, genres: p.genres, delta, artist: p.track.artist, title: p.track.title });
  }

  // ---- speaking -------------------------------------------------------------------------------

  private speak(text: string) {
    if (typeof speechSynthesis === 'undefined') return;
    this.stopSpeaking();
    const u = new SpeechSynthesisUtterance(text);
    u.rate = 1.02;
    const done = () => {
      if (this.duckFrom !== null) playerStore.setVolume(this.duckFrom);
      this.duckFrom = null;
    };
    u.onend = done;
    u.onerror = done;
    this.duckFrom = playerStore.volume;
    playerStore.setVolume(this.duckFrom * DUCK);
    speechSynthesis.speak(u);
  }

  private stopSpeaking() {
    if (typeof speechSynthesis === 'undefined') return;
    const was = this.duckFrom;
    this.duckFrom = null;
    speechSynthesis.cancel();
    if (was !== null) playerStore.setVolume(was);
  }
}

export const djStore = new DjStore();
export type { Track };
