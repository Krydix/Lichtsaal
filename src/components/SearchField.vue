<template>
    <div ref="field" class="search-field">
        <input
            ref="input"
            v-model="query"
            type="search"
            v-bind="$attrs"
            autocomplete="off"
            enterkeyhint="search"
            :role="youtube ? 'combobox' : undefined"
            :aria-expanded="youtube ? Boolean(options.length) : undefined"
            :aria-autocomplete="youtube ? 'list' : undefined"
            :aria-controls="options.length ? listId : undefined"
            :aria-activedescendant="active >= 0 ? listId + '-' + active : undefined"
            @focus="begin"
            @blur="end"
            @keydown="onKey"
            @paste="paste"
        />
        <button
            v-if="query"
            class="clear-search"
            type="button"
            aria-label="Clear search"
            @mousedown.prevent
            @click="clear"
        >
            <UiIcon name="close" />
        </button>
        <div
            v-if="options.length"
            :id="listId"
            class="query-options"
            role="listbox"
            :aria-label="query.trim() ? 'Suggestions' : 'Recent searches'"
        >
            <button
                v-for="(option, index) in options"
                :id="listId + '-' + index"
                :key="option"
                type="button"
                tabindex="-1"
                role="option"
                :aria-selected="active === index"
                @mousedown.prevent
                @click="submit(option)"
            >
                <UiIcon :name="query.trim() ? 'search' : 'history'" /><span>{{ option }}</span>
            </button>
        </div>
    </div>
</template>

<script setup>
import { ref, watch, useId, onBeforeUnmount } from "vue";
import UiIcon from "./UiIcon.js";
import { followKeyboard } from "../searchDock.ts";
import { api } from "../api.js";
import { recentQueries, looksLikeLink, youtubeLink } from "../youtube.js";
defineOptions({ inheritAttrs: false });
const props = defineProps({ youtube: Boolean });
const emit = defineEmits(["search"]);
const query = defineModel({ type: String, required: true });
const field = ref(null),
    input = ref(null);
const listId = useId(),
    focused = ref(false),
    active = ref(-1),
    options = ref([]);
let stop;
watch([focused, query], ([open, value], _, cleanup) => {
    active.value = -1;
    options.value = [];
    if (!props.youtube || !open) return;
    const term = value.trim();
    if (looksLikeLink(term)) return;
    const local = recentQueries().filter(s => s.toLowerCase().startsWith(term.toLowerCase()));
    options.value = local;
    if (term.length < 2 || term.length > 100) return;
    const request = new AbortController();
    const timer = setTimeout(async () => {
        try {
            const list = await api.suggest(term, request.signal);
            if (!request.signal.aborted && Array.isArray(list) && active.value < 0)
                options.value = [...new Set([...local, ...list])].slice(0, 5);
        } catch {
            /* Keep matching recent searches offline. */
        }
    }, 220);
    cleanup(() => {
        clearTimeout(timer);
        request.abort();
    });
});
function onKey(e) {
    if (!options.value.length || e.isComposing) return;
    if (e.key === "Escape") {
        options.value = [];
        active.value = -1;
    } else if (e.key === "Enter" && active.value >= 0) submit(options.value[active.value]);
    else if (["ArrowDown", "ArrowUp"].includes(e.key)) {
        const count = options.value.length;
        active.value =
            e.key === "ArrowDown" ? (active.value + 1) % count : active.value <= 0 ? count - 1 : active.value - 1;
        field.value.querySelectorAll("[role=option]")[active.value]?.scrollIntoView({ block: "nearest" });
    } else return;
    e.preventDefault();
}
function paste(e) {
    if (!props.youtube) return;
    const text = e.clipboardData?.getData("text/plain")?.trim();
    if (!text || !youtubeLink(text)) return;
    e.preventDefault();
    submit(text);
}
function submit(value) {
    query.value = value;
    emit("search");
}
function begin() {
    focused.value = true;
    stop?.();
    stop = followKeyboard(input.value, field.value);
}
function end() {
    focused.value = false;
    stop?.();
    stop = undefined;
}
function focus() {
    input.value.focus({ preventScroll: true });
}
function clear() {
    query.value = "";
    focus();
}
defineExpose({ focus, blur: () => input.value.blur() });
onBeforeUnmount(end);
</script>
<style scoped>
.query-options {
    position: absolute;
    top: calc(100% + 6px);
    inset-inline: 0;
    z-index: 32;
    overflow: auto;
    max-height: min(242px, 40dvh);
    padding: 4px;
    background: #1b2027;
    border: 1px solid var(--line);
    border-radius: 16px;
    box-shadow: 0 10px 24px #0005;
}
.query-options button {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    min-height: 44px;
    padding: 0 12px;
    border: 0;
    background: transparent;
    color: inherit;
    text-align: left;
    border-radius: 12px;
    cursor: pointer;
}
.query-options span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
}
.query-options .ui-icon {
    color: var(--text-dim);
    flex: none;
}
.query-options button:is(:hover, [aria-selected="true"]) {
    background: #ffffff12;
}
@media (max-width: 650px) {
    .query-options {
        top: auto;
        bottom: calc(100% + 12px);
        inset-inline: -6px -56px;
        max-height: min(242px, calc(100dvh - var(--keyboard-inset, 0px) - 145px));
    }
}
</style>
