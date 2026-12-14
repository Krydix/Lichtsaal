<template>
    <div class="adjustments">
        <div class="sizes" role="group" aria-label="Subtitle size">
            <button
                v-for="(label, index) in ['Small', 'Medium', 'Large']"
                :key="label"
                :disabled="busy"
                :aria-pressed="size === sizes[index]"
                @click="emit('change', { kind: 'subtitlesize', scale: sizes[index] })"
            >
                {{ label }}
            </button>
        </div>
        <div class="timing">
            <button aria-label="Show subtitles earlier" :disabled="busy || delay <= -10" @click="adjust(-0.25)">
                −
            </button>
            <button aria-label="Reset subtitle timing" :disabled="busy || !delay" @click="adjust(-delay)">
                {{ delay ? Math.abs(delay) + "s " + (delay > 0 ? "later" : "earlier") : "In sync" }}
            </button>
            <button aria-label="Show subtitles later" :disabled="busy || delay >= 10" @click="adjust(0.25)">+</button>
        </div>
    </div>
</template>
<script setup>
const sizes = [0.8, 1, 1.3];
const props = defineProps({ size: { type: Number, default: 1 }, delay: { type: Number, default: 0 }, busy: Boolean });
const emit = defineEmits(["change"]);
function adjust(step) {
    emit("change", { kind: "subtitledelay", seconds: Math.max(-10, Math.min(10, props.delay + step)) });
}
</script>
<style scoped>
.adjustments {
    padding: 8px 4px 2px;
    border-top: 1px solid var(--line);
    margin-top: 5px;
}
.sizes,
.timing {
    display: grid;
    gap: 4px;
    grid-template-columns: repeat(3, 1fr);
}
.timing {
    grid-template-columns: 46px 1fr 46px;
    margin-top: 6px;
}
button {
    min-height: 44px;
    background: var(--surface-3);
    border: 0;
    border-radius: 12px;
    font-size: 14px;
    cursor: pointer;
}
button[aria-pressed="true"] {
    background: var(--accent-soft);
    color: #ff8494;
}
.timing button:first-child,
.timing button:last-child {
    font-size: 21px;
}
button:disabled {
    color: var(--text-dim);
}
</style>
