import { ref, computed } from "vue";
import type { Snapshot, Playback } from "../http.ts";
export function usePlayback() {
    const state = ref<Snapshot>({
        queue: [],
        nowPlaying: null,
        sponsorSegments: [],
        playback: { paused: true, buffering: false, currentTime: 0, duration: 0, volume: 50 },
    });
    const scrubberPosition = ref(0),
        scrubbing = ref(false),
        volumePosition = ref(50),
        adjustingVolume = ref(false);
    const activeSource = computed(() => {
        const item = state.value.nowPlaying;
        return item ? (item.source ?? (/^[\w-]{11}$/.test(String(item.id)) ? "youtube" : "kodi")) : null;
    });
    const progress = computed(() =>
        state.value.playback.duration
            ? Math.min(100, (scrubberPosition.value / state.value.playback.duration) * 100)
            : 0,
    );
    function merge(value: Partial<Omit<Snapshot, "playback">> & { playback?: Partial<Playback> }) {
        const { playback, queue, nowPlaying, sponsorSegments } = value;
        if (playback) {
            if ("paused" in playback && "duration" in playback) state.value.playback.speed = playback.speed ?? 1;
            Object.assign(state.value.playback, playback);
        }
        if (value.youtubeProgress !== undefined) state.value.youtubeProgress = value.youtubeProgress;
        if (queue) state.value.queue = queue;
        if (nowPlaying !== undefined) state.value.nowPlaying = nowPlaying;
        if (sponsorSegments) state.value.sponsorSegments = sponsorSegments;
        if (!scrubbing.value) scrubberPosition.value = state.value.playback.currentTime;
        if (!adjustingVolume.value) volumePosition.value = state.value.playback.volume;
    }
    return { state, progress, activeSource, scrubberPosition, scrubbing, volumePosition, adjustingVolume, merge };
}
