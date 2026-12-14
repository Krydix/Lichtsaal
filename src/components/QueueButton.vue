<template>
    <button type="button" :disabled="playing || queued" :aria-label="label" @click="emit('add')">
        <UiIcon :name="playing ? 'play' : queued ? 'check' : 'add'" />
    </button>
</template>
<script setup>
import { computed } from "vue";
import UiIcon from "./UiIcon.js";
const props = defineProps({ item: { type: Object, required: true }, status: { type: Object, required: true } });
const emit = defineEmits(["add"]);
const playing = computed(() => props.status.playing === props.item.id);
const queued = computed(() => props.status.queued.has(props.item.id));
const label = computed(() =>
    playing.value
        ? "Now playing " + props.item.title
        : queued.value
          ? props.item.title + " already queued"
          : "Add " + props.item.title + " to queue",
);
</script>
