// A netplay room's voice chat, through the LiveKit server the Texel server
// names (see its voice.rs): this member's microphone up, the others' voices
// down, one audio element each. Loaded when a member joins the voice chat
// only (LiveKit's client is large). Members are LiveKit participants
// "m<id>", their room member ids.

import { type Participant, type RemoteTrack, Room, RoomEvent, Track } from "livekit-client";

export type VoiceState = "joining" | "on" | "failed" | "off";

/** A participant's room member id (null: not a member's). */
const memberId = (p: Participant): number | null => {
  const m = /^m(\d+)$/.exec(p.identity);
  return m ? Number(m[1]) : null;
};

export class VoiceChat {
  state: VoiceState = "joining";
  /** This member's microphone is off. */
  muted = false;
  /** Members in the voice chat (this one too, once in), speaking, muted. */
  readonly members = new Set<number>();
  readonly speaking = new Set<number>();
  readonly mutedMembers = new Set<number>();
  private readonly room = new Room({
    adaptiveStream: false,
    dynacast: false,
    audioCaptureDefaults: { echoCancellation: true, noiseSuppression: true, autoGainControl: true },
  });
  private readonly audio = new Map<string, HTMLMediaElement[]>();
  private left = false;

  constructor(private readonly changed: () => void) {
    const r = this.room;
    r.on(RoomEvent.TrackSubscribed, (track: RemoteTrack, _pub, p) => {
      if (track.kind !== Track.Kind.Audio) return;
      const el = track.attach();
      el.hidden = true;
      document.body.append(el);
      this.audio.set(track.sid ?? p.identity, [...(this.audio.get(track.sid ?? p.identity) ?? []), el]);
    });
    r.on(RoomEvent.TrackUnsubscribed, (track: RemoteTrack, _pub, p) => {
      for (const el of track.detach()) el.remove();
      this.audio.delete(track.sid ?? p.identity);
    });
    r.on(RoomEvent.ActiveSpeakersChanged, (speakers: Participant[]) => {
      this.speaking.clear();
      for (const p of speakers) {
        const id = memberId(p);
        if (id !== null) this.speaking.add(id);
      }
      this.changed();
    });
    const roster = () => this.roster();
    r.on(RoomEvent.ParticipantConnected, roster);
    r.on(RoomEvent.ParticipantDisconnected, roster);
    r.on(RoomEvent.TrackMuted, roster);
    r.on(RoomEvent.TrackUnmuted, roster);
    r.on(RoomEvent.TrackPublished, roster);
    r.on(RoomEvent.TrackUnpublished, roster);
    r.on(RoomEvent.LocalTrackPublished, roster);
    r.on(RoomEvent.Disconnected, () => {
      if (this.left) return;
      this.state = "failed";
      this.clear();
      this.changed();
    });
  }

  /** Connects, the microphone on. */
  async join(url: string, token: string) {
    try {
      await this.room.connect(url, token);
      if (this.left) {
        void this.room.disconnect();
        return;
      }
      await this.room.localParticipant.setMicrophoneEnabled(true);
      // Joined with a click: playing the others' voices is allowed.
      await this.room.startAudio().catch(() => {});
      this.state = "on";
    } catch (e) {
      console.warn("Netplay's voice chat did not open:", e);
      if (!this.left) this.state = "failed";
      void this.room.disconnect();
    }
    this.roster();
  }

  /** This member's microphone off (or on again). */
  async setMuted(muted: boolean) {
    this.muted = muted;
    this.changed();
    try {
      await this.room.localParticipant.setMicrophoneEnabled(!muted);
    } catch (e) {
      console.warn("Netplay's voice chat: the microphone", e);
    }
    this.roster();
  }

  leave() {
    this.left = true;
    this.state = "off";
    void this.room.disconnect();
    this.clear();
  }

  private roster() {
    this.members.clear();
    this.mutedMembers.clear();
    if (this.state !== "on") return this.changed();
    const ps: Participant[] = [this.room.localParticipant, ...this.room.remoteParticipants.values()];
    for (const p of ps) {
      const id = memberId(p);
      if (id === null) continue;
      this.members.add(id);
      if (!p.isMicrophoneEnabled) this.mutedMembers.add(id);
    }
    this.changed();
  }

  private clear() {
    for (const els of this.audio.values()) for (const el of els) el.remove();
    this.audio.clear();
    this.members.clear();
    this.speaking.clear();
    this.mutedMembers.clear();
  }
}
