<template>
    <section class="page request-browser">
        <div class="page-heading library-heading">
            <div>
                <p class="eyebrow">{{ section === "activity" ? "Request queue" : "Request something new" }}</p>
                <h1>{{ title }}</h1>
            </div>
            <form v-if="section !== 'activity'" class="library-tools request-tools" @submit.prevent="search">
                <input
                    v-model.trim="query"
                    :aria-label="`Search requestable ${title.toLowerCase()}`"
                    :placeholder="`Search ${title.toLowerCase()}`"
                />
                <select v-model="qualityProfile" aria-label="Quality profile">
                    <option value="1080p">1080p</option>
                    <option value="4k">4K</option>
                    <option value="any">Any quality</option>
                </select>
                <button class="button primary" :disabled="loading || !query">
                    {{ loading ? "Searching…" : "Search" }}
                </button>
            </form>
            <button v-else class="button secondary" :disabled="loading" @click="loadActivity">Refresh</button>
        </div>

        <p v-if="error" class="notice error-text">{{ error }}</p>
        <p v-if="message" class="notice request-success">{{ message }}</p>

        <div v-if="section === 'activity' && requests.length" class="request-activity">
            <article v-for="item in requests" :key="item.id" class="request-activity-item">
                <span class="request-activity-icon" aria-hidden="true">{{
                    item.media.type === "movie" ? "▰" : "▣"
                }}</span>
                <div>
                    <strong>{{ item.title }}</strong>
                    <small>{{ scopeLabel(item) }} · {{ item.qualityProfile }}</small>
                </div>
                <span class="request-state" :data-state="item.status">{{ item.status }}</span>
                <button
                    v-if="canCancel(item)"
                    class="button secondary request-cancel"
                    :disabled="cancelling === item.id"
                    @click="cancel(item)"
                >
                    {{ cancelling === item.id ? "Cancelling…" : "Cancel" }}
                </button>
            </article>
        </div>

        <div v-else-if="section !== 'activity' && results.length" class="poster-grid request-grid">
            <article v-for="item in results" :key="`${item.media.source}:${item.media.id}`" class="request-card">
                <div class="poster-art">
                    <img v-if="item.posterUrl" :src="item.posterUrl" :alt="`${item.title} poster`" loading="lazy" />
                    <span v-else aria-hidden="true">{{ item.media.type === "movie" ? "▰" : "▣" }}</span>
                    <span v-if="item.inLibrary" class="request-availability">In library</span>
                </div>
                <div class="request-card-copy">
                    <strong>{{ item.title }}</strong>
                    <small>{{ item.year || "Year unknown" }}</small>
                </div>
                <button
                    class="button primary request-button"
                    :disabled="item.inLibrary || requesting === item.media.id"
                    @click="requestMedia(item)"
                >
                    {{ item.inLibrary ? "Available" : requesting === item.media.id ? "Requesting…" : "Request" }}
                </button>
            </article>
        </div>

        <div v-else-if="!loading" class="empty-state request-empty">
            <span class="request-empty-icon" aria-hidden="true">{{ section === "activity" ? "↧" : "⌕" }}</span>
            <h2>{{ emptyTitle }}</h2>
            <p>{{ emptyMessage }}</p>
        </div>
    </section>
</template>

<script setup>
import { computed, ref, watch } from "vue";
import { api } from "../api.js";

const props = defineProps({
    section: {
        type: String,
        default: "movies",
        validator: value => ["movies", "tvshows", "activity"].includes(value),
    },
});

const query = ref("");
const qualityProfile = ref("1080p");
const results = ref([]);
const requests = ref([]);
const loading = ref(false);
const requesting = ref("");
const cancelling = ref("");
const error = ref("");
const message = ref("");

const title = computed(() => {
    if (props.section === "tvshows") return "TV Shows";
    if (props.section === "activity") return "Activity";
    return "Movies";
});
const emptyTitle = computed(() => {
    if (props.section === "activity") return "No requests yet";
    return `Search for ${title.value.toLowerCase()}`;
});
const emptyMessage = computed(() => {
    if (props.section === "activity") return "Requested, downloading, and recently available media will appear here.";
    return `Find a ${props.section === "movies" ? "movie" : "show"} by title, then request it with one click.`;
});

async function search() {
    if (!query.value || loading.value) return;
    loading.value = true;
    error.value = "";
    message.value = "";
    try {
        const payload = await api.mediaCatalog(query.value, props.section === "movies" ? "movie" : "tv");
        results.value = payload.items ?? [];
    } catch (caught) {
        error.value = caught.message;
        results.value = [];
    } finally {
        loading.value = false;
    }
}

async function requestMedia(item) {
    if (requesting.value) return;
    requesting.value = item.media.id;
    error.value = "";
    message.value = "";
    try {
        await api.createMediaRequest(
            {
                media: item.media,
                title: item.title,
                scope: { kind: item.media.type === "movie" ? "movie" : "show" },
                qualityProfile: qualityProfile.value,
                requestedBy: "user:local",
            },
            requestKey(),
        );
        message.value = `${item.title} was added to Activity.`;
    } catch (caught) {
        error.value = caught.message;
    } finally {
        requesting.value = "";
    }
}

async function loadActivity() {
    loading.value = true;
    error.value = "";
    message.value = "";
    try {
        const payload = await api.mediaRequests();
        requests.value = payload.items ?? [];
    } catch (caught) {
        error.value = caught.message;
        requests.value = [];
    } finally {
        loading.value = false;
    }
}

async function cancel(item) {
    cancelling.value = item.id;
    error.value = "";
    try {
        const updated = await api.cancelMediaRequest(item.id);
        requests.value = requests.value.map(candidate => (candidate.id === updated.id ? updated : candidate));
    } catch (caught) {
        error.value = caught.message;
    } finally {
        cancelling.value = "";
    }
}

function canCancel(item) {
    return ["requested", "searching", "downloading"].includes(item.status);
}

function scopeLabel(item) {
    if (item.scope.kind === "season") return `Season ${item.scope.season}`;
    if (item.scope.kind === "episode") return `S${item.scope.season}E${item.scope.episode}`;
    return item.scope.kind === "show" ? "Full show" : "Movie";
}

function requestKey() {
    return globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random().toString(16).slice(2)}`;
}

watch(
    () => props.section,
    section => {
        query.value = "";
        results.value = [];
        error.value = "";
        message.value = "";
        if (section === "activity") void loadActivity();
    },
    { immediate: true },
);
</script>
