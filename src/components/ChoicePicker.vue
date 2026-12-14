<template>
    <div class="choice-picker">
        <button
            ref="trigger"
            class="choice-trigger"
            type="button"
            aria-haspopup="dialog"
            :disabled="disabled || !options.length"
            :aria-label="label + ': ' + current"
            :aria-expanded="open"
            @click="show"
            @keydown.down.stop.prevent="show"
            @keydown.up.stop.prevent="show"
        >
            <span>{{ current }}</span>
            <UiIcon name="chevron-down" />
        </button>
        <dialog
            v-if="open"
            ref="panel"
            class="choice-panel"
            :aria-label="label"
            @click.self="close"
            @cancel.prevent="close"
            @keydown.stop
            @keydown.esc.prevent="close"
        >
            <div class="choice-surface">
                <div class="choice-heading">
                    <strong>{{ label }}</strong>
                    <button type="button" class="choice-close" :aria-label="'Close ' + label" @click="close">
                        <UiIcon name="close" />
                    </button>
                </div>
                <div
                    ref="list"
                    class="choice-list"
                    role="listbox"
                    tabindex="0"
                    :aria-label="label"
                    :aria-activedescendant="id + '-' + active"
                    @keydown="onKey"
                >
                    <div
                        v-for="(option, index) in options"
                        :id="id + '-' + index"
                        :key="option.value"
                        role="option"
                        :aria-selected="option.value === modelValue"
                        :class="{ highlighted: index === active }"
                        @click="choose(index)"
                    >
                        <span>{{ option.label }}</span>
                        <UiIcon v-if="option.value === modelValue" name="check" />
                    </div>
                </div>
                <slot />
            </div>
        </dialog>
    </div>
</template>
<script setup>
import { computed, nextTick, onBeforeUnmount, ref, useId, watch } from "vue";
import UiIcon from "./UiIcon.js";

const props = defineProps({
    label: { type: String, required: true },
    modelValue: { type: [String, Number], required: true },
    options: { type: Array, required: true },
    disabled: Boolean,
    reselect: Boolean,
});
const emit = defineEmits(["update:modelValue"]);
const id = useId();
const trigger = ref(null),
    panel = ref(null),
    list = ref(null);
const open = ref(false),
    active = ref(0);
const selected = computed(() => props.options.findIndex(item => item.value === props.modelValue));
const current = computed(
    () => props.options[selected.value]?.shortLabel ?? props.options[selected.value]?.label ?? "Choose",
);

// Use the document's top layer so a scrolling request dialog or the blurred
// search bar cannot clip the menu. Phone positioning is entirely in CSS.
function position() {
    const menu = panel.value;
    if (!menu || !window.matchMedia?.("(min-width: 651px)").matches) return;
    const rect = trigger.value.getBoundingClientRect();
    const left = Math.min(rect.left, window.innerWidth - menu.offsetWidth - 12);
    const below = rect.bottom + 6;
    const top = below + menu.offsetHeight <= window.innerHeight - 12 ? below : rect.top - menu.offsetHeight - 6;
    menu.style.setProperty("--choice-x", Math.max(12, left) + "px");
    menu.style.setProperty("--choice-y", Math.max(12, top) + "px");
}
function reveal() {
    list.value?.children[active.value]?.scrollIntoView?.({ block: "nearest" });
}
async function show() {
    if (open.value || props.disabled || !props.options.length) return;
    active.value = Math.max(0, selected.value);
    open.value = true;
    await nextTick();
    if (!panel.value) return;
    panel.value.showModal();
    position();
    window.addEventListener("resize", position);
    list.value.focus({ preventScroll: true });
    reveal();
}
function close() {
    window.removeEventListener("resize", position);
    panel.value?.close();
    open.value = false;
}
function choose(index) {
    const option = props.options[index];
    if (!option || props.disabled) return;
    close();
    if (props.reselect || option.value !== props.modelValue) emit("update:modelValue", option.value);
}
function onKey(event) {
    const last = props.options.length - 1;
    switch (event.key) {
        case "ArrowUp":
            active.value = Math.max(0, active.value - 1);
            break;
        case "ArrowDown":
            active.value = Math.min(last, active.value + 1);
            break;
        case "Home":
            active.value = 0;
            break;
        case "End":
            active.value = last;
            break;
        case "Enter":
        case " ":
            event.preventDefault();
            choose(active.value);
            return;
        default:
            return;
    }
    event.preventDefault();
    reveal();
}
// Never apply a selection to a track list that changed while the menu was open.
watch(
    () => [props.disabled, ...props.options.map(o => o.value)],
    (next, previous) => {
        if (open.value && (next.length !== previous.length || next.some((v, i) => v !== previous[i]))) close();
    },
);
onBeforeUnmount(close);
</script>
<style scoped>
.choice-picker {
    min-width: 0;
}
.choice-trigger,
.choice-close,
.choice-list [role="option"] {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    min-height: 44px;
    border: 0;
    border-radius: 12px;
    color: var(--text);
    background: transparent;
    cursor: pointer;
}
.choice-trigger {
    width: 100%;
    padding: 0 12px;
    background: var(--surface-2);
    border: 1px solid var(--line);
    font-size: 15px;
    font-weight: 550;
    text-align: left;
}
.choice-trigger span {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
}
.choice-trigger .ui-icon {
    color: var(--text-dim);
    width: 16px;
    height: 16px;
}
.choice-trigger:disabled {
    opacity: 0.55;
    cursor: default;
}
.choice-trigger[aria-expanded="true"] {
    border-color: var(--accent);
}
.choice-panel {
    position: fixed;
    inset: var(--choice-y, 12px) auto auto var(--choice-x, 12px);
    margin: 0;
    padding: 0;
    width: 300px;
    max-width: calc(100vw - 24px);
    max-height: calc(100dvh - 24px);
    border: 1px solid var(--line);
    border-radius: 20px;
    overflow: hidden;
    color: var(--text);
    background: #171b20f7;
    box-shadow: 0 20px 60px #0009;
    backdrop-filter: blur(24px);
    text-transform: none;
    text-align: left;
    font-size: 16px;
    font-weight: 500;
}
.choice-panel::backdrop {
    background: #02040866;
}
.choice-surface {
    display: flex;
    flex-direction: column;
    max-height: min(480px, calc(100dvh - 28px));
    padding: 6px;
}
.choice-heading {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 2px 0 6px 12px;
    font-size: 15px;
}
.choice-close {
    width: 44px;
    justify-content: center;
    color: var(--text-dim);
}
.choice-close .ui-icon {
    width: 18px;
    height: 18px;
}
.choice-list {
    overflow-y: auto;
    overscroll-behavior: contain;
    outline: none;
}
.choice-list [role="option"] {
    padding: 10px 12px;
    overflow-wrap: anywhere;
    line-height: 1.35;
}
.choice-list [aria-selected="true"] {
    background: var(--accent-soft);
    color: #ff8494;
    font-weight: 650;
}
.choice-list .ui-icon {
    width: 19px;
    height: 19px;
}
.choice-list:focus-visible .highlighted {
    outline: 2px solid #8fb4ff;
    outline-offset: -2px;
}
@media (hover: hover) {
    .choice-trigger:enabled:hover,
    .choice-close:hover,
    .choice-list [aria-selected="false"]:hover {
        background: var(--surface-3);
    }
}
@media (max-width: 650px) {
    .choice-panel {
        inset: auto 0 max(10px, env(safe-area-inset-bottom));
        margin-inline: auto;
        width: min(440px, calc(100% - 20px));
        border-radius: 24px;
    }
    .choice-panel::backdrop {
        background: #02040899;
    }
    .choice-surface {
        padding: 8px;
        max-height: min(72dvh, calc(100dvh - env(safe-area-inset-top) - env(safe-area-inset-bottom) - 24px));
    }
    .choice-list [role="option"] {
        min-height: 50px;
    }
    .search-dock .choice-picker {
        max-width: 32%;
    }
    .search-dock .choice-trigger {
        font-size: 14px;
        gap: 4px;
        padding-inline: 8px;
        border-radius: 14px;
    }
}
:global(html:has(.choice-panel[open])) {
    overflow: hidden;
}
</style>
