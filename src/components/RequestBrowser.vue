<template>
    <section class="page request-browser">
        <div class="page-heading library-heading">
            <div>
                <p class="eyebrow">{{ section === "activity" ? "Request queue" : "Request something new" }}</p>
                <h1>{{ title }}</h1>
                <p v-if="section !== 'activity'" class="request-heading-copy">
                    {{ query && !loading ? `Results for “${query}”` : `Popular ${title.toLowerCase()} to discover` }}
                </p>
            </div>
            <form v-if="section !== 'activity'" class="library-tools request-tools" @submit.prevent="search">
                <input
                    v-model.trim="query"
                    :aria-label="`Search requestable ${title.toLowerCase()}`"
                    :placeholder="`Search ${title.toLowerCase()}`"
                    autocomplete="off"
                />
                <select v-model="qualityProfile" aria-label="Quality profile">
                    <option value="1080p">1080p</option>
                    <option value="4k">4K</option>
                    <option value="any">Any quality</option>
                </select>
                <button class="button primary" :disabled="loading || !query">
                    {{ loading && query ? "Searching…" : "Search" }}
                </button>
                <button v-if="query" class="button secondary request-clear" type="button" @click="clearSearch">
                    Clear
                </button>
            </form>
            <div v-else class="heading-actions">
                <button v-if="clearablePastCount" class="button secondary" type="button" @click="clearPastRequests">
                    Clear past ({{ clearablePastCount }})
                </button>
                <button v-if="clearedPastCount" class="text-button" type="button" @click="restoreClearedRequests">
                    Show cleared ({{ clearedPastCount }})
                </button>
                <button class="button secondary" :disabled="loading" @click="loadActivity">Refresh</button>
            </div>
        </div>

        <div v-if="vpn && !vpn.gateOpen" class="notice vpn-banner" role="status">
            <div>
                <strong>Downloads are blocked.</strong>
                <span>{{ vpn.reason || "The VPN is not protecting downloads right now." }}</span>
            </div>
            <button class="button secondary small" type="button" @click="emit('open-settings')">
                {{ vpn.configured ? "VPN settings" : "Set up VPN" }}
            </button>
        </div>
        <div v-if="error" class="notice error-text request-error" role="alert">
            <span>{{ error }}</span>
            <button class="text-button" @click="retry">Try again</button>
        </div>
        <p v-if="message" class="notice request-success" role="status">{{ message }}</p>

        <div v-if="section === 'activity' && visibleRequests.length" class="request-activity">
            <article v-for="item in visibleRequests" :key="item.id" class="request-activity-item">
                <span class="request-activity-icon" aria-hidden="true">{{
                    item.media.type === "movie" ? "▰" : "▣"
                }}</span>
                <div>
                    <strong>{{ item.title }}</strong>
                    <small>{{ scopeLabel(item) }} · {{ item.qualityProfile }}</small>
                </div>
                <span class="request-state" :data-state="item.status">{{ statusLabel(item.status) }}</span>
                <button
                    v-if="canSearchReleases(item)"
                    class="button secondary request-release-button"
                    :disabled="releaseSearching === item.id"
                    @click="findReleases(item)"
                >
                    {{
                        releaseSearching === item.id
                            ? "Searching…"
                            : releaseSearches[item.id]
                              ? "Search again"
                              : "Find releases"
                    }}
                </button>
                <button
                    v-if="canCancel(item)"
                    class="button secondary request-cancel"
                    :disabled="cancelling === item.id"
                    @click="cancel(item)"
                >
                    {{ cancelling === item.id ? "Cancelling…" : "Cancel" }}
                </button>
                <section
                    v-if="requestDownload(item)"
                    class="request-download-panel"
                    :data-state="requestDownload(item).state"
                >
                    <div class="request-download-heading">
                        <div>
                            <strong>{{ requestDownload(item).name || "Torrent metadata" }}</strong>
                            <small>
                                {{ statusLabel(requestDownload(item).state) }} ·
                                {{ formatPercent(requestDownload(item).progress) }}
                            </small>
                        </div>
                        <span v-if="requestDownload(item).totalBytes">
                            {{ formatBytes(requestDownload(item).completedBytes) }} /
                            {{ formatBytes(requestDownload(item).totalBytes) }}
                        </span>
                        <span v-else>Waiting for metadata</span>
                    </div>
                    <div
                        class="request-download-progress"
                        role="progressbar"
                        aria-label="Torrent download progress"
                        aria-valuemin="0"
                        aria-valuemax="100"
                        :aria-valuenow="Math.round((requestDownload(item).progress || 0) * 100)"
                    >
                        <span
                            :style="{ width: `${Math.min(100, (requestDownload(item).progress || 0) * 100)}%` }"
                        ></span>
                    </div>
                    <div class="request-download-metrics">
                        <span>↓ {{ formatRate(requestDownload(item).downloadRate) }}</span>
                        <span>↑ {{ formatRate(requestDownload(item).uploadRate) }}</span>
                        <span>{{ requestDownload(item).peers }} connected peers</span>
                        <span>{{ requestDownload(item).seeders }} connected seeders</span>
                    </div>
                    <p v-if="requestDownload(item).error">{{ requestDownload(item).error }}</p>
                </section>
                <section
                    v-if="requestImport(item)"
                    class="request-import-panel"
                    :data-state="requestImport(item).state"
                >
                    <div class="request-import-heading">
                        <div>
                            <strong>Library import</strong>
                            <small>{{ statusLabel(requestImport(item).state) }} · {{ requestImport(item).mode }}</small>
                        </div>
                        <span
                            >{{ linkedImportFiles(requestImport(item)) }} /
                            {{ requestImport(item).files.length }} linked</span
                        >
                    </div>
                    <ul v-if="requestImport(item).files.length">
                        <li v-for="file in requestImport(item).files" :key="file.id">
                            <span>{{ file.relativePath }}</span>
                            <small>{{ formatBytes(file.length) }} · SHA-256 {{ file.sha256.slice(0, 12) }}…</small>
                        </li>
                    </ul>
                    <p v-if="requestImport(item).error">{{ requestImport(item).error }}</p>
                </section>
                <section
                    v-if="requestKodiScan(item)"
                    class="request-job-panel"
                    :data-state="requestKodiScan(item).state"
                >
                    <div>
                        <strong>Kodi library scan</strong>
                        <small>
                            Attempt {{ requestKodiScan(item).attempts }} ·
                            {{ statusLabel(requestKodiScan(item).state) }}
                        </small>
                    </div>
                    <p v-if="requestKodiScan(item).lastError">{{ requestKodiScan(item).lastError }}</p>
                </section>
                <section v-if="requestJob(item)" class="request-job-panel" :data-state="requestJob(item).status">
                    <div>
                        <strong>{{ jobLabel(requestJob(item)) }}</strong>
                        <small>
                            Attempt {{ requestJob(item).attempts }} of {{ requestJob(item).maxAttempts }} ·
                            {{ jobStatusLabel(requestJob(item)) }}
                        </small>
                    </div>
                    <p v-if="requestJob(item).lastError">{{ requestJob(item).lastError }}</p>
                </section>
                <p v-else-if="item.error" class="request-job-reason">{{ item.error }}</p>
                <section v-if="releaseErrors[item.id]" class="request-release-panel notice error-text">
                    {{ releaseErrors[item.id] }}
                </section>
                <section v-else-if="releaseSearches[item.id]" class="request-release-panel">
                    <div class="request-release-summary">
                        <div>
                            <strong>{{ item.selectedReleaseId ? "Release selected" : "Release decisions" }}</strong>
                            <small>
                                {{
                                    item.selectedReleaseId
                                        ? selectedReleaseTitle(item)
                                        : releaseSummary(releaseSearches[item.id])
                                }}
                            </small>
                        </div>
                        <div class="request-release-summary-actions">
                            <span>{{ formatDateTime(releaseSearches[item.id].createdAt) }}</span>
                            <button
                                v-if="item.selectedReleaseId"
                                class="text-button"
                                type="button"
                                @click="toggleReleaseDetails(item.id)"
                            >
                                {{ isReleaseExpanded(item) ? "Collapse" : "Show decisions" }}
                            </button>
                        </div>
                    </div>
                    <template v-if="isReleaseExpanded(item)">
                        <p
                            v-for="indexer in failedIndexers(releaseSearches[item.id])"
                            :key="indexer.indexerId"
                            class="request-indexer-error"
                        >
                            {{ indexer.indexerName }}: {{ indexer.error }}
                        </p>
                        <div v-if="releaseSearches[item.id].items?.length" class="request-release-list">
                            <article
                                v-for="candidate in releaseSearches[item.id].items"
                                :key="candidate.id"
                                class="request-release-candidate"
                                :class="{
                                    rejected: !candidate.decision.accepted,
                                    selected: item.selectedReleaseId === candidate.id,
                                }"
                            >
                                <div class="request-release-title">
                                    <strong>{{ candidate.title }}</strong>
                                    <small>
                                        {{ candidate.indexerName }} · {{ formatBytes(candidate.size) }} ·
                                        {{ candidate.seeders }} seeders
                                    </small>
                                </div>
                                <div class="request-release-actions">
                                    <span
                                        class="request-release-score"
                                        :class="candidate.decision.accepted ? 'accepted' : 'rejected'"
                                    >
                                        {{ candidate.decision.accepted ? "Accepted" : "Rejected" }} ·
                                        {{ candidate.decision.score }}
                                    </span>
                                    <button
                                        v-if="candidate.decision.accepted"
                                        class="button primary request-select-release"
                                        :disabled="
                                            selectingRelease === candidate.id ||
                                            Boolean(item.selectedReleaseId) ||
                                            item.status !== 'searching'
                                        "
                                        @click="selectRelease(item, candidate)"
                                    >
                                        {{
                                            item.selectedReleaseId === candidate.id
                                                ? "Selected"
                                                : selectingRelease === candidate.id
                                                  ? "Selecting…"
                                                  : "Select release"
                                        }}
                                    </button>
                                </div>
                                <details>
                                    <summary>Why this decision?</summary>
                                    <ul>
                                        <li
                                            v-for="reason in candidate.decision.reasons"
                                            :key="`${reason.code}:${reason.field}:${reason.value}`"
                                            :class="`reason-${reason.kind}`"
                                        >
                                            {{ reason.message
                                            }}<template v-if="reason.points"> ({{ signed(reason.points) }})</template>
                                        </li>
                                    </ul>
                                </details>
                            </article>
                        </div>
                        <p v-else class="muted">
                            No candidates were returned. Check the indexer messages above and try again.
                        </p>
                    </template>
                </section>
            </article>
        </div>

        <div v-else-if="section !== 'activity' && results.length" class="poster-grid request-grid" aria-live="polite">
            <article
                v-for="item in results"
                :key="`${item.media.source}:${item.media.id}`"
                class="request-card"
                :class="{ 'is-available': item.inLibrary && item.media.type === 'movie' }"
            >
                <button
                    class="request-card-open"
                    :aria-label="`View details for ${item.title}`"
                    @click="openDetails(item, $event)"
                >
                    <span class="poster-art">
                        <img v-if="item.posterUrl" :src="item.posterUrl" :alt="`${item.title} poster`" loading="lazy" />
                        <span v-else aria-hidden="true">{{ item.media.type === "movie" ? "▰" : "▣" }}</span>
                        <span v-if="item.inLibrary" class="request-availability">Available</span>
                        <span v-else-if="item.requestId" class="request-availability requested">{{
                            item.media.type === "movie" ? "Already requested" : "Has requests"
                        }}</span>
                        <span class="request-detail-hint" aria-hidden="true">Details</span>
                    </span>
                    <span class="request-card-copy">
                        <strong>{{ item.title }}</strong>
                        <small>{{ item.year || "Year unknown" }}</small>
                    </span>
                </button>
                <button
                    v-if="item.inLibrary && item.media.type === 'movie'"
                    class="button secondary request-button"
                    disabled
                >
                    Available
                </button>
                <button
                    v-else-if="item.requestId && item.media.type === 'movie'"
                    class="button secondary request-button"
                    @click="openActivity"
                >
                    View activity
                </button>
                <button
                    v-else-if="item.media.type === 'movie'"
                    class="button primary request-button"
                    :disabled="Boolean(requesting)"
                    @click="requestMedia(item, { kind: 'movie' })"
                >
                    {{ isRequesting(item, { kind: "movie" }) ? "Requesting…" : "Request" }}
                </button>
                <button v-else class="button secondary request-button" @click="openDetails(item, $event)">
                    Choose episodes
                </button>
                <button
                    v-if="item.requestId && item.media.type === 'tv'"
                    class="text-button request-card-activity"
                    @click="openActivity"
                >
                    Has requests · View activity
                </button>
            </article>
        </div>

        <div v-else-if="loading && section !== 'activity'" class="poster-grid request-grid" aria-label="Loading titles">
            <span v-for="index in 12" :key="index" class="poster-placeholder" />
        </div>

        <div v-else-if="!loading" class="empty-state request-empty">
            <span class="request-empty-icon" aria-hidden="true">
                <svg class="ui-icon" viewBox="0 0 24 24">
                    <path
                        :d="
                            section === 'activity'
                                ? 'M12 4v11 M7 11l5 5 5-5 M5 20h14'
                                : 'M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14z M16.5 16.5 20 20'
                        "
                    />
                </svg>
            </span>
            <h2>{{ emptyTitle }}</h2>
            <p>{{ emptyMessage }}</p>
        </div>

        <Teleport to="body">
            <div v-if="selected" class="request-dialog-backdrop" @mousedown.self="closeDetails">
                <section
                    ref="dialogPanel"
                    class="request-dialog"
                    role="dialog"
                    aria-modal="true"
                    :aria-labelledby="detailTitleId"
                    tabindex="-1"
                >
                    <button class="request-dialog-close" aria-label="Close details" @click="closeDetails">×</button>
                    <div
                        class="request-detail-hero"
                        :class="{ 'has-backdrop': selected.backdropUrl }"
                        :style="selected.backdropUrl ? { backgroundImage: `url(${selected.backdropUrl})` } : {}"
                    >
                        <div class="request-detail-shade" />
                        <img
                            v-if="selected.posterUrl"
                            class="request-detail-poster"
                            :src="selected.posterUrl"
                            :alt="`${selected.title} poster`"
                        />
                        <div v-else class="request-detail-poster placeholder" aria-hidden="true">
                            {{ selected.media.type === "movie" ? "▰" : "▣" }}
                        </div>
                        <div class="request-detail-copy">
                            <p class="eyebrow">{{ selected.media.type === "movie" ? "Movie" : "TV show" }}</p>
                            <h2 :id="detailTitleId">{{ selected.title }}</h2>
                            <p class="request-detail-meta">{{ detailMetadata }}</p>
                            <p v-if="genreLabel" class="request-detail-genres">{{ genreLabel }}</p>
                            <p v-if="selected.overview" class="request-detail-overview">{{ selected.overview }}</p>
                        </div>
                    </div>

                    <div class="request-detail-body">
                        <p v-if="detailLoading" class="request-detail-loading" role="status">Loading full details…</p>
                        <div v-if="detailError" class="notice error-text request-error" role="alert">
                            <span>{{ detailError }}</span>
                            <button class="text-button" @click="loadDetails">Try again</button>
                        </div>

                        <div class="request-detail-actions">
                            <label>
                                <span>Quality</span>
                                <select v-model="qualityProfile" aria-label="Request quality profile">
                                    <option value="1080p">1080p</option>
                                    <option value="4k">4K</option>
                                    <option value="any">Any quality</option>
                                </select>
                            </label>
                            <button
                                v-if="selected.inLibrary && selected.media.type === 'movie'"
                                class="button secondary"
                                disabled
                            >
                                Available
                            </button>
                            <button
                                v-else-if="selected.requestId && selected.media.type === 'movie'"
                                class="button secondary"
                                @click="openActivity"
                            >
                                Already requested · View activity
                            </button>
                            <button
                                v-else-if="selected.media.type === 'movie'"
                                class="button primary"
                                :disabled="Boolean(requesting)"
                                @click="requestMedia(selected, { kind: 'movie' })"
                            >
                                {{ isRequesting(selected, { kind: "movie" }) ? "Requesting…" : "Request movie" }}
                            </button>
                            <span v-else class="muted">Choose a season or episode below.</span>
                            <button
                                v-if="selected.requestId && selected.media.type === 'tv'"
                                class="text-button request-detail-activity"
                                @click="openActivity"
                            >
                                Has requests · View activity
                            </button>
                        </div>

                        <section
                            v-if="selected.media.type === 'tv' && selected.seasons?.length"
                            class="request-seasons"
                        >
                            <div class="request-section-heading">
                                <div>
                                    <p class="eyebrow">Browse episodes</p>
                                    <h3>Seasons</h3>
                                </div>
                                <small>{{ selected.seasons.length }} seasons</small>
                            </div>

                            <article v-for="season in selected.seasons" :key="season.number" class="request-season">
                                <div class="request-season-summary">
                                    <button
                                        class="request-season-open"
                                        :aria-expanded="openSeason === season.number"
                                        @click="toggleSeason(season)"
                                    >
                                        <img v-if="season.posterUrl" :src="season.posterUrl" alt="" loading="lazy" />
                                        <span v-else class="request-season-placeholder" aria-hidden="true"
                                            >S{{ season.number }}</span
                                        >
                                        <span>
                                            <strong>{{ season.name || seasonName(season.number) }}</strong>
                                            <small>
                                                {{ season.episodeCount || "Unknown" }} episodes<span
                                                    v-if="season.airDate"
                                                >
                                                    · {{ formatDate(season.airDate) }}</span
                                                >
                                            </small>
                                        </span>
                                        <b aria-hidden="true">{{ openSeason === season.number ? "−" : "+" }}</b>
                                    </button>
                                    <button
                                        class="button secondary request-season-button"
                                        :disabled="season.inLibrary || Boolean(requesting)"
                                        @click="requestMedia(selected, { kind: 'season', season: season.number })"
                                    >
                                        {{
                                            isRequesting(selected, { kind: "season", season: season.number })
                                                ? "Requesting…"
                                                : season.inLibrary
                                                  ? "In library"
                                                  : "Request season"
                                        }}
                                    </button>
                                </div>

                                <div v-if="openSeason === season.number" class="request-episodes">
                                    <p v-if="seasonLoading === season.number" class="request-detail-loading">
                                        Loading episodes…
                                    </p>
                                    <div
                                        v-else-if="seasonErrors[season.number]"
                                        class="notice error-text request-error"
                                        role="alert"
                                    >
                                        <span>{{ seasonErrors[season.number] }}</span>
                                        <button class="text-button" @click="loadSeason(season.number, true)">
                                            Try again
                                        </button>
                                    </div>
                                    <article
                                        v-for="episode in seasonData[season.number]?.episodes ?? []"
                                        v-else
                                        :key="episode.number"
                                        class="request-episode"
                                    >
                                        <img v-if="episode.stillUrl" :src="episode.stillUrl" alt="" loading="lazy" />
                                        <span v-else class="request-episode-placeholder" aria-hidden="true"
                                            >E{{ episode.number }}</span
                                        >
                                        <div>
                                            <strong
                                                >{{ episode.number }}.
                                                {{ episode.name || `Episode ${episode.number}` }}</strong
                                            >
                                            <small v-if="episode.airDate">{{ formatDate(episode.airDate) }}</small>
                                            <p v-if="episode.overview">{{ episode.overview }}</p>
                                        </div>
                                        <button
                                            class="button secondary"
                                            :aria-label="`Request ${episode.name || `episode ${episode.number}`}`"
                                            :disabled="
                                                episode.inLibrary || Boolean(episode.requestId) || Boolean(requesting)
                                            "
                                            @click="
                                                requestMedia(selected, {
                                                    kind: 'episode',
                                                    season: season.number,
                                                    episode: episode.number,
                                                })
                                            "
                                        >
                                            {{
                                                isRequesting(selected, {
                                                    kind: "episode",
                                                    season: season.number,
                                                    episode: episode.number,
                                                })
                                                    ? "Requesting…"
                                                    : episode.inLibrary
                                                      ? "In library"
                                                      : episode.requestId
                                                        ? "Requested"
                                                        : "Request"
                                            }}
                                        </button>
                                    </article>
                                    <p
                                        v-if="seasonData[season.number] && !seasonData[season.number].episodes?.length"
                                        class="request-detail-loading"
                                    >
                                        No episode details are available for this season.
                                    </p>
                                </div>
                            </article>
                        </section>
                    </div>
                </section>
            </div>
        </Teleport>
    </section>
</template>

<script setup>
import { computed, nextTick, onBeforeUnmount, ref, watch } from "vue";
import { api } from "../api.js";

const props = defineProps({
    section: {
        type: String,
        default: "movies",
        validator: value => ["movies", "tvshows", "activity"].includes(value),
    },
});
const emit = defineEmits(["open-activity", "open-settings"]);

const query = ref("");
const qualityProfile = ref("1080p");
const results = ref([]);
const requests = ref([]);
const loading = ref(false);
const requesting = ref("");
const cancelling = ref("");
const releaseSearching = ref("");
const selectingRelease = ref("");
const releaseSearches = ref({});
const releaseErrors = ref({});
const jobs = ref([]);
const downloads = ref([]);
const imports = ref([]);
const kodiScans = ref([]);
const clearedRequestIds = ref(readClearedRequestIds());
const expandedReleaseIds = ref(new Set());
const error = ref("");
const message = ref("");
const vpn = ref(null);
async function refreshVpn() {
    try {
        vpn.value = await api.vpnStatus();
    } catch {
        // Keep the last known state; the next poll retries.
    }
}
refreshVpn();
const vpnTimer = window.setInterval(refreshVpn, 5000);
const selected = ref(null);
const detailLoading = ref(false);
const detailError = ref("");
const dialogPanel = ref(null);
const openSeason = ref(null);
const seasonData = ref({});
const seasonErrors = ref({});
const seasonLoading = ref(null);
let detailOpener = null;
let activityTimer = null;
let activityRefreshInFlight = false;

const title = computed(() => {
    if (props.section === "tvshows") return "TV Shows";
    if (props.section === "activity") return "Activity";
    return "Movies";
});
const mediaType = computed(() => (props.section === "movies" ? "movie" : "tv"));
const visibleRequests = computed(() =>
    requests.value.filter(item => !clearedRequestIds.value.has(item.id) || !isPastRequest(item)),
);
const clearablePastCount = computed(
    () => requests.value.filter(item => isPastRequest(item) && !clearedRequestIds.value.has(item.id)).length,
);
const clearedPastCount = computed(
    () => requests.value.filter(item => isPastRequest(item) && clearedRequestIds.value.has(item.id)).length,
);
const emptyTitle = computed(() => {
    if (props.section === "activity") return clearedPastCount.value ? "Past requests cleared" : "No requests yet";
    return query.value ? "No matching titles" : `No ${title.value.toLowerCase()} to show`;
});
const emptyMessage = computed(() => {
    if (props.section === "activity") {
        return clearedPastCount.value
            ? "Use Show cleared above to restore them to this view."
            : "Requested, downloading, and recently available media will appear here.";
    }
    if (query.value) return "Try another title or clear the search to return to Discover.";
    return "The catalog did not return any titles. Try refreshing in a moment.";
});
const detailTitleId = computed(() => `request-detail-${selected.value?.media?.id ?? "title"}`);
const genreLabel = computed(() =>
    (selected.value?.genres ?? [])
        .map(genre => (typeof genre === "string" ? genre : genre.name))
        .filter(Boolean)
        .join(" · "),
);
const detailMetadata = computed(() => {
    if (!selected.value) return "";
    const parts = [];
    if (selected.value.year) parts.push(selected.value.year);
    else if (selected.value.releaseDate) parts.push(new Date(selected.value.releaseDate).getFullYear());
    if (selected.value.runtimeMinutes) parts.push(formatRuntime(selected.value.runtimeMinutes));
    if (selected.value.releaseDate) parts.push(formatDate(selected.value.releaseDate));
    return parts.join(" · ") || "Details unavailable";
});

async function loadDiscover() {
    if (loading.value || props.section === "activity") return;
    loading.value = true;
    error.value = "";
    message.value = "";
    try {
        const payload = await api.discoverMedia(mediaType.value, 24);
        results.value = payload.items ?? [];
    } catch (caught) {
        error.value = `Couldn’t load ${title.value.toLowerCase()}. ${caught.message}`;
        results.value = [];
    } finally {
        loading.value = false;
    }
}

async function search() {
    if (!query.value || loading.value) return;
    loading.value = true;
    error.value = "";
    message.value = "";
    try {
        const payload = await api.mediaCatalog(query.value, mediaType.value);
        results.value = payload.items ?? [];
    } catch (caught) {
        error.value = `Search failed. ${caught.message}`;
        results.value = [];
    } finally {
        loading.value = false;
    }
}

async function clearSearch() {
    query.value = "";
    await loadDiscover();
}

function readClearedRequestIds() {
    try {
        const value = JSON.parse(globalThis.localStorage?.getItem("kodiyt:cleared-media-requests") ?? "[]");
        return new Set(Array.isArray(value) ? value.filter(id => typeof id === "string") : []);
    } catch {
        return new Set();
    }
}

function persistClearedRequestIds() {
    try {
        globalThis.localStorage?.setItem("kodiyt:cleared-media-requests", JSON.stringify([...clearedRequestIds.value]));
    } catch {
        // The Activity view still clears for this session if storage is unavailable.
    }
}

function clearPastRequests() {
    const cleared = new Set(clearedRequestIds.value);
    let count = 0;
    for (const item of requests.value) {
        if (!isPastRequest(item) || cleared.has(item.id)) continue;
        cleared.add(item.id);
        count += 1;
    }
    clearedRequestIds.value = cleared;
    persistClearedRequestIds();
    message.value = `${count} past request${count === 1 ? "" : "s"} cleared from this view.`;
}

function restoreClearedRequests() {
    const count = clearedPastCount.value;
    clearedRequestIds.value = new Set();
    persistClearedRequestIds();
    message.value = `${count} cleared request${count === 1 ? "" : "s"} restored.`;
}

function isPastRequest(item) {
    return ["available", "failed", "cancelled"].includes(item.status);
}

async function openDetails(item, event) {
    detailOpener = event?.currentTarget ?? document.activeElement;
    selected.value = { ...item };
    detailError.value = "";
    openSeason.value = null;
    seasonData.value = {};
    seasonErrors.value = {};
    document.body.classList.add("request-dialog-open");
    document.addEventListener("keydown", handleDialogKeydown);
    await nextTick();
    dialogPanel.value?.focus();
    await loadDetails();
}

async function loadDetails() {
    if (!selected.value) return;
    const identity = `${selected.value.media.type}:${selected.value.media.id}`;
    detailLoading.value = true;
    detailError.value = "";
    try {
        const payload = await api.mediaDetails(selected.value.media.type, selected.value.media.id);
        const details = payload.item ?? payload;
        if (`${selected.value?.media?.type}:${selected.value?.media?.id}` !== identity) return;
        selected.value = { ...selected.value, ...details, media: details.media ?? selected.value.media };
    } catch (caught) {
        detailError.value = `Couldn’t load full details. ${caught.message}`;
    } finally {
        detailLoading.value = false;
    }
}

function closeDetails() {
    selected.value = null;
    detailError.value = "";
    openSeason.value = null;
    document.body.classList.remove("request-dialog-open");
    document.removeEventListener("keydown", handleDialogKeydown);
    nextTick(() => detailOpener?.focus?.());
}

function handleDialogKeydown(event) {
    if (event.key === "Escape") {
        event.preventDefault();
        closeDetails();
        return;
    }
    if (event.key !== "Tab" || !dialogPanel.value) return;
    const focusable = [
        ...dialogPanel.value.querySelectorAll("button:not(:disabled), select:not(:disabled), [tabindex='0']"),
    ];
    if (!focusable.length) return;
    const first = focusable[0];
    const last = focusable.at(-1);
    if (event.shiftKey && document.activeElement === first) {
        event.preventDefault();
        last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        first.focus();
    }
}

async function toggleSeason(season) {
    if (openSeason.value === season.number) {
        openSeason.value = null;
        return;
    }
    openSeason.value = season.number;
    await loadSeason(season.number);
}

async function loadSeason(number, force = false) {
    if (!selected.value || (!force && seasonData.value[number])) return;
    seasonLoading.value = number;
    seasonErrors.value = { ...seasonErrors.value, [number]: "" };
    try {
        const payload = await api.mediaSeason(selected.value.media.id, number);
        seasonData.value = { ...seasonData.value, [number]: payload.season ?? payload };
    } catch (caught) {
        seasonErrors.value = { ...seasonErrors.value, [number]: `Couldn’t load this season. ${caught.message}` };
    } finally {
        seasonLoading.value = null;
    }
}

async function requestMedia(item, scope) {
    if (requesting.value || (item.media.type === "movie" && (item.inLibrary || item.requestId))) return;
    requesting.value = scopeKey(item, scope);
    error.value = "";
    message.value = "";
    try {
        const created = await api.createMediaRequest(
            {
                media: item.media,
                title: item.title,
                scope,
                qualityProfile: qualityProfile.value,
                requestedBy: "user:local",
            },
            requestKey(),
        );
        const requestId = created.id ?? "requested";
        results.value = results.value.map(candidate =>
            sameMedia(candidate, item) ? { ...candidate, requestId } : candidate,
        );
        if (selected.value && sameMedia(selected.value, item)) selected.value = { ...selected.value, requestId };
        message.value = `${item.title} (${scopeDescription(scope)}) was added to Activity.`;
    } catch (caught) {
        error.value = `Couldn’t create the request. ${caught.message}`;
    } finally {
        requesting.value = "";
    }
}

function openActivity() {
    closeDetails();
    emit("open-activity");
}

async function loadActivity(silent = false) {
    if (activityRefreshInFlight) return;
    activityRefreshInFlight = true;
    if (!silent) {
        loading.value = true;
        error.value = "";
        message.value = "";
    }
    try {
        const [payload, jobPayload, downloadPayload, importPayload, kodiScanPayload] = await Promise.all([
            api.mediaRequests(),
            api.mediaJobs(),
            api.mediaDownloads(),
            api.mediaImports(),
            api.kodiScans(),
        ]);
        requests.value = payload.items ?? [];
        jobs.value = jobPayload.items ?? [];
        downloads.value = downloadPayload.items ?? [];
        imports.value = importPayload.items ?? [];
        kodiScans.value = kodiScanPayload.items ?? [];
        const searchable = requests.value.filter(
            item =>
                !releaseSearches.value[item.id] &&
                item.scope.kind !== "show" &&
                (Boolean(item.selectedReleaseId) ||
                    ["searching", "release_selected", "awaiting_vpn"].includes(item.status)),
        );
        const searches = await Promise.allSettled(searchable.map(item => api.latestMediaReleases(item.id)));
        const restored = { ...releaseSearches.value };
        searches.forEach((result, index) => {
            if (result.status === "fulfilled") restored[searchable[index].id] = result.value;
        });
        releaseSearches.value = restored;
    } catch (caught) {
        if (!silent) {
            error.value = `Couldn’t load request activity. ${caught.message}`;
            requests.value = [];
        }
    } finally {
        if (!silent) loading.value = false;
        activityRefreshInFlight = false;
        scheduleActivityRefresh();
    }
}

function scheduleActivityRefresh() {
    globalThis.clearTimeout(activityTimer);
    activityTimer = null;
    if (props.section !== "activity" || !requests.value.some(isActive)) return;
    activityTimer = globalThis.setTimeout(() => void loadActivity(true), 2000);
}

async function selectRelease(item, candidate) {
    if (selectingRelease.value || !candidate.decision.accepted || item.status !== "searching") return;
    selectingRelease.value = candidate.id;
    releaseErrors.value = { ...releaseErrors.value, [item.id]: "" };
    try {
        const selection = await api.selectMediaRelease(item.id, candidate.id);
        requests.value = requests.value.map(request => (request.id === item.id ? selection.request : request));
        jobs.value = [selection.job, ...jobs.value.filter(job => job.id !== selection.job.id)];
        message.value = `${item.title} is queued for acquisition. Nothing downloads unless the VPN is protecting it.`;
        globalThis.setTimeout(() => void refreshActivityItem(item.id), 1200);
    } catch (caught) {
        releaseErrors.value = { ...releaseErrors.value, [item.id]: `Couldn’t select this release. ${caught.message}` };
    } finally {
        selectingRelease.value = "";
    }
}

async function refreshActivityItem(requestId) {
    try {
        const [mediaRequest, jobPayload, downloadPayload, importPayload, kodiScanPayload] = await Promise.all([
            api.mediaRequest(requestId),
            api.mediaJobs(requestId),
            api.mediaDownloads(requestId),
            api.mediaImports(requestId),
            api.kodiScans(requestId),
        ]);
        requests.value = requests.value.map(item => (item.id === requestId ? mediaRequest : item));
        jobs.value = [...(jobPayload.items ?? []), ...jobs.value.filter(job => job.aggregateId !== requestId)];
        downloads.value = [
            ...(downloadPayload.items ?? []),
            ...downloads.value.filter(download => download.requestId !== requestId),
        ];
        imports.value = [
            ...(importPayload.items ?? []),
            ...imports.value.filter(mediaImport => mediaImport.requestId !== requestId),
        ];
        kodiScans.value = [
            ...(kodiScanPayload.items ?? []),
            ...kodiScans.value.filter(scan => scan.requestId !== requestId),
        ];
    } catch {
        // The next Activity refresh reconciles transient polling failures.
    }
}

async function cancel(item) {
    cancelling.value = item.id;
    error.value = "";
    try {
        const updated = await api.cancelMediaRequest(item.id);
        requests.value = requests.value.map(candidate => (candidate.id === updated.id ? updated : candidate));
    } catch (caught) {
        error.value = `Couldn’t cancel ${item.title}. ${caught.message}`;
    } finally {
        cancelling.value = "";
    }
}

async function findReleases(item) {
    releaseSearching.value = item.id;
    releaseErrors.value = { ...releaseErrors.value, [item.id]: "" };
    try {
        const result = await api.searchMediaReleases(item.id);
        releaseSearches.value = { ...releaseSearches.value, [item.id]: result };
        requests.value = requests.value.map(candidate =>
            candidate.id === item.id ? { ...candidate, status: "searching" } : candidate,
        );
    } catch (caught) {
        releaseErrors.value = { ...releaseErrors.value, [item.id]: `Couldn’t search releases. ${caught.message}` };
    } finally {
        releaseSearching.value = "";
    }
}

function retry() {
    if (props.section === "activity") return loadActivity();
    return query.value ? search() : loadDiscover();
}

function canCancel(item) {
    return !["kodi_scanning", "seeding", "available", "failed", "cancelled"].includes(item.status);
}

function isActive(item) {
    return !["available", "failed", "cancelled"].includes(item.status);
}

function requestJob(item) {
    return jobs.value.find(job => job.aggregateId === item.id);
}

function requestDownload(item) {
    return downloads.value.find(download => download.requestId === item.id);
}

function requestImport(item) {
    return imports.value.find(mediaImport => mediaImport.requestId === item.id);
}

function requestKodiScan(item) {
    return kodiScans.value.find(scan => scan.requestId === item.id);
}

function linkedImportFiles(mediaImport) {
    return mediaImport.files.filter(file => file.linked).length;
}

function jobLabel(job) {
    return job.type === "acquire_release" ? "Acquisition job" : statusLabel(job.type);
}

function jobStatusLabel(job) {
    if (job.type === "acquire_release" && job.status === "succeeded") return "torrent client accepted it";
    return statusLabel(job.status);
}

function selectedReleaseTitle(item) {
    const candidate = releaseSearches.value[item.id]?.items?.find(value => value.id === item.selectedReleaseId);
    return candidate?.title ?? "The selected release has been handed to the acquisition queue.";
}

function isReleaseExpanded(item) {
    return !item.selectedReleaseId || expandedReleaseIds.value.has(item.id);
}

function toggleReleaseDetails(requestId) {
    const expanded = new Set(expandedReleaseIds.value);
    if (expanded.has(requestId)) expanded.delete(requestId);
    else expanded.add(requestId);
    expandedReleaseIds.value = expanded;
}

function statusLabel(value) {
    return String(value ?? "").replaceAll("_", " ");
}

function canSearchReleases(item) {
    return ["requested", "searching"].includes(item.status) && item.scope.kind !== "show";
}

function failedIndexers(searchResult) {
    return (searchResult.indexers ?? []).filter(indexer => indexer.error);
}

function releaseSummary(searchResult) {
    const accepted = (searchResult.items ?? []).filter(candidate => candidate.decision.accepted).length;
    const providers = (searchResult.indexers ?? []).length;
    return `${searchResult.items?.length ?? 0} candidates · ${accepted} accepted · ${providers} indexers checked`;
}

function formatBytes(value) {
    if (!Number.isFinite(value) || value <= 0) return "Size unknown";
    const units = ["B", "KB", "MB", "GB", "TB"];
    const exponent = Math.min(Math.floor(Math.log(value) / Math.log(1024)), units.length - 1);
    const amount = value / 1024 ** exponent;
    return `${amount >= 10 || exponent < 2 ? amount.toFixed(0) : amount.toFixed(1)} ${units[exponent]}`;
}

function formatRate(value) {
    return Number.isFinite(value) && value > 0 ? `${formatBytes(value)}/s` : "0 B/s";
}

function formatPercent(value) {
    if (!Number.isFinite(value) || value <= 0) return "0%";
    return `${Math.min(100, value * 100).toFixed(value < 0.1 ? 1 : 0)}%`;
}

function formatDateTime(value) {
    const date = new Date(value);
    return Number.isNaN(date.getTime())
        ? ""
        : new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" }).format(date);
}

function signed(value) {
    return value > 0 ? `+${value}` : String(value);
}

function scopeLabel(item) {
    if (item.scope.kind === "season") return `Season ${item.scope.season}`;
    if (item.scope.kind === "episode") return `S${item.scope.season}E${item.scope.episode}`;
    return item.scope.kind === "show" ? "Full show" : "Movie";
}

function scopeDescription(scope) {
    if (scope.kind === "season") return `Season ${scope.season}`;
    if (scope.kind === "episode") return `S${scope.season}E${scope.episode}`;
    return scope.kind === "show" ? "full show" : "movie";
}

function scopeKey(item, scope) {
    return [item.media.id, scope.kind, scope.season, scope.episode].filter(value => value !== undefined).join(":");
}

function isRequesting(item, scope) {
    return requesting.value === scopeKey(item, scope);
}

function sameMedia(left, right) {
    return (
        left.media.source === right.media.source &&
        left.media.type === right.media.type &&
        left.media.id === right.media.id
    );
}

function seasonName(number) {
    return number === 0 ? "Specials" : `Season ${number}`;
}

function formatRuntime(minutes) {
    const hours = Math.floor(minutes / 60);
    const remainder = minutes % 60;
    return hours ? `${hours}h ${remainder}m` : `${remainder}m`;
}

function formatDate(value) {
    const date = new Date(value);
    return Number.isNaN(date.getTime())
        ? value
        : new Intl.DateTimeFormat(undefined, { year: "numeric", month: "short", day: "numeric" }).format(date);
}

function requestKey() {
    return globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random().toString(16).slice(2)}`;
}

watch(
    () => props.section,
    section => {
        globalThis.clearTimeout(activityTimer);
        activityTimer = null;
        closeDetails();
        query.value = "";
        results.value = [];
        error.value = "";
        message.value = "";
        if (section === "activity") void loadActivity();
        else void loadDiscover();
    },
    { immediate: true },
);

onBeforeUnmount(() => {
    window.clearInterval(vpnTimer);
    globalThis.clearTimeout(activityTimer);
    document.body.classList.remove("request-dialog-open");
    document.removeEventListener("keydown", handleDialogKeydown);
});
</script>
