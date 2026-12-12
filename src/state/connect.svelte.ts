// Jelly Connect: control other devices through the Jellyfin server, and be controlled
// (backend: src-tauri/src/integrations/jellyfin/connect.rs; same sessions protocol as the phone app).
import { ipcInvoke, ipcListen } from '$src/lib/ipc';
import { jellyfinStore, jfToTrack, type JfTrack } from '$src/state/jellyfin.svelte';
import { playerStore, type RemoteHook } from '$src/state/player.svelte';
import type { Track } from '$src/state/types';

export interface ConnectSession {
  id: string;
  deviceId: string;
  name: string;
  client: string;
  title: string | null;
  artist: string | null;
  cover: string | null;
  itemId: string | null;
  positionMs: number;
  durationMs: number;
  paused: boolean;
  queueIds: string[];
  video: boolean;
}

const jfId = (t: Track | null | undefined): string | null =>
  t?.videoId?.startsWith('jf:') ? t.videoId.slice(3) : null;

class ConnectStore {
  sessions = $state<ConnectSession[]>([]);
  targetId = $state<string | null>(null);
  connected = $state(false);
  error = $state('');
  details = $state<string[]>([]);
  async loadDetails() {
    this.details = (await ipcInvoke<string[]>('jf_connect_debug')) ?? ['Could not ask the server.'];
  }
  note = $state<string | null>(null);
  /** The controlled device's song and position, shaped like a local one so the dock can show it as if it played here. */
  remoteTrack = $state<Track | null>(null);
  remotePosSec = $state(0);
  remoteDurSec = $state(0);
  /** After "Disconnect": don't latch onto another device's playback again until this computer plays something. */
  detached = $state(false);
  private fetchedFor = '';
  private stampAt = 0;

  private started = false;
  private panelOpen = false;
  private missing = 0;
  private lastQueue: string[] = [];
  private lastReportedId: string | null = null;
  private lastPaused = true;
  private lastQueueSig = '';
  private autoTarget = false;
  private idle = 0;
  private noAutoUntil = 0;

  /** What the UI should show as "now playing": the controlled device's song when controlling, else the local one. */
  get shownTrack(): Track | null {
    return this.target ? this.remoteTrack : playerStore.currentTrack;
  }
  get shownPlaying(): boolean {
    const t = this.target;
    return t ? !t.paused : playerStore.isPlaying;
  }
  get shownPosition(): number {
    return this.target ? this.remotePosSec : playerStore.positionSec;
  }
  get shownDuration(): number {
    return this.target ? this.remoteDurSec : playerStore.durationSec;
  }

  /** The controlled device with its latest state, or null when playing here. */
  get target(): ConnectSession | null {
    return this.sessions.find((s) => s.id === this.targetId) ?? null;
  }

  async start() {
    if (this.started || !jellyfinStore.linked) return;
    this.started = true;
    playerStore.remoteHook = this.hook;
    await ipcListen<boolean>('jf-connect-state', (up) => (this.connected = up));
    await ipcListen<string>('jf-connect-error', (e) => (this.error = e));
    await ipcListen<ConnectSession[]>('jf-connect-sessions', (list) => this.onSessions(list));
    await ipcListen<{ itemIds: string[]; mode: string; startIndex: number; positionMs: number }>('jf-connect-play', (d) => void this.onPlay(d));
    await ipcListen<{ command: string; positionMs: number }>('jf-connect-playstate', (d) => this.onPlaystate(d));
    await ipcListen<{ volume: number }>('jf-connect-volume', (d) => playerStore.setVolume(d.volume));
    await ipcInvoke('jf_connect_start');
    playerStore.on('trackChange', () => void this.report());
    playerStore.on('playState', () => void this.report());
    playerStore.on('queueUpdate', () => void this.report());
    this.applyWatch();
    setInterval(() => void this.heartbeat(), 10_000);
    setInterval(() => this.tickRemote(), 250);
    playerStore.on('playState', (e: unknown) => {
      if ((e as { isPlaying?: boolean } | null)?.isPlaying && !this.targetId) this.detached = false;
    });
    void this.report();
  }

  // ---- device list ------------------------------------------------------------------

  /** The picker is open: keep the list fresh. */
  setPanelOpen(open: boolean) {
    this.panelOpen = open;
    this.applyWatch();
  }

  private applyWatch() {
    // Always watching (slowly) so a device that starts playing is noticed; faster while the list or a target is on screen.
    const fast = this.panelOpen || this.targetId !== null;
    void ipcInvoke('jf_connect_watch', { on: true, fast });
    if (fast) void ipcInvoke<ConnectSession[]>('jf_connect_sessions').then((l) => l && this.onSessions(l));
  }

  private tickRemote() {
    const t = this.target;
    if (!t) return;
    const dur = t.durationMs / 1000;
    const base = t.positionMs / 1000 + (t.paused ? 0 : (Date.now() - this.stampAt) / 1000);
    this.remotePosSec = dur > 0 ? Math.min(dur, base) : base;
    this.remoteDurSec = dur;
  }

  /** The other device's song as a full track (album, artwork…), falling back to what the session itself says. */
  private syncRemoteTrack(t: ConnectSession | null) {
    if (!t || !t.itemId) {
      this.remoteTrack = null;
      this.fetchedFor = '';
      return;
    }
    const skeleton = jfToTrack({
      videoId: `jf:${t.itemId}`, id: t.itemId, title: t.title ?? '', artist: t.artist ?? '', artists: t.artist ? [t.artist] : [],
      album: '', albumId: '', durationSec: t.durationMs / 1000, artworkUrl: t.cover ?? '', codec: '', container: '',
      bitrateKbps: 0, sampleRateHz: 0, bitDepth: 0, isLossless: false, isFavorite: false, genres: [], year: 0,
      trackNumber: 0, discNumber: 0, playCount: 0, playlistItemId: '',
    } as unknown as JfTrack);
    if (this.fetchedFor === t.itemId) {
      if (this.remoteTrack) return;
    } else {
      this.remoteTrack = skeleton;
      this.fetchedFor = t.itemId;
      const want = t.itemId;
      void ipcInvoke<JfTrack[]>('jf_tracks_by_ids', { ids: [want] }).then((r) => {
        if (r?.[0] && this.fetchedFor === want) this.remoteTrack = jfToTrack(r[0]);
      });
    }
  }

  private onSessions(list: ConnectSession[]) {
    this.sessions = list;
    this.stampAt = Date.now();
    this.syncRemoteTrack(list.find((x) => x.id === this.targetId) ?? null);
    this.tickRemote();
    if (!this.targetId) {
      // Music is playing on another device while this one is quiet: show and control that one.
      const p = list.find((x) => x.itemId && !x.video && !x.paused);
      if (p && !playerStore.isPlaying && !this.detached && Date.now() > this.noAutoUntil) {
        this.autoTarget = true;
        this.setTarget(p.id);
      }
      return;
    }
    {
      const cur = list.find((x) => x.id === this.targetId);
      if (cur && (this.autoTarget || cur.video)) {
        this.idle = cur.video || (this.autoTarget && !cur.itemId) ? this.idle + 1 : 0;
        if (this.idle >= 3) {
          this.setTarget(null);
          return;
        }
      }
      if (cur) this.missing = 0;
      else if (++this.missing >= 5) {
        const name = this.target?.name ?? 'the device';
        this.note = `Lost connection to ${name}`;
        this.setTarget(null);
      }
    }
  }

  private pollTimer: ReturnType<typeof setInterval> | null = null;

  /** While controlling a device, ask the server for its state every 2 s as well as listening to the live pushes, so a pause or skip on that device shows up quickly. */
  private pollNow = async () => {
    if (!this.targetId) return;
    const l = await ipcInvoke<ConnectSession[]>('jf_connect_sessions');
    if (l) this.onSessions(l);
  };

  private setTarget(id: string | null) {
    if (this.pollTimer) clearInterval(this.pollTimer);
    this.pollTimer = id ? setInterval(() => void this.pollNow(), 2000) : null;
    this.targetId = id;
    this.missing = 0;
    this.idle = 0;
    if (id === null) this.autoTarget = false;
    this.applyWatch();
  }

  // ---- controlling another device ----------------------------------------------------

  private act(action: string, positionMs?: number) {
    const id = this.targetId;
    if (!id) return;
    // Show the result straight away; the next server update confirms it.
    const t = this.target;
    if (t && (action === 'toggle' || action === 'play' || action === 'pause')) {
      const paused = action === 'toggle' ? !t.paused : action === 'pause';
      this.sessions = this.sessions.map((x) => (x.id === id ? { ...x, paused, positionMs: Math.round(this.remotePosSec * 1000) } : x));
      this.stampAt = Date.now();
    } else if (t && action === 'seek' && positionMs !== undefined) {
      this.sessions = this.sessions.map((x) => (x.id === id ? { ...x, positionMs } : x));
      this.stampAt = Date.now();
    }
    void ipcInvoke('jf_connect_control', { sessionId: id, action, positionMs: positionMs ?? null }).then(() => {
      setTimeout(() => void this.pollNow(), 500);
    });
  }

  /** Controls for the panel's own transport. */
  remote(action: 'toggle' | 'next' | 'previous' | 'seek' | 'volume', arg?: number) {
    this.act(action, arg);
  }

  private pauseHere() {
    const hook = playerStore.remoteHook;
    playerStore.remoteHook = null;
    try {
      playerStore.pause();
    } finally {
      playerStore.remoteHook = hook;
    }
  }

  /** Moves playback to [device]: this queue continues there from the same spot and this computer goes quiet. */
  async playOn(device: ConnectSession) {
    this.note = null;
    this.detached = false;
    this.autoTarget = false;
    const prev = this.targetId;
    if (prev && prev !== device.id) await ipcInvoke('jf_connect_control', { sessionId: prev, action: 'stop', positionMs: null });
    // That device is already playing music and we aren't: just take over its controls.
    if (device.itemId && !device.video && !playerStore.isPlaying && prev !== device.id) {
      this.setTarget(device.id);
      return;
    }
    const ids = [...new Set(playerStore.queue.map(jfId).filter((x): x is string => !!x))];
    const cur = jfId(playerStore.currentTrack);
    const pos = Math.round(playerStore.positionSec * 1000);
    this.pauseHere();
    this.setTarget(device.id);
    if (!ids.length || !cur) {
      this.note = `Nothing from your server is playing here yet. Pick a song to play on ${device.name}.`;
      return;
    }
    this.lastQueue = ids;
    await ipcInvoke('jf_connect_play', {
      sessionId: device.id,
      itemIds: ids,
      startIndex: Math.max(0, ids.indexOf(cur)),
      positionMs: pos,
      mode: 'PlayNow',
    });
  }

  /** Back to this computer's own queue, where it was left; the other device pauses. */
  backToHere() {
    this.noAutoUntil = Date.now() + 8000;
    const id = this.targetId;
    this.setTarget(null);
    if (id) void ipcInvoke('jf_connect_control', { sessionId: id, action: 'pause', positionMs: null });
    playerStore.play();
  }

  /** Send what this computer is playing to [device] and leave it there: this computer pauses and isn't controlling it. */
  async push(device: ConnectSession) {
    this.note = null;
    this.autoTarget = false;
    // While controlling another device, that is what is "playing here" on screen, so that is what gets sent.
    const src = this.target;
    const ids = src
      ? (src.queueIds.length ? src.queueIds : this.lastQueue)
      : [...new Set(playerStore.queue.map(jfId).filter((x): x is string => !!x))];
    const cur = src ? src.itemId : jfId(playerStore.currentTrack);
    const pos = src ? src.positionMs : Math.round(playerStore.positionSec * 1000);
    if (!ids.length || !cur) {
      this.note = 'Nothing from your server is playing to send.';
      return;
    }
    if (src && src.id !== device.id) await ipcInvoke('jf_connect_control', { sessionId: src.id, action: 'stop', positionMs: null });
    this.detached = true;
    this.setTarget(null);
    this.pauseHere();
    this.lastQueue = ids;
    await ipcInvoke('jf_connect_play', {
      sessionId: device.id,
      itemIds: ids,
      startIndex: Math.max(0, ids.indexOf(cur)),
      positionMs: pos,
      mode: 'PlayNow',
    });
    this.note = `Sent to ${device.name}. This computer is paused.`;
  }

  /** Take over [device]'s controls without moving anything: it keeps playing there and this computer mirrors it. */
  control(device: ConnectSession) {
    this.note = null;
    this.autoTarget = false;
    this.detached = false;
    this.pauseHere();
    this.setTarget(device.id);
  }

  /** Stops controlling the other device: it carries on by itself and this computer is free to play something else. */
  disconnect() {
    const name = this.target?.name ?? 'the other device';
    this.detached = true;
    this.setTarget(null);
    this.note = `Disconnected. ${name} keeps playing on its own.`;
  }

  /** Brings playback here from where the other device is. */
  async playHere(from?: ConnectSession) {
    this.noAutoUntil = Date.now() + 8000;
    this.detached = false;
    const t = from ?? this.target;
    const id = t?.id ?? this.targetId;
    this.setTarget(null);
    if (!t || !id) return;
    await ipcInvoke('jf_connect_control', { sessionId: id, action: 'stop', positionMs: null });
    const ids = t.queueIds.length ? t.queueIds : this.lastQueue;
    const tracks = (await ipcInvoke<JfTrack[]>('jf_tracks_by_ids', { ids: ids.slice(0, 300) }))?.map(jfToTrack) ?? [];
    if (!tracks.length) return;
    const idx = Math.max(0, tracks.findIndex((x) => jfId(x) === t.itemId));
    playerStore.playTrack(tracks[idx], tracks);
    if (t.positionMs > 0) setTimeout(() => playerStore.seek(t.positionMs / 1000), 800);
  }

  private hook: RemoteHook = {
    control: (cmd, arg) => {
      if (!this.targetId) return false;
      this.act(cmd, arg);
      return true;
    },
    playTracks: (tracks, start) => {
      const id = this.targetId;
      if (!id) return false;
      const ids = tracks.map(jfId);
      const name = this.target?.name ?? 'that device';
      if (ids.some((x) => !x)) {
        this.note = `Only songs from your server can play on ${name}.`;
        return true;
      }
      const list = ids as string[];
      this.lastQueue = list;
      void ipcInvoke('jf_connect_play', {
        sessionId: id,
        itemIds: list,
        startIndex: Math.max(0, Math.min(start, list.length - 1)),
        positionMs: 0,
        mode: 'PlayNow',
      });
      return true;
    },
  };

  // ---- being controlled --------------------------------------------------------------

  private async onPlay(d: { itemIds: string[]; mode: string; startIndex: number; positionMs: number }) {
    if (this.targetId) return;
    const tracks = (await ipcInvoke<JfTrack[]>('jf_tracks_by_ids', { ids: d.itemIds }))?.map(jfToTrack) ?? [];
    if (!tracks.length) return;
    if (d.mode === 'PlayNext') playerStore.playNextAll(tracks);
    else if (d.mode === 'PlayLast') playerStore.addToQueueAll(tracks);
    else {
      const start = Math.max(0, Math.min(d.startIndex, tracks.length - 1));
      playerStore.playTrack(tracks[start], tracks);
      if (d.positionMs > 0) setTimeout(() => playerStore.seek(d.positionMs / 1000), 800);
    }
  }

  private onPlaystate(d: { command: string; positionMs: number }) {
    if (this.targetId) return;
    switch (d.command) {
      case 'Pause':
      case 'Stop':
        playerStore.pause();
        break;
      case 'Unpause':
        playerStore.play();
        break;
      case 'PlayPause':
        playerStore.togglePlay();
        break;
      case 'NextTrack':
        playerStore.next();
        break;
      case 'PreviousTrack':
        playerStore.previous();
        break;
      case 'Seek':
        playerStore.seek(d.positionMs / 1000);
        break;
    }
  }

  // ---- telling the server what this computer plays ---------------------------------------

  private queueIds(): string[] {
    return playerStore.queue.map(jfId).filter((x): x is string => !!x).slice(0, 300);
  }

  private async report() {
    if (this.targetId) return;
    const queueIds = this.queueIds();
    const sig = queueIds.join(',');
    const id = jfId(playerStore.currentTrack);
    const paused = !playerStore.isPlaying;
    const pos = Math.round(playerStore.positionSec * 1000);
    if (id !== this.lastReportedId) {
      if (this.lastReportedId) await ipcInvoke('jf_connect_report', { kind: 'stop', itemId: this.lastReportedId, positionMs: pos, paused: true, queueIds: [] });
      if (id) await ipcInvoke('jf_connect_report', { kind: 'start', itemId: id, positionMs: pos, paused, queueIds });
    } else if (id && (paused !== this.lastPaused || sig !== this.lastQueueSig)) {
      await ipcInvoke('jf_connect_report', { kind: 'progress', itemId: id, positionMs: pos, paused, queueIds });
    }
    this.lastReportedId = id;
    this.lastPaused = paused;
    this.lastQueueSig = sig;
  }

  private async heartbeat() {
    const id = jfId(playerStore.currentTrack);
    if (this.targetId || !id || !playerStore.isPlaying) return;
    await ipcInvoke('jf_connect_report', { kind: 'progress', itemId: id, positionMs: Math.round(playerStore.positionSec * 1000), paused: false, queueIds: this.queueIds() });
  }
}

export const connectStore = new ConnectStore();
