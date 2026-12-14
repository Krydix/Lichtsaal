<template>
    <button
        class="screen-trigger"
        :class="{ sharing: status.mine, occupied: status.claimed }"
        aria-haspopup="dialog"
        :aria-label="status.mine ? 'Sharing on TV' : 'Watch together'"
        @click="open"
    >
        <svg class="ui-icon" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M3 9V4h18v15h-8M3 13a7 7 0 0 1 7 7M3 17a3 3 0 0 1 3 3M3 20h.1" />
        </svg>
    </button>
    <dialog ref="panel" class="screen-panel" aria-labelledby="share-title" @click.self="panel.close()">
        <section>
            <button class="header-settings" aria-label="Close screen menu" @click="panel.close()">
                <UiIcon name="close" />
            </button>
            <p class="eyebrow">Lichtsaal · {{ status.phones || 1 }} {{ status.phones > 1 ? "remotes" : "remote" }}</p>
            <h2 id="share-title">Watch together</h2>
            <p class="muted">
                {{
                    status.mine
                        ? "You’re sharing your browsing with the room."
                        : status.claimed
                          ? "Another remote is sharing. Take over to show your picks instead."
                          : "Share the titles you browse and open. Settings and search text stay private."
                }}
            </p>
            <p v-if="playing" class="muted">The selection will appear when playback ends.</p>
            <button class="button primary" :disabled="busy" @click="act(status.mine ? 'release' : 'claim')">
                {{ status.mine ? "Stop sharing" : status.claimed ? "Take over TV" : "Show on TV" }}
            </button>
            <button class="text-button" :disabled="busy" @click="act(status.invite ? 'dismiss' : 'invite')">
                {{ status.invite ? "Hide QR code" : "Show QR code to invite someone" }}
            </button>
            <p v-if="problem" role="alert" class="error-text">{{ problem }}</p>
        </section>
    </dialog>
</template>
<script setup>
import { onMounted, onUnmounted, ref, watch } from "vue";
import { request } from "../http.ts";
import { screenAnchor } from "../screen.js";
import UiIcon from "./UiIcon.js";
const props = defineProps({ page: { type: Function, required: true }, playing: Boolean });
const emit = defineEmits(["notify"]);
const panel = ref(null),
    status = ref({}),
    busy = ref(false),
    problem = ref("");
// Separate sessions even for two tabs with the same paired cookie. getRandomValues
// also works over plain HTTP on the LAN.
const session = Array.from(crypto.getRandomValues(new Uint8Array(16)), n => n.toString(16).padStart(2, "0")).join("");
const tick = ref(0);
let timer,
    scrollTimer,
    heartbeat,
    dirty = false,
    disposed = false,
    last = "",
    running = false,
    pending = "";
function schedule() {
    if (!status.value.mine || scrollTimer) return;
    scrollTimer = setTimeout(() => {
        scrollTimer = undefined;
        tick.value++;
    }, 120);
}
let menuAnchor;
function snapshot() {
    return props.page(panel.value?.open ? menuAnchor : screenAnchor());
}
watch(
    () => {
        if (!status.value.mine) return "";
        void tick.value;
        return JSON.stringify(snapshot());
    },
    value => {
        if (!value || last === value) return;
        clearTimeout(timer);
        timer = setTimeout(() => sync("update"), 45);
    },
    { flush: "post" },
);

function open() {
    menuAnchor = screenAnchor();
    panel.value.showModal();
    sync();
}
function act(action) {
    busy.value = true;
    sync(action);
}
// Serialize commands and coalesce scroll events while a request is in flight.
async function sync(action = "presence") {
    if (disposed || document.hidden) {
        busy.value = false;
        return;
    }
    if (running) {
        if (action === "update") dirty = true;
        else if (action !== "presence") pending = action;
        return;
    }
    running = true;
    const explicit = !["presence", "update"].includes(action);
    try {
        const previous = status.value;
        const page = action === "claim" || previous.mine ? snapshot() : undefined;
        const value = JSON.stringify(page);
        if (!explicit) action = previous.mine && value !== last ? "update" : "presence";
        const reply = await request("/api/screen", {
            method: "POST",
            signal: AbortSignal.timeout?.(4500),
            body: JSON.stringify({
                session,
                action,
                revision: previous.revision,
                browse: action === "claim" || action === "update" ? page : undefined,
            }),
        });
        if (disposed) return;
        if (previous.mine && !reply.mine && action !== "release")
            emit("notify", reply.claimed ? "Another remote took over the TV" : "Screen sharing ended");
        if (action === "claim" || action === "update") last = value;
        if (!reply.mine) last = "";
        status.value = reply;
        problem.value = "";
        if (explicit) {
            panel.value.close();
            emit(
                "notify",
                {
                    claim: "Sharing on TV",
                    release: "Sharing stopped",
                    invite: "QR code on TV for 60 seconds",
                    dismiss: "QR code hidden",
                }[action],
            );
        }
    } catch {
        problem.value = "Couldn’t reach the TV. Try again.";
    } finally {
        if (explicit) busy.value = false;
        running = false;
        const next = pending || (dirty ? "update" : "");
        pending = "";
        dirty = false;
        if (next) void sync(next);
    }
}
function resume() {
    if (!document.hidden) void sync();
}
function leave() {
    void fetch("/api/screen", {
        method: "POST",
        keepalive: true,
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ session, action: "leave" }),
    }).catch(() => {});
}
onMounted(() => {
    void sync();
    heartbeat = setInterval(resume, 4000);
    document.addEventListener("visibilitychange", resume);
    window.addEventListener("scroll", schedule, true);
    window.addEventListener("resize", schedule);
    window.addEventListener("pagehide", leave);
});
onUnmounted(() => {
    disposed = true;
    clearInterval(heartbeat);
    clearTimeout(timer);
    clearTimeout(scrollTimer);
    document.removeEventListener("visibilitychange", resume);
    window.removeEventListener("scroll", schedule, true);
    window.removeEventListener("resize", schedule);
    window.removeEventListener("pagehide", leave);
    leave();
});
</script>
<style scoped>
.screen-trigger {
    display: grid;
    place-items: center;
    flex: none;
    width: 44px;
    height: 44px;
    border: 0;
    border-radius: 12px;
    background: transparent;
    color: var(--text);
    cursor: pointer;
    position: relative;
}
.screen-trigger.occupied:after {
    content: "";
    position: absolute;
    top: 3px;
    right: 3px;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: #ffb95e;
}
.screen-trigger.sharing {
    background: #ff334f24;
    color: #ff6078;
}
.screen-trigger.sharing:after {
    background: currentColor;
}
.screen-panel {
    margin: auto;
    padding: 0;
    width: min(400px, calc(100vw - 24px));
    border: 1px solid var(--line);
    border-radius: 24px;
    color: var(--text);
    background: var(--surface);
}
.screen-panel::backdrop {
    background: #0009;
}
.screen-panel section {
    padding: 24px;
    display: grid;
    gap: 14px;
    position: relative;
}
.screen-panel .header-settings {
    position: absolute;
    top: 16px;
    right: 16px;
}
.screen-panel p,
.screen-panel h2 {
    margin: 0;
    line-height: 1.4;
}
.screen-panel .text-button {
    min-height: 44px;
    justify-content: center;
}
@media (max-width: 650px) {
    .screen-panel {
        margin: auto auto max(12px, env(safe-area-inset-bottom));
    }
}
</style>
