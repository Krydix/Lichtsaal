<template>
    <p>
        <template v-for="(part, index) in parts" :key="index"
            ><button
                v-if="part.seconds != null"
                type="button"
                :aria-label="'Jump to ' + part.text"
                @click="emit('seek', part.seconds)"
            >
                {{ part.text }}</button
            ><template v-else>{{ part.text }}</template></template
        >
    </p>
</template>
<script setup>
import { computed } from "vue";
const props = defineProps({ text: { type: String, default: "" }, duration: { type: Number, default: 0 } });
const emit = defineEmits(["seek"]);
// Render comment text normally, including anything that looks like markup.
const parts = computed(() =>
    props.text.split(/\b((?:\d{1,2}:[0-5]\d|\d{1,3}):[0-5]\d)\b/g).map((text, index) => {
        if (index % 2 === 0) return { text };
        const seconds = text.split(":").reduce((n, part) => n * 60 + Number(part), 0);
        return seconds < props.duration ? { text, seconds } : { text };
    }),
);
</script>
<style scoped>
button {
    border: 0;
    background: transparent;
    color: #8dcaff;
    padding: 0;
    cursor: pointer;
    font-variant-numeric: tabular-nums;
}
</style>
