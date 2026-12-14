<template>
    <div v-if="quality || !kodi || kinds.length || error" class="options">
        <div v-if="quality" class="player-option">
            YouTube quality
            <ChoicePicker
                label="YouTube quality"
                :model-value="options.maxHeight"
                :options="resolutions"
                :disabled="busy"
                @update:model-value="maxHeight => change({ maxHeight })"
            />
            <small>Applies to the next video.</small>
        </div>
        <template v-else>
            <div v-if="!kodi" class="player-option">
                Speed
                <ChoicePicker
                    label="Speed"
                    :model-value="options.speed"
                    :options="rates"
                    :disabled="busy"
                    @update:model-value="speed => change({ kind: 'speed', speed })"
                />
            </div>
            <div v-for="kind in kinds" :key="kind" class="player-option">
                {{ labels[kind] }}
                <ChoicePicker
                    :key="mediaKey"
                    :label="labels[kind]"
                    :model-value="selected(kind)"
                    :options="trackChoices(kind)"
                    :disabled="busy"
                    @update:model-value="id => change({ kind, id: id || null })"
                >
                    <SubtitleAdjustments
                        v-if="kind === 'sub' && !kodi && selected('sub')"
                        :busy="adjusting"
                        :size="options.subtitleSize"
                        :delay="options.subtitleDelay"
                        @change="change"
                    />
                    <small v-if="remember" class="remember">Your track choice applies to this series.</small>
                </ChoicePicker>
            </div>
        </template>
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    </div>
</template>
<script setup>
import { computed, ref, watch, onUnmounted } from "vue";
import { playerOptions } from "../http.ts";
import SubtitleAdjustments from "./SubtitleAdjustments.vue";
import ChoicePicker from "./ChoicePicker.vue";

const labels = { sub: "Subtitles", audio: "Audio" };
const resolutions = [720, 1080, 1440, 2160].map(value => ({
    value,
    label: `Up to ${value}p${value === 2160 ? " · 4K" : ""}`,
}));
resolutions.push({ value: 0, label: "Auto · match display" });
const rates = [0.5, 0.75, 1, 1.25, 1.5, 1.75, 2].map(value => ({ value, label: value + "×" }));
const props = defineProps({
    kodi: Boolean,
    remember: Boolean,
    identity: { type: String, default: undefined },
    revision: { type: Number, default: 0 },
    quality: Boolean,
    mediaKey: { type: String, default: "" },
    loading: Boolean,
});
const options = ref({ maxHeight: 1080, speed: 1, tracks: [] }),
    busy = ref(false),
    adjusting = ref(false),
    error = ref("");
const tracks = kind => options.value.tracks.filter(t => t.kind === kind);
const names = new Intl.DisplayNames(["en"], { type: "language", fallback: "none" });
function trackLabel(track) {
    const code = track.language?.split(/[-_]/)[0].toLowerCase();
    const language = code && /^[a-z]{2,3}$/.test(code) && code !== "und" ? names.of(code) : "";
    const title = track.title?.trim();
    const parts = [language || title || "Track " + track.id];
    if (track.original) parts.push("Original");
    if (track.commentary) parts.push("Commentary");
    if (track.forced) parts.push("Foreign dialogue");
    if (track.hearingImpaired) parts.push("Hearing impaired");
    if (track.visualImpaired) parts.push("Audio description");
    if (track.channels > 0)
        parts.push({ 1: "Mono", 2: "Stereo", 6: "5.1", 8: "7.1" }[track.channels] || track.channels + " ch");
    if (language && title && parts.length === 1 && ![language.toLowerCase(), code].includes(title.toLowerCase()))
        parts.push(title);
    return parts.join(" · ");
}
function trackChoices(kind) {
    const choices = tracks(kind).map(track => ({
        value: track.id,
        label: trackLabel(track),
    }));
    const labels = choices.map(c => c.label);
    for (const choice of choices)
        if (labels.indexOf(choice.label) !== labels.lastIndexOf(choice.label)) choice.label += " · " + choice.value;
    if (kind === "sub") choices.unshift({ value: 0, label: "Off" });
    return choices;
}
const selected = kind => tracks(kind).find(t => t.selected)?.id ?? 0;
const kinds = computed(() => ["audio", "sub"].filter(k => tracks(k).length > (k === "audio" ? 1 : 0)));
let generation = 0,
    timer;
async function change(command) {
    const id = ++generation;
    adjusting.value = ["subtitlesize", "subtitledelay"].includes(command?.kind);
    busy.value = Boolean(command) && !adjusting.value;
    error.value = "";
    try {
        const result = await playerOptions(
            command,
            props.identity,
            props.remember && ["audio", "sub"].includes(command?.kind),
        );
        if (generation === id) options.value = result;
    } catch (e) {
        if (generation === id) error.value = e.message;
    } finally {
        if (generation === id) {
            busy.value = false;
            adjusting.value = false;
        }
    }
}
watch(
    () => [props.mediaKey, props.loading, props.kodi],
    () => {
        clearTimeout(timer);
        generation++;
        busy.value = props.loading;
        if (!props.loading) {
            void change();
            if (!props.quality && !props.kodi)
                timer = setTimeout(() => {
                    if (!busy.value && !adjusting.value) void change();
                }, 1500);
        }
    },
    { immediate: true },
);
watch(
    () => props.revision,
    () => {
        if (!props.quality && !props.loading && !busy.value && !adjusting.value) void change();
    },
);
onUnmounted(() => {
    generation++;
    clearTimeout(timer);
});
</script>
<style scoped>
.remember {
    display: block;
    padding: 10px 12px;
    color: var(--text-dim);
}
.options {
    display: flex;
    flex-wrap: wrap;
    gap: 12px;
    align-items: end;
}
.player-option {
    flex: 1;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    min-width: 88px;
    gap: 7px;
    color: var(--text-dim);
    font-size: 13px;
    font-weight: 600;
}
</style>
