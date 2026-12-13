<template>
    <div class="queue-list">
        <article
            v-for="(item, index) in items"
            :key="item.queueId"
            class="queue-item"
            :class="{ over: target === item.queueId }"
            :data-queue-id="item.queueId"
            :data-tv-index="index"
            @pointerdown="down($event, item)"
            @pointermove="drag"
            @pointerup="up"
            @pointercancel="reset"
            @click.capture="guard"
        >
            <button class="queue-main" @click="emit('play', item)">
                <span class="grab" title="Drag to reorder" @click.stop>{{ index + 1 }}<br />⠿</span
                ><img draggable="false" :src="item.thumbnail" alt="" /><span
                    ><strong>{{ item.title }}</strong
                    ><small>{{ item.channelName }}</small></span
                >
            </button>
            <div class="queue-actions">
                <button :disabled="index === 0" aria-label="Move up" @click="emit('move', item, 'up')">
                    <UiIcon name="chevron-up" /></button
                ><button
                    :disabled="index === items.length - 1"
                    aria-label="Move down"
                    @click="emit('move', item, 'down')"
                >
                    <UiIcon name="chevron-down" /></button
                ><button aria-label="Remove" @click="emit('remove', item)"><UiIcon name="close" /></button>
            </div>
        </article>
    </div>
</template>
<script setup>
import UiIcon from "./UiIcon.js";
import { ref } from "vue";
defineProps({ items: { type: Array, required: true } });
const emit = defineEmits(["play", "move", "remove", "drop-item"]);
const target = ref("");
let gesture,
    block = false;
function down(e, item) {
    if (!e.isPrimary || e.button !== 0) return;
    block = false;
    if (e.target.closest(".queue-actions")) return;
    gesture = { item, x: e.clientX, y: e.clientY, handle: !!e.target.closest(".grab"), id: e.pointerId };
}
function drag(e) {
    if (gesture?.id !== e.pointerId) return;
    if (!block && Math.hypot(e.clientX - gesture.x, e.clientY - gesture.y) < 9) return;
    block = true;
    e.currentTarget.setPointerCapture(e.pointerId);
    if (gesture.handle)
        target.value =
            document.elementFromPoint(e.clientX, e.clientY)?.closest("[data-queue-id]")?.dataset.queueId ?? "";
    else e.currentTarget.style.transform = `translateX(${Math.min(0, Math.max(-90, e.clientX - gesture.x))}px)`;
}
function up(e) {
    if (gesture?.id !== e.pointerId) return;
    if (gesture.handle && target.value && target.value !== gesture.item.queueId)
        emit("drop-item", gesture.item, target.value);
    else if (!gesture.handle && e.clientX - gesture.x < -70 && Math.abs(e.clientY - gesture.y) < 40)
        emit("remove", gesture.item);
    reset(e);
}
function guard(e) {
    if (block && e.detail) {
        e.preventDefault();
        e.stopPropagation();
    }
    block = false;
}
function reset(e) {
    e.currentTarget.style.transform = "";
    gesture = null;
    target.value = "";
}
</script>
<style scoped>
.queue-item {
    touch-action: pan-y;
    user-select: none;
}
.grab {
    touch-action: none;
    cursor: grab;
    display: grid;
    place-items: center;
    min-height: 44px;
}
.queue-item.over {
    outline: 2px solid var(--accent);
}
.queue-actions {
    display: flex;
    align-items: center;
}
.queue-actions button {
    width: 42px;
    height: 44px;
}
@media (max-width: 650px) {
    .queue-actions {
        display: grid;
        grid-template-columns: 42px 42px;
        grid-template-rows: 44px 44px;
    }
    .queue-actions button:nth-child(3) {
        width: 42px;
        height: 44px;
    }
    .queue-main {
        grid-template-columns: 24px minmax(0, 1fr);
    }
    .queue-main img {
        display: none;
    }
}
</style>
