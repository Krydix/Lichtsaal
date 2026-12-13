<template>
    <div class="options">
        <label v-if="quality"
            >YouTube quality
            <select
                :value="options.maxHeight"
                :disabled="busy"
                @change="change({ maxHeight: Number($event.target.value) })"
            >
                <option v-for="h in [720, 1080, 1440, 2160]" :key="h" :value="h">
                    Up to {{ h }}p{{ h === 2160 ? " · 4K" : "" }}
                </option>
            </select>
            <small>Applies to the next video.</small>
        </label>
        <template v-else>
            <label
                >Speed
                <select
                    :disabled="busy"
                    :value="options.speed"
                    @change="change({ kind: 'speed', speed: Number($event.target.value) })"
                >
                    <option v-for="rate in [0.5, 0.75, 1, 1.25, 1.5, 1.75, 2]" :key="rate" :value="rate">
                        {{ rate }}×
                    </option>
                </select>
            </label>
            <label v-for="kind in kinds" :key="kind"
                >{{ kind === "sub" ? "Subtitles" : "Audio" }}
                <select
                    :disabled="busy"
                    :value="selected(kind)"
                    @change="change({ kind, id: Number($event.target.value) || null })"
                >
                    <option v-if="kind === 'sub'" :value="0">Off</option>
                    <option v-for="track in tracks(kind)" :key="track.id" :value="track.id">
                        {{ track.title || track.language || "Track " + track.id }}
                    </option>
                </select>
            </label>
        </template>
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    </div>
</template>
<script setup>
import { computed, ref, watch, onUnmounted } from "vue";
import { playerOptions } from "../http.ts";
const props = defineProps({ quality: Boolean, mediaKey: { type: String, default: "" }, loading: Boolean });
const options = ref({ maxHeight: 1080, speed: 1, tracks: [] }),
    busy = ref(false),
    error = ref("");
const tracks = kind => options.value.tracks.filter(t => t.kind === kind);
const selected = kind => tracks(kind).find(t => t.selected)?.id ?? 0;
const kinds = computed(() => ["audio", "sub"].filter(k => tracks(k).length));
let generation = 0,
    timer;
async function change(command) {
    const id = ++generation;
    busy.value = Boolean(command);
    error.value = "";
    try {
        const result = await playerOptions(command);
        if (generation === id) options.value = result;
    } catch (e) {
        if (generation === id) error.value = e.message;
    } finally {
        if (generation === id) busy.value = false;
    }
}
watch(
    () => [props.mediaKey, props.loading],
    () => {
        clearTimeout(timer);
        generation++;
        busy.value = props.loading;
        if (!props.loading) {
            void change();
            if (!props.quality)
                timer = setTimeout(() => {
                    if (!busy.value) void change();
                }, 1500);
        }
    },
    { immediate: true },
);
onUnmounted(() => {
    generation++;
    clearTimeout(timer);
});
</script>
<style scoped>
.options {
    display: flex;
    flex-wrap: wrap;
    gap: 12px;
    align-items: end;
}
label {
    flex: 1;
    display: grid;
    min-width: 88px;
    gap: 7px;
    color: var(--text-dim);
    font-size: 13px;
    font-weight: 600;
}
select {
    font: inherit;
    font-size: 16px;
    color: var(--text);
    min-height: 48px;
    width: 100%;
    min-width: 0;
    background: var(--surface-2);
    border: 1px solid var(--line);
    border-radius: 14px;
    padding-inline: 10px;
}
</style>
