<template>
    <div class="seek-track">
        <input
            class="scrubber"
            type="range"
            min="0"
            :max="playback.duration || 0"
            step="1"
            aria-label="Playback position"
            :aria-valuetext="formatTime(position)"
            :disabled="!playback.duration"
            :value="position"
            :style="{ '--progress': progress + '%', '--segments': segments, '--cues': cues }"
            @pointerdown="begin"
            @pointermove="move"
            @pointerup="release"
            @pointercancel="cancel"
            @lostpointercapture="cancel"
            @input="keyboardInput"
            @change="keyboardCommit"
        />
        <div v-if="dragging" class="seek-preview" :style="{ '--at': progress + '%' }" aria-hidden="true">
            <img v-if="source" :src="source" alt="" @load="received" @error="failed" />
            <span>{{ formatTime(position) }}</span>
        </div>
    </div>
</template>

<script setup>
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { formatTime } from "../format.js";
const props = defineProps({
    playback: { type: Object, required: true },
    position: { type: Number, required: true },
    progress: { type: Number, required: true },
    segments: { type: String, required: true },
});
const emit = defineEmits(["preview", "commit", "cancel"]);
const dragging = ref(false);
const source = ref("");
let pointer = null,
    timer,
    last = -1,
    loading = false,
    target = 0;
const cues = computed(() => {
    const { intro, credits, duration } = props.playback;
    const spans = [...(credits ?? [])];
    if (intro) spans.push([intro.start, intro.end]);
    const stops = [];
    for (const [a, b] of spans.sort((x, y) => x[0] - y[0])) {
        if (!Number.isFinite(a) || !Number.isFinite(b) || !(duration > 0)) continue;
        const start = Math.max(0, (a / duration) * 100),
            end = Math.min(100, (b / duration) * 100);
        if (start < end) stops.push(`transparent ${start}%, #999da878 ${start}% ${end}%, transparent ${end}%`);
    }
    return stops.length
        ? `linear-gradient(to right, ${stops.join(", ")})`
        : "linear-gradient(transparent, transparent)";
});

// Only one still in flight. If a thumb crosses several minutes during
// decoding, request the latest position next and skip intermediate frames.
function schedule() {
    const token = props.playback.previewToken;
    if (token == null || !dragging.value || loading || timer || last === target) return;
    timer = setTimeout(() => {
        timer = null;
        if (!dragging.value || token !== props.playback.previewToken || target === last) return;
        loading = true;
        last = target;
        source.value = `/api/playback/preview?token=${token}&seconds=${last}`;
    }, 45);
}
function received() {
    loading = false;
    schedule();
}
function failed() {
    source.value = "";
    received();
}
function begin(event) {
    if (event.button !== 0 || pointer !== null || !props.playback.duration) return;
    event.preventDefault();
    pointer = event.pointerId;
    event.currentTarget.setPointerCapture(pointer);
    dragging.value = true;
    move(event);
}
function move(event) {
    if (event.pointerId !== pointer) return;
    const { left, width } = event.currentTarget.getBoundingClientRect();
    const fraction = Math.max(0, Math.min(1, (event.clientX - left - 8) / Math.max(1, width - 16)));
    target = Math.round(fraction * props.playback.duration);
    emit("preview", target);
    schedule();
}
function reset() {
    dragging.value = false;
    pointer = null;
    clearTimeout(timer);
    timer = null;
    source.value = "";
    last = -1;
    loading = false;
}
function release(event) {
    if (event.pointerId !== pointer) return;
    move(event);
    reset();
    emit("commit", target, props.playback.playToken);
}
function cancel(event) {
    if (!dragging.value || (event && event.pointerId !== pointer)) return;
    reset();
    emit("cancel");
}
function keyboardInput(event) {
    if (pointer === null) emit("preview", Number(event.target.value));
}
function keyboardCommit(event) {
    if (pointer === null) emit("commit", Number(event.target.value), props.playback.playToken);
}
watch(
    () => props.playback.playToken,
    () => cancel(),
    { flush: "sync" },
);
onBeforeUnmount(() => cancel());
</script>

<style scoped>
.seek-track {
    position: relative;
    flex: 1;
    min-width: 0;
}
.seek-track input {
    touch-action: none;
    -webkit-user-select: none;
    user-select: none;
}
.seek-preview {
    --half: min(80px, 50%);
    pointer-events: none;
    position: absolute;
    z-index: 4;
    bottom: calc(100% + 10px);
    left: clamp(var(--half), var(--at), 100% - var(--half));
    transform: translateX(-50%);
    width: min(160px, 100%);
    display: grid;
    justify-items: center;
    border-radius: 12px;
    background: #101216f5;
    color: #fff;
    box-shadow:
        0 6px 24px #0008,
        0 0 0 1px #ffffff30;
    overflow: hidden;
    font-variant-numeric: tabular-nums;
    font-weight: 600;
    font-size: 13px;
}
.seek-preview img {
    width: 100%;
    aspect-ratio: 16/9;
    object-fit: contain;
    background: #000;
}
.seek-preview span {
    padding: 5px 0;
}
</style>
